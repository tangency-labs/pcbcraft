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
        run(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":index as i64 * 4_000_000,"y_nm":0}));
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
    run(&mut s, ADD_DRAWING, json!({"layer":outline,"points":corners(10_000_000),"closed":true}));
    let layers = copper(&s);
    for (layer, name) in [(layers[1], "GND"), (layers[2], "3V3")] {
        let target = net_target(&s, name);
        run(&mut s, ADD_ZONE, json!({"layer":layer,"target":target,"points":corners(9_000_000)}));
    }
    let footprints = view(&s).footprints().map(|footprint| footprint.id).collect();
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
    use crate::board::{
        definition::PadShape,
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
    };
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let mut properties = view(&s).pad_properties(&footprints[0], "2").unwrap().effective.clone();
    let corner = |x_nm, y_nm| Point { x_nm, y_nm };
    let square = [corner(-250_000, -1_200_000), corner(250_000, -1_200_000), corner(250_000, -700_000), corner(-250_000, -700_000)];
    let geometry = LandGeometry {
        width_nm: 500_000,
        height_nm: 500_000,
        rotation: 0,
        shape: PadShape::Polygon { points: square.into(), stroke_nm: 0 },
        corner_radius_nm: 0,
    };
    let land = OffsetLand { geometry, offset: corner(0, 0) };
    properties.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land } }],
        ..PadStack::default()
    }));
    run(&mut s, SET_PAD_PROPERTIES, json!({"footprint":footprints[0],"pad":"2","properties":properties}));
    let pads = json!([{"footprint":footprints[0],"pad":"2"}]);
    let reply = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":pads,"direction":"down","dry_run":true}));
    let report = &reply["fanout"];
    assert_eq!(report["fanned"], json!([]), "{reply}");
    assert_eq!(report["refused"][0]["reason"], "no_free_spot", "{reply}");
    assert_eq!(report["refused"][0]["blocked"]["rule"], "stub_misses_pad", "{reply}");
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
/// full 5 mm reach takes 101 planning units, and dropping the job part-way changes nothing.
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
    assert_eq!(planned, 101);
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
