use super::{
    super::{CANDIDATE_ITEMS, PLAN_ITEMS},
    *,
};
use crate::board::{
    arc::{ArcTrack, Direction, SET_ARCS},
    padstack::{PadStack, SET_PAD_PROPERTIES},
    teardrop::{Length as TeardropLength, Parameters as TeardropParameters, Record as TeardropRecord},
    track::tests::{copper_layers, route, routed_fixture, view},
    via_nets::SET_VIA_NET,
};
use crate::{
    ASSIGN_FOOTPRINT, CONNECT_PINS, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_SYMBOL,
    SET_FOOTPRINT_TRANSFORM, SessionScope, nets::NetAddress, persistence::encode_documents, schematic::GRID_NM,
};
use std::{cell::Cell, sync::Arc};

struct TwoNets {
    session: Session,
    args: Value,
    tee_net: usize,
    second_net: usize,
    trunk: Uuid,
    arm: Uuid,
    branch_via: Uuid,
    junction_via: Uuid,
    isolated_via: Uuid,
    second: Vec<Uuid>,
}

/// Use the accepted netlist and ordinary commands to give the selected footprint one
/// pad on a T and one on a separate point-to-point route. The T joins inside one segment.
fn two_nets() -> TwoNets {
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let ratsnest = view(&session).ratsnest().unwrap();
    let tee_net = ratsnest
        .lines
        .iter()
        .find(|line| {
            view(&session)
                .footprint(&line.from.footprint)
                .unwrap()
                .pads
                .iter()
                .any(|pad| pad.center == line.from.position && pad.net.as_deref() == Some("ACCEPTED"))
        })
        .unwrap()
        .net;
    let tee: Vec<_> = ratsnest.lines.iter().filter(|line| line.net == tee_net).collect();
    let second_line = ratsnest.lines.iter().find(|line| line.net != tee_net).unwrap();
    let (left, middle, right) = (&tee[0].from, &tee[0].to, &tee[1].to);
    let second_end = if second_line.from.footprint == middle.footprint { &second_line.to } else { &second_line.from };
    let second_start = if second_line.from.footprint == middle.footprint { &second_line.from } else { &second_line.to };
    assert_eq!(second_start.footprint, middle.footprint);

    for (footprint, rise, rotation) in [(&middle.footprint, 4_000_000, 0), (&right.footprint, 0, 180)] {
        let center = view(&session).footprint(footprint).unwrap().position;
        session
            .apply(
                SET_FOOTPRINT_TRANSFORM,
                &json!({"board":board,"footprint":footprint,"rotation":rotation,
            "x_nm":center.x_nm,"y_nm":center.y_nm + rise,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let place = |pad| session.project().unwrap().board.pad_position(pad).unwrap();
    let (tip, right_end, other_start, other_end) = (place(middle.pad), place(right.pad), place(second_start.pad), place(second_end.pad));
    let junction = Point { x_nm: tip.x_nm, y_nm: left.position.y_nm };
    let front = copper_layers(&session)[0];
    route(&mut session, front, &[left.position, right_end]).unwrap();
    let trunk = view(&session).tracks()[0].id;
    route(&mut session, front, &[tip, junction]).unwrap();
    let arm = view(&session).tracks().iter().find(|track| track.id != trunk).unwrap().id;
    let branch = Point { x_nm: tip.x_nm, y_nm: tip.y_nm - 2_000_000 };
    let isolated = Point { x_nm: tip.x_nm, y_nm: tip.y_nm + 10_000_000 };
    session.apply(ADD_VIA, &json!({"board":board,"at":branch,"expected_revision":session.revision()})).unwrap();
    let branch_via = view(&session).vias()[0].id;
    session.apply(ADD_VIA, &json!({"board":board,"at":junction,"expected_revision":session.revision()})).unwrap();
    let junction_via = view(&session).vias().iter().find(|via| via.at == junction).unwrap().id;
    session.apply(ADD_VIA, &json!({"board":board,"at":isolated,"expected_revision":session.revision()})).unwrap();
    let isolated_via = view(&session).vias().iter().find(|via| via.at == isolated).unwrap().id;

    let y_nm = other_start.y_nm.max(other_end.y_nm) + 3_000_000;
    route(&mut session, front, &[other_start, Point { y_nm, ..other_start }, Point { y_nm, ..other_end }, other_end]).unwrap();
    let second = view(&session).tracks().iter().filter(|t| t.id != trunk && t.id != arm).map(|t| t.id).collect();
    assert!(view(&session).ratsnest().unwrap().lines.is_empty());
    let args = json!({"board":board,"footprint":middle.footprint,"expected_revision":session.revision()});
    TwoNets { session, args, tee_net, second_net: second_line.net, trunk, arm, branch_via, junction_via, isolated_via, second }
}

/// Preview and apply remove the selected pad arms on both nets, preserve the trunk, and one
/// Undo restores the exact original board including the removed automatic via.
#[test]
fn unroute_part_removes_two_nets_in_one_undo() {
    let TwoNets { mut session, mut args, tee_net, second_net, trunk, arm, branch_via, junction_via, isolated_via, second } = two_nets();
    let revision = session.revision();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(preview["revision"], revision);
    assert_eq!(preview["kept"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    let group = |net| groups.iter().find(|group| group["net"] == json!(net)).unwrap();
    assert_eq!(group(tee_net), &json!({"net":tee_net,"name":"ACCEPTED","tracks":[arm],"vias":[branch_via]}));
    assert_eq!(group(second_net)["tracks"], json!(second));
    assert_eq!(group(second_net)["vias"], json!([]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(session.revision(), revision + 1);
    assert_eq!(view(&session).tracks().iter().map(|t| t.id).collect::<Vec<_>>(), [trunk]);
    assert_eq!(view(&session).vias().iter().map(|via| via.id).collect::<BTreeSet<_>>(), BTreeSet::from([junction_via, isolated_via]));
    let airwires = view(&session).ratsnest().unwrap().lines;
    assert_eq!(airwires.len(), 2);
    assert!(airwires.iter().all(|line| json!(line.from.footprint) == args["footprint"] || json!(line.to.footprint) == args["footprint"]));
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

#[derive(Clone, Copy)]
enum Junction {
    Pad,
    Bend,
    Via,
}

/// The retained path has multiple vertices at the landing, but the selected arm has
/// only one attachment. Preview and apply must report only the arm, not the junction.
fn removes_arm_at_junction(junction: Junction) {
    let TwoNets { mut session, mut args, tee_net, trunk, arm, branch_via, junction_via, second, .. } = two_nets();
    let layer = copper_layers(&session);
    let trunk_track = view(&session).tracks().iter().find(|t| t.id == trunk).unwrap().clone();
    let arm_track = view(&session).tracks().iter().find(|t| t.id == arm).unwrap().clone();
    let (a, b) = (trunk_track.start, trunk_track.end);
    let tip = if arm_track.start.y_nm > arm_track.end.y_nm { arm_track.start } else { arm_track.end };
    let mut delete = second;
    delete.extend([trunk, arm]);
    session
        .apply(DELETE_TRACKS, &json!({"board":args["board"],"tracks":delete,"vias":[branch_via,junction_via],"expected_revision":session.revision()}))
        .unwrap();

    let site = match junction {
        Junction::Pad => {
            route(&mut session, layer[0], &[a, b]).unwrap();
            a
        }
        Junction::Bend | Junction::Via => {
            let site = Point { x_nm: tip.x_nm, y_nm: a.y_nm - 1_000_000 };
            if matches!(junction, Junction::Via) {
                session.apply(ADD_VIA, &json!({"board":args["board"],"at":site,"expected_revision":session.revision()})).unwrap();
                let via = view(&session).vias().iter().find(|via| via.at == site).unwrap().id;
                session
                    .apply(SET_COPPER_LOCKED, &json!({"board":args["board"],"vias":[via],"locked":true,"expected_revision":session.revision()}))
                    .unwrap();
            }
            route(&mut session, layer[0], &[a, site]).unwrap();
            route(&mut session, layer[0], &[site, b]).unwrap();
            site
        }
    };
    let retained_tracks = view(&session).tracks().to_vec();
    let retained_vias = view(&session).vias().to_vec();
    if matches!(junction, Junction::Pad) {
        let y_nm = tip.y_nm + 3_000_000;
        route(&mut session, layer[0], &[tip, Point { y_nm, ..tip }, Point { y_nm, ..site }, site]).unwrap();
    } else {
        route(&mut session, layer[0], &[tip, site]).unwrap();
    }
    let removed: Vec<_> = view(&session).tracks().iter().filter(|track| !retained_tracks.contains(track)).map(|track| track.id).collect();
    assert!(!removed.is_empty());
    assert!(view(&session).ratsnest().unwrap().lines.iter().all(|line| line.net != tee_net));
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(preview["removed_by_net"], json!([{"net":tee_net,"name":"ACCEPTED","tracks":removed,"vias":[]}]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(view(&session).tracks(), retained_tracks);
    assert_eq!(view(&session).vias(), retained_vias);
    assert_eq!(view(&session).ratsnest().unwrap().lines.iter().filter(|line| line.net == tee_net).count(), 1);
}

#[test]
fn unroute_part_removes_daisy_chain_arm_at_retained_pad() {
    removes_arm_at_junction(Junction::Pad);
}

#[test]
fn unroute_part_removes_arm_at_retained_track_vertex() {
    removes_arm_at_junction(Junction::Bend);
}

#[test]
fn unroute_part_removes_arm_at_retained_via_junction() {
    removes_arm_at_junction(Junction::Via);
}

/// A parallel route is retained even though the short trunk suffices for the ratsnest.
/// The ambiguous component also keeps its spur; the separate net still unroutes.
#[test]
fn unroute_part_keeps_an_alternate_retained_route_with_a_spur() {
    let TwoNets { mut session, mut args, tee_net, second, trunk, .. } = two_nets();
    let track = view(&session).tracks().iter().find(|t| t.id == trunk).unwrap().clone();
    let (a, b) = (track.start, track.end);
    let y_nm = a.y_nm + 2_000_000;
    route(&mut session, track.layer, &[a, Point { y_nm, ..a }, Point { y_nm, ..b }, b]).unwrap();
    let retained: Vec<_> = view(&session).tracks().iter().filter(|t| !second.contains(&t.id)).cloned().collect();
    let vias = view(&session).vias().to_vec();
    args["expected_revision"] = json!(session.revision());
    let report = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(report["removed_by_net"].as_array().unwrap().len(), 1);
    assert_eq!(report["removed_by_net"][0]["tracks"], json!(second));
    assert_eq!(view(&session).tracks(), retained);
    assert_eq!(view(&session).vias(), vias);
    assert!(view(&session).ratsnest().unwrap().lines.iter().all(|line| line.net != tee_net));
}

/// Two through vias enter the same retained front segment at distinct sites. An overlapping
/// front jumper cannot turn the redundant back path into a removable one-junction branch.
#[test]
fn unroute_part_keeps_layered_detour_between_two_sites_on_one_trunk() {
    let TwoNets { mut session, mut args, trunk, arm, branch_via, junction_via, second, .. } = two_nets();
    let board = args["board"].clone();
    let retained_trunk = view(&session).tracks().iter().find(|t| t.id == trunk).unwrap().clone();
    let tip = view(&session).tracks().iter().find(|t| t.id == arm).unwrap().start;
    session
        .apply(DELETE_TRACKS, &json!({"board":board,"tracks":[arm],"vias":[branch_via,junction_via],"expected_revision":session.revision()}))
        .unwrap();
    let layers = copper_layers(&session);
    let y_nm = retained_trunk.start.y_nm;
    let left = Point { x_nm: retained_trunk.start.x_nm.min(retained_trunk.end.x_nm) + 2_000_000, y_nm };
    let right = Point { x_nm: retained_trunk.start.x_nm.max(retained_trunk.end.x_nm) - 2_000_000, y_nm };
    let offset = y_nm + 2_000_000;
    let spur = Point { y_nm: offset, ..tip };
    assert!(left.x_nm < spur.x_nm && spur.x_nm < right.x_nm);
    for at in [left, right, spur] {
        session.apply(ADD_VIA, &json!({"board":board,"at":at,"expected_revision":session.revision()})).unwrap();
    }
    route(&mut session, layers[0], &[left, right]).unwrap();
    route(&mut session, layers[0], &[tip, spur]).unwrap();
    route(&mut session, layers[1], &[left, Point { y_nm: offset, ..left }, Point { y_nm: offset, ..right }, right]).unwrap();
    let retained: Vec<_> = view(&session).tracks().iter().filter(|t| !second.contains(&t.id)).cloned().collect();
    let vias = view(&session).vias().to_vec();
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(preview["removed_by_net"].as_array().unwrap().len(), 1);
    assert_eq!(preview["removed_by_net"][0]["tracks"], json!(second));
    assert_eq!(preview["removed_by_net"][0]["vias"], json!([]));
    args["dry_run"] = json!(false);
    let apply = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(apply["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(view(&session).tracks(), retained);
    assert_eq!(view(&session).vias(), vias);
}

/// Place and assign a bundled six-pin header through the same commands as a user.
fn header(session: &mut Session, index: i64, x_nm: i64, y_nm: i64) -> (String, String) {
    let definition = session.libraries().latest_symbol("basic-components", "header-6").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    let revision = definition.revision();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"library":"basic-components","definition":"header-6","definition_revision":revision,
        "definition_digest":digest,"x_nm":(index % 8) * 24 * GRID_NM,"y_nm":(index / 8) * 24 * GRID_NM,"expected_revision":session.revision()}),
        )
        .unwrap();
    let symbol = session.project().unwrap().symbols().last().unwrap();
    let (symbol, component) = (symbol.id(), format!("component-{}", symbol.component));
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":"basic-components","definition":"header-1x06-254",
        "definition_revision":1,"mapping":{"1":"1","2":"2","3":"3","4":"4","5":"5","6":"6"},"expected_revision":session.revision()}),
        )
        .unwrap();
    if session.project().unwrap().board.baseline.is_some() {
        let review = session.execute(crate::PREVIEW_UPDATE, &json!({"expected_revision":session.revision()})).unwrap();
        if let Some(token) = review["board_update_preview"]["plan_token"].as_str() {
            session.apply(crate::APPLY_UPDATE, &json!({"plan_token":token,"expected_revision":session.revision()})).unwrap();
        }
    }
    session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":x_nm,"y_nm":y_nm,"expected_revision":session.revision()})).unwrap();
    (symbol, view(session).footprint_ids().last().unwrap())
}

/// A retained plated pad is the one attachment on both layers, not two separate sites.
#[test]
fn unroute_part_removes_two_layer_arms_at_retained_plated_pad() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let headers: Vec<_> = [(-20_000_000, 0), (0, 0), (20_000_000, 0), (0, -30_000_000)]
        .into_iter()
        .enumerate()
        .map(|(index, (x, y))| header(&mut session, index as i64, x, y))
        .collect();
    let board = view(&session).target.board;
    // Face the selected header's pin 1 toward the junction without crossing another pad.
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":board,"footprint":headers[3].1,"x_nm":0,"y_nm":-30_000_000,"rotation":180,"expected_revision":session.revision()}),
        )
        .unwrap();
    for other in [0, 2, 3] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":headers[1].0,"terminal":"1"},"to":{"symbol":headers[other].0,"terminal":"1"},
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let pin = |index: usize| view(&session).footprint(&headers[index].1).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap().center;
    let [a, junction, b, selected] = [0, 1, 2, 3].map(pin);
    let layers = copper_layers(&session);
    route(&mut session, layers[0], &[a, junction]).unwrap();
    route(&mut session, layers[1], &[junction, b]).unwrap();
    let retained = view(&session).tracks().to_vec();
    for layer in layers {
        route(&mut session, layer, &[selected, junction]).unwrap();
    }
    assert!(view(&session).ratsnest().unwrap().lines.is_empty());
    assert!(view(&session).vias().is_empty());
    let arms: Vec<_> = view(&session).tracks().iter().filter(|track| !retained.contains(track)).map(|track| track.id).collect();
    assert_eq!(arms.len(), 2);

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut args = json!({"board":board,"footprint":headers[3].1,"expected_revision":session.revision(),"dry_run":true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["tracks"], json!(arms));
    assert_eq!(groups[0]["vias"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(view(&session).tracks(), retained);
    let lines = view(&session).ratsnest().unwrap().lines;
    assert_eq!(lines.len(), 1);
    assert!(lines[0].from.footprint == headers[3].1 || lines[0].to.footprint == headers[3].1);
}

/// Six distinct nets leave one placed header. Only its tracks are removed; the shared
/// trunk, detached same-net route and unrelated copper retain their exact IDs and geometry.
#[test]
fn unroute_part_six_routed_nets_in_one_undo() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let headers: Vec<_> = [(0, 0), (20_000_000, 0), (20_000_000, -20_000_000), (40_000_000, 0), (50_000_000, 0)]
        .into_iter()
        .enumerate()
        .map(|(i, (x, y))| header(&mut session, i as i64, x, y))
        .collect();
    let mut connect = |from: usize, to: usize, pin: &str| {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":headers[from].0,"terminal":pin},"to":{"symbol":headers[to].0,"terminal":pin},
            "expected_revision":session.revision()}),
            )
            .unwrap();
    };
    for pin in ["1", "2", "3", "4", "5", "6"] {
        connect(0, 1, pin);
    }
    for from in 1..4 {
        connect(from, from + 1, "1");
    }
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let at = |session: &Session, index: usize, number: &str| {
        view(session).footprint(&headers[index].1).unwrap().pads.into_iter().find(|pad| pad.number == number).unwrap().center
    };
    let nest = view(&session).ratsnest().unwrap();
    let board = view(&session).target.board;
    let front = copper_layers(&session)[0];
    let trunk = [at(&session, 1, "1"), at(&session, 2, "1")];
    let detached = [at(&session, 3, "1"), at(&session, 4, "1")];
    route(&mut session, front, &trunk).unwrap();
    route(&mut session, front, &detached).unwrap();
    route(&mut session, front, &[Point { x_nm: 0, y_nm: 40_000_000 }, Point { x_nm: 8_000_000, y_nm: 40_000_000 }]).unwrap();
    let retained = view(&session).tracks().to_vec();
    let mut expected = BTreeMap::new();
    let mut known: BTreeSet<_> = retained.iter().map(|track| track.id).collect();
    for pin in ["1", "2", "3", "4", "5", "6"] {
        let a = at(&session, 0, pin);
        let b = at(&session, 1, pin);
        let net = nest
            .lines
            .iter()
            .find(|line| [&line.from, &line.to].into_iter().any(|end| end.footprint == headers[0].1 && end.position == a))
            .unwrap()
            .net;
        if pin == "1" {
            let corner = Point { x_nm: a.x_nm, y_nm: a.y_nm - 5_000_000 };
            route(&mut session, front, &[a, corner, Point { x_nm: b.x_nm, ..corner }]).unwrap();
        } else {
            route(&mut session, front, &[a, b]).unwrap();
        }
        let added: Vec<_> = view(&session).tracks().iter().map(|track| track.id).filter(|id| known.insert(*id)).collect();
        assert!(!added.is_empty());
        assert!(expected.insert(net, added).is_none());
    }
    assert_eq!(expected.len(), 6);
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    let apply = session.execute(UNROUTE_PART, &json!({"board":board,"footprint":headers[0].1,"expected_revision":revision})).unwrap();
    let groups = apply["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 6);
    for group in groups {
        let net = group["net"].as_u64().unwrap() as usize;
        assert_eq!(group["tracks"], json!(expected.remove(&net).unwrap()));
        assert_eq!(group["vias"], json!([]));
    }
    assert!(expected.is_empty());
    assert_eq!(view(&session).tracks(), retained);
    assert_eq!(session.revision(), revision + 1);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// A locked arm and via survive as part of their retained path; remaining nets are still
/// eligible. Repeating the command when nothing else is removable must not add an undo step.
#[test]
fn unroute_part_keeps_locked_copper_and_applies_other_net() {
    let TwoNets { mut session, mut args, second_net, trunk, arm, branch_via, isolated_via, second, .. } = two_nets();
    session
        .apply(
            SET_COPPER_LOCKED,
            &json!({"board":args["board"],"tracks":[arm],"vias":[branch_via,isolated_via],"locked":true,
        "expected_revision":session.revision()}),
        )
        .unwrap();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    args["expected_revision"] = json!(revision);
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let mut kept = [arm, branch_via];
    kept.sort_unstable();
    let kept = json!(kept.map(|id| json!({"id":id,"reason":"locked"})));
    assert_eq!(preview["kept"], kept);
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["kept"], kept);
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    let groups = applied["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["net"], second_net);
    assert_eq!(groups[0]["tracks"], json!(second));
    assert_eq!(view(&session).tracks().len(), 2);
    assert!(view(&session).tracks().iter().any(|t| t.id == trunk));
    assert!(view(&session).tracks().iter().any(|t| t.id == arm && t.locked));
    assert!(view(&session).vias().iter().any(|v| v.id == branch_via && v.locked));
    args["expected_revision"] = json!(revision + 1);
    let noop = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(noop["removed_by_net"], json!([]));
    assert_eq!(noop["kept"], kept);
    assert_eq!(session.revision(), revision + 1);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Resolve a derived net target matching one board net membership without relying on display names.
fn target_for_member(session: &Session, member: usize) -> Value {
    let project = session.project().unwrap();
    for row in project.inspect_net_registry().unwrap()["nets"].as_array().unwrap() {
        let target = json!({"kind": "derived", "anchor": row["anchor"]});
        if let Ok((promoted, address)) = project.with_via_target(&target)
            && promoted.accepted_net_memberships().ids.get(&address.net) == Some(&member)
        {
            return target;
        }
    }
    panic!("no derived net target resolved to board membership {member}");
}

/// On a large board with many footprints and tracks, no part-unroute planning step projects,
/// resolves, copies, or checks more than one item, and applying the cut leaves the same board
/// as the shared deletion command.
#[test]
fn unroute_part_large_board_candidate_work_is_bounded_per_step() {
    let TwoNets { mut session, mut args, tee_net, second_net, arm, branch_via, second, .. } = two_nets();
    for i in 0..32_i64 {
        header(&mut session, 10 + i, -120_000_000 + (i % 8) * 15_000_000, -120_000_000 + (i / 8) * 25_000_000);
    }
    let front = copper_layers(&session)[0];
    let width_nm = view(&session).tracks()[0].width_nm;
    let mut project = session.snapshot().unwrap().as_ref().clone();
    let board = Arc::make_mut(&mut project.board);
    for i in 0..1024_i64 {
        let start = Point { x_nm: -80_000_000 + (i % 32) * 400_000, y_nm: -80_000_000 + (i / 32) * 400_000 };
        let end = Point { x_nm: start.x_nm + 100_000, y_nm: start.y_nm };
        board.tracks.push(Track { id: Uuid::from_u128(i as u128 + 1), locked: false, layer: front, width_nm, start, end });
    }
    board.tracks.sort_by_key(|track| track.id);
    let footprints = board.footprints().len();
    let items = board.tracks.len() + board.vias.len() + footprints;
    session.open_snapshot(Arc::new(project));
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);

    PLAN_ITEMS.with(|count| count.set(0));
    CANDIDATE_ITEMS.with(|count| count.set(0));
    let mut job = session.prepare_copper_edit(UNROUTE_PART, &args).unwrap();
    // First single-unit step must yield before completing synchronous whole-board projection.
    assert!(!job.step(1), "part unroute finished in one step");
    assert_eq!(PLAN_ITEMS.with(Cell::get), 0, "projection work ran before first yield");
    loop {
        let plan_before = PLAN_ITEMS.with(Cell::get);
        let cand_before = CANDIDATE_ITEMS.with(Cell::get);
        let done = job.step(1);
        let plan_after = PLAN_ITEMS.with(Cell::get);
        let cand_after = CANDIDATE_ITEMS.with(Cell::get);
        assert!(plan_after - plan_before <= 1, "one step ran several projection or membership units");
        assert!(cand_after - cand_before <= 1, "one step copied or checked several candidate items");
        if done {
            break;
        }
    }
    let planned = PLAN_ITEMS.with(Cell::get);
    let candidate = CANDIDATE_ITEMS.with(Cell::get);
    assert!(planned >= footprints * 3, "cooperative projection and membership must visit every footprint and pad: {planned} < {}", footprints * 3);
    assert!(candidate >= items, "candidate construction must visit every board item cooperatively: {candidate} < {items}");
    let (_, preview) = session.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
    let preview = preview.unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    let group = |net| groups.iter().find(|group| group["net"] == json!(net)).unwrap();
    assert_eq!(group(tee_net), &json!({"net":tee_net,"name":"ACCEPTED","tracks":[arm],"vias":[branch_via]}));
    assert_eq!(group(second_net)["tracks"], json!(second));
    assert_eq!(group(second_net)["vias"], json!([]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    let unrouted = session.snapshot().unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let mut tracks = vec![arm];
    tracks.extend(second);
    session.apply(DELETE_TRACKS, &json!({"tracks":tracks,"vias":[branch_via],"expected_revision":session.revision()})).unwrap();
    assert!(*session.snapshot().unwrap().board == *unrouted.board);
}

/// Read-only sessions refuse part unroute in both preview and apply without touching
/// the snapshot, revision, or Undo/Redo history.
#[test]
fn unroute_part_readonly_session_refuses_without_mutation() {
    let TwoNets { session, mut args, .. } = two_nets();
    let snapshot = session.snapshot().unwrap();
    let documents = encode_documents(snapshot.clone()).unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(snapshot.clone());
    let revision = reader.revision();
    args["expected_revision"] = json!(revision);
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        assert!(matches!(reader.execute(UNROUTE_PART, &args), Err(CommandError::OutOfScope { command }) if command == UNROUTE_PART));
    }
    assert!(matches!(reader.prepare_copper_edit(UNROUTE_PART, &args), Err(CommandError::OutOfScope { command }) if command == UNROUTE_PART));
    assert!(Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));
    assert_eq!(reader.revision(), revision);
    assert!(reader.undo.is_empty() && reader.redo.is_empty());
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), documents);
}

/// Layer-specific plated pads (padstacks) and per-instance pad overrides are refused cleanly
/// in preview, apply, and resumable preparation with snapshot, revision, and Undo unchanged.
#[test]
fn unroute_part_refuses_padstacks_and_pad_overrides_without_edit() {
    // Per-instance pad override through the shared pad-properties command.
    let TwoNets { mut session, mut args, .. } = two_nets();
    let fp = args["footprint"].as_str().unwrap().to_owned();
    let mut props = view(&session).pad_properties(&fp, "1").unwrap().default.clone();
    props.width_nm += 100_000;
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":fp,"pad":"1","properties":props,"expected_revision":session.revision()})).unwrap();
    let before = session.snapshot().unwrap();
    let before_docs = encode_documents(before.clone()).unwrap();
    let revision = session.revision();
    let undo_len = session.undo.len();
    args["expected_revision"] = json!(revision);
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let err = session.execute(UNROUTE_PART, &args).unwrap_err();
        assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains("layer-specific plated pads"), "{err:?}");
    }
    let mut job = session.prepare_copper_edit(UNROUTE_PART, &args).unwrap();
    while !job.step(64) {}
    let err = job.take_result().err().unwrap();
    assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains("layer-specific plated pads"), "{err:?}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!(session.undo.len(), undo_len);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_docs);

    // Pinned footprint definition carrying a padstack.
    let TwoNets { mut session, mut args, .. } = two_nets();
    let mut project = session.snapshot().unwrap().as_ref().clone();
    let board = Arc::make_mut(&mut project.board);
    let definition = Arc::make_mut(board.definitions.values_mut().next().unwrap());
    definition.pads[0].pad_stack = Some(Box::new(PadStack::default()));
    session.open_snapshot(Arc::new(project));
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    args["expected_revision"] = json!(revision);
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let err = session.execute(UNROUTE_PART, &args).unwrap_err();
        assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains("layer-specific plated pads"), "{err:?}");
    }
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert!(session.undo.is_empty());
}

