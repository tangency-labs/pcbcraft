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
    let gnd = view(&s).zones().iter().find(|zone| zone.layer == copper(&s)[1]).unwrap().clone();
    assert!(gnd.contains(via.at));
    let report = view(&s).check_design(Rules::default());
    for kind in [Kind::Clearance, Kind::Short] {
        assert_eq!(report.counts.get(&kind).copied().unwrap_or(0), 0, "{kind:?}");
    }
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

    let mut apply = params;
    apply["dry_run"] = json!(false);
    let applied = run(&mut s, FANOUT_PADS, apply);
    let at = |report: &Value| report["fanout"]["fanned"].as_array().unwrap().iter().map(|row| row["via"]["at"].clone()).collect::<Vec<_>>();
    assert_eq!(at(&preview), at(&applied));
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