/// A Back-layer arm tapping a retained Front trunk through an automatic via is removed
/// identically whether the Front trunk is a single segment or split at the junction.
#[test]
fn unroute_part_removes_back_layer_arm_via_on_single_and_split_front_trunk() {
    for split in [false, true] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let headers: Vec<_> = [(-20_000_000, 0), (20_000_000, 0), (0, -30_000_000)]
            .into_iter()
            .enumerate()
            .map(|(index, (x, y))| header(&mut session, index as i64, x, y))
            .collect();
        let board = view(&session).target.board;
        session
            .apply(
                SET_FOOTPRINT_TRANSFORM,
                &json!({"board":board,"footprint":headers[2].1,"x_nm":0,"y_nm":-30_000_000,"rotation":180,"expected_revision":session.revision()}),
            )
            .unwrap();
        for other in [1, 2] {
            session
                .apply(
                    CONNECT_PINS,
                    &json!({"from":{"symbol":headers[0].0,"terminal":"1"},"to":{"symbol":headers[other].0,"terminal":"1"},
                    "expected_revision":session.revision()}),
                )
                .unwrap();
        }
        session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
        let pin = |index: usize| view(&session).footprint(&headers[index].1).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap().center;
        let [a, b, selected] = [0, 1, 2].map(pin);
        let junction = Point { x_nm: selected.x_nm, y_nm: a.y_nm };
        let layers = copper_layers(&session);
        if split {
            route(&mut session, layers[0], &[a, junction]).unwrap();
            route(&mut session, layers[0], &[junction, b]).unwrap();
        } else {
            route(&mut session, layers[0], &[a, b]).unwrap();
        }
        session.apply(ADD_VIA, &json!({"board":board,"at":junction,"expected_revision":session.revision()})).unwrap();
        let retained_tracks = view(&session).tracks().to_vec();
        let retained_vias = view(&session).vias().to_vec();
        route(&mut session, layers[1], &[selected, junction]).unwrap();
        let back_arm = view(&session).tracks().iter().find(|track| !retained_tracks.contains(track)).unwrap().id;
        assert!(view(&session).ratsnest().unwrap().lines.is_empty());

        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut args = json!({"board":board,"footprint":headers[2].1,"expected_revision":session.revision(),"dry_run":true});
        let preview = session.execute(UNROUTE_PART, &args).unwrap();
        let groups = preview["removed_by_net"].as_array().unwrap();
        assert_eq!(groups.len(), 1, "split={split}: {preview}");
        assert_eq!(groups[0]["tracks"], json!([back_arm]), "split={split}");
        assert_eq!(groups[0]["vias"], json!([]), "split={split}");
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
        args["dry_run"] = json!(false);
        let applied = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
        assert_eq!(view(&session).tracks(), retained_tracks);
        assert_eq!(view(&session).vias(), retained_vias);
        assert_eq!(view(&session).ratsnest().unwrap().lines.len(), 1);
        session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A collinear unlocked straight-end continuation leaving a single locked track is removed
/// without modifying the locked track.
#[test]
fn unroute_part_removes_collinear_unlocked_arm_on_locked_track() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let left = header(&mut session, 0, -20_000_000, 0);
    let right = header(&mut session, 1, 20_000_000, 0);
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":left.0,"terminal":"1"},"to":{"symbol":right.0,"terminal":"1"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let board = view(&session).target.board;
    let front = copper_layers(&session)[0];
    let pin = |fp: &str| view(&session).footprint(fp).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap().center;
    let (a, b) = (pin(&left.1), pin(&right.1));
    let mid = Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm };
    route(&mut session, front, &[a, mid]).unwrap();
    let locked_trunk = view(&session).tracks()[0].id;
    session.apply(SET_COPPER_LOCKED, &json!({"board":board,"tracks":[locked_trunk],"locked":true,"expected_revision":session.revision()})).unwrap();
    let retained_tracks = view(&session).tracks().to_vec();
    route(&mut session, front, &[mid, b]).unwrap();
    let unlocked_arm = view(&session).tracks().iter().find(|t| t.id != locked_trunk).unwrap().id;
    assert!(view(&session).ratsnest().unwrap().lines.is_empty());

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut args = json!({"board":board,"footprint":right.1,"expected_revision":session.revision(),"dry_run":true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["tracks"], json!([unlocked_arm]));
    assert_eq!(groups[0]["vias"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(view(&session).tracks(), retained_tracks);
    assert_eq!(view(&session).ratsnest().unwrap().lines.len(), 1);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// An island containing directly overlapping pads is left alone without blocking valid nets
/// on the same footprint.
#[test]
fn unroute_part_skips_overlapping_pad_island_and_unroutes_other_net() {
    let TwoNets { mut session, mut args, second_net, trunk, second, .. } = two_nets();
    let trunk_end = view(&session).tracks().iter().find(|t| t.id == trunk).unwrap().end;
    // Place an unrelated footprint rotated 180 deg so its pin 1 directly overlaps the tee trunk's
    // far pad (whose sibling pad is unconnected) while pins 2..6 extend away into empty negative Y.
    let extra = header(&mut session, 10, 80_000_000, 80_000_000);
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":args["board"],"footprint":extra.1,"x_nm":80_000_000,"y_nm":80_000_000,"rotation":180,"expected_revision":session.revision()}),
        )
        .unwrap();
    let fp = view(&session).footprint(&extra.1).unwrap();
    let pad1 = fp.pads.iter().find(|p| p.number == "1").unwrap().center;
    let dx = trunk_end.x_nm - 400_000 - pad1.x_nm;
    let dy = trunk_end.y_nm - pad1.y_nm;
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":args["board"],"footprint":extra.1,"x_nm":fp.position.x_nm + dx,"y_nm":fp.position.y_nm + dy,
            "rotation":180,"expected_revision":session.revision()}),
        )
        .unwrap();
    let retained: Vec<_> = view(&session).tracks().iter().filter(|t| !second.contains(&t.id)).cloned().collect();
    let vias = view(&session).vias().to_vec();
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["net"], json!(second_net));
    assert_eq!(groups[0]["tracks"], json!(second));
    assert_eq!(groups[0]["vias"], json!([]));
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(view(&session).tracks(), retained);
    assert_eq!(view(&session).vias(), vias);
}

/// An island with conflicting active net intent or a non-active (retired/foreign) explicit
/// via assignment is preserved untouched while other valid nets on the part still unroute.
#[test]
fn unroute_part_skips_conflicting_net_intent_and_retired_via_islands() {
    // Subcase A: active explicit via assignment belonging to another net on the tee island.
    let TwoNets { mut session, mut args, second_net, branch_via, second, .. } = two_nets();
    let second_target = target_for_member(&session, second_net);
    let (promoted, second_address) = session.project().unwrap().with_via_target(&second_target).unwrap();
    let mut conflicting = promoted;
    let board = Arc::make_mut(&mut conflicting.board);
    board.vias.iter_mut().find(|v| v.id == branch_via).unwrap().net_assignment = Some(second_address);
    session.open_snapshot(Arc::new(conflicting));
    let retained: Vec<_> = view(&session).tracks().iter().filter(|t| !second.contains(&t.id)).cloned().collect();
    let vias = view(&session).vias().to_vec();
    args["expected_revision"] = json!(session.revision());
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let report = session.execute(UNROUTE_PART, &args).unwrap();
        let groups = report["removed_by_net"].as_array().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["net"], json!(second_net));
        assert_eq!(groups[0]["tracks"], json!(second));
        assert_eq!(groups[0]["vias"], json!([]));
    }
    assert_eq!(view(&session).tracks(), retained);
    assert_eq!(view(&session).vias(), vias);

    // Subcase B: non-active (foreign/missing) explicit via assignment on the tee island.
    let TwoNets { mut session, mut args, second_net, branch_via, second, .. } = two_nets();
    let mut foreign = session.snapshot().unwrap().as_ref().clone();
    let scope = foreign.net_scope();
    let board = Arc::make_mut(&mut foreign.board);
    board.vias.iter_mut().find(|v| v.id == branch_via).unwrap().net_assignment =
        Some(NetAddress { project: Uuid::from_u128(0xfeed), scope, net: Uuid::from_u128(0xbeef) });
    session.open_snapshot(Arc::new(foreign));
    let retained: Vec<_> = view(&session).tracks().iter().filter(|t| !second.contains(&t.id)).cloned().collect();
    let vias = view(&session).vias().to_vec();
    args["expected_revision"] = json!(session.revision());
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let report = session.execute(UNROUTE_PART, &args).unwrap();
        let groups = report["removed_by_net"].as_array().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["net"], json!(second_net));
        assert_eq!(groups[0]["tracks"], json!(second));
        assert_eq!(groups[0]["vias"], json!([]));
    }
    assert_eq!(view(&session).tracks(), retained);
    assert_eq!(view(&session).vias(), vias);
}

/// An active explicitly assigned via on a selected pad's branch anchors itself and the copper
/// beyond it: only copper on the selected-pad side of the assigned via is removed.
#[test]
fn unroute_part_keeps_active_assigned_via_and_far_copper() {
    let TwoNets { mut session, mut args, tee_net, second_net, arm, branch_via, second, .. } = two_nets();
    let board = args["board"].clone();
    let arm_track = view(&session).tracks().iter().find(|t| t.id == arm).unwrap().clone();
    let (tip, junction) = if arm_track.start.y_nm > arm_track.end.y_nm { (arm_track.start, arm_track.end) } else { (arm_track.end, arm_track.start) };
    let anchor = Point { x_nm: tip.x_nm, y_nm: tip.y_nm - 2_000_000 };
    let front = copper_layers(&session)[0];
    session.apply(DELETE_TRACKS, &json!({"board":board,"tracks":[arm],"vias":[branch_via],"expected_revision":session.revision()})).unwrap();
    route(&mut session, front, &[tip, anchor]).unwrap();
    let pad_side = view(&session).tracks().iter().find(|t| t.start == tip || t.end == tip).unwrap().id;
    route(&mut session, front, &[anchor, junction]).unwrap();
    session.apply(ADD_VIA, &json!({"board":board,"at":anchor,"expected_revision":session.revision()})).unwrap();
    let anchor_via = view(&session).vias().iter().find(|v| v.at == anchor).unwrap().id;
    let target = target_for_member(&session, tee_net);
    session.apply(SET_VIA_NET, &json!({"vias":[anchor_via],"target":target,"expected_revision":session.revision()})).unwrap();
    assert!(view(&session).vias().iter().any(|v| v.id == anchor_via && v.net_assignment.is_some()));

    let retained_tracks: Vec<_> = view(&session).tracks().iter().filter(|t| t.id != pad_side && !second.contains(&t.id)).cloned().collect();
    let retained_vias = view(&session).vias().to_vec();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    let group = |net| groups.iter().find(|group| group["net"] == json!(net)).unwrap();
    assert_eq!(group(tee_net), &json!({"net":tee_net,"name":"ACCEPTED","tracks":[pad_side],"vias":[]}));
    assert_eq!(group(second_net)["tracks"], json!(second));
    assert_eq!(group(second_net)["vias"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(view(&session).tracks(), retained_tracks);
    assert_eq!(view(&session).vias(), retained_vias);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Non-linear copper (circular arcs or straight via teardrops) causes part unroute to refuse
/// cleanly in preview, apply, and preparation with snapshot, revision, and Undo unchanged.
#[test]
fn unroute_part_refuses_non_linear_copper_without_edit() {
    // Circular arc via shared SET_ARCS command.
    let TwoNets { mut session, mut args, .. } = two_nets();
    let front = copper_layers(&session)[0];
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa11c),
        layer: front,
        width_nm: 250_000,
        center: Point { x_nm: 50_000_000, y_nm: 50_000_000 },
        start: Point { x_nm: 55_000_000, y_nm: 50_000_000 },
        end: Point { x_nm: 50_000_000, y_nm: 55_000_000 },
        direction: Direction::Clockwise,
    };
    session.apply(SET_ARCS, &json!({"board":args["board"],"expected_revision":session.revision(),"arcs":[arc]})).unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let undo_len = session.undo.len();
    args["expected_revision"] = json!(revision);
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let err = session.execute(UNROUTE_PART, &args).unwrap_err();
        assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains(crate::board::arc::UNSUPPORTED), "{err:?}");
    }
    let err = session.prepare_copper_edit(UNROUTE_PART, &args).err().unwrap();
    assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains(crate::board::arc::UNSUPPORTED), "{err:?}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!(session.undo.len(), undo_len);

    // Teardrop record on board.
    let TwoNets { mut session, mut args, arm, branch_via, .. } = two_nets();
    let mut project = session.snapshot().unwrap().as_ref().clone();
    Arc::make_mut(&mut project.board).teardrops.push(TeardropRecord {
        id: Uuid::from_u128(0x7ea4),
        via: branch_via,
        track: arm,
        parameters: TeardropParameters { length: TeardropLength::Percent(50), max_length_nm: None, width_pct: 100, max_width_nm: None },
    });
    session.open_snapshot(Arc::new(project));
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    args["expected_revision"] = json!(revision);
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let err = session.execute(UNROUTE_PART, &args).unwrap_err();
        assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains(crate::board::teardrop::UNSUPPORTED), "{err:?}");
    }
    let err = session.prepare_copper_edit(UNROUTE_PART, &args).err().unwrap();
    assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains(crate::board::teardrop::UNSUPPORTED), "{err:?}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert!(session.undo.is_empty());
}
