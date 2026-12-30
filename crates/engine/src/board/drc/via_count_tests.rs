//! Maximum via count per net (#1390): net-class authoring, resolution, persistence and DRC checks.
use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA, REFILL_ZONES, SET_VIA_NET, UNFILL_ZONES,
    board::{
        track::tests::{copper_layers, routed_fixture, view},
        zones::ADD_ZONE,
    },
    net_classes::{self, FORMAT, THERMAL_FORMAT, VIA_COUNT_FORMAT},
    nets,
    persistence::{CURRENT_PROJECT_FORMAT, Documents, ENTRY_POINT, decode_documents, decode_packed, encode_documents, encode_packed},
};
use serde_json::json;

/// Findings of one kind from a serialized report.
fn findings<'a>(report: &'a Value, kind: &str) -> Vec<&'a Value> {
    report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == kind).collect()
}

/// A complete 2-pad net on the fixture: its endpoints, target, membership index, and display name.
fn two_pad_net(s: &Session) -> (Point, Point, Value, usize, String) {
    let rats = view(s).ratsnest().unwrap();
    let line = rats
        .lines
        .iter()
        .find(|cand| rats.lines.iter().filter(|other| other.net == cand.net).count() == 1)
        .expect("fixture must contain a two-pad net");
    let copper_id = format!("{}:{}", line.from.footprint, line.from.pad.number.as_str());
    let target = json!(view(s).net_class_target_for_copper(&copper_id).unwrap().unwrap());
    let name = view(s).net_membership_name(line.net).unwrap_or_else(|| format!("net {}", line.net + 1));
    (line.from.position, line.to.position, target, line.net, name)
}

/// Another distinct net on the fixture (all its airwires, target, membership index, and display name).
fn other_net(s: &Session, exclude: usize) -> (Vec<(Point, Point)>, Value, usize, String) {
    let rats = view(s).ratsnest().unwrap();
    let first = rats.lines.iter().find(|line| line.net != exclude).expect("fixture needs two distinct nets");
    let net = first.net;
    let spans = rats.lines.iter().filter(|line| line.net == net).map(|line| (line.from.position, line.to.position)).collect();
    let copper_id = format!("{}:{}", first.from.footprint, first.from.pad.number.as_str());
    let target = json!(view(s).net_class_target_for_copper(&copper_id).unwrap().unwrap());
    let name = view(s).net_membership_name(net).unwrap_or_else(|| format!("net {}", net + 1));
    (spans, target, net, name)
}

/// Route a two-pad net with `via_count` vias (0, 1, or 2) along a clean horizontal bus at `y`.
fn route_with_vias(s: &mut Session, from: Point, to: Point, y: i64, via_count: usize) {
    let layers = copper_layers(s);
    match via_count {
        0 => {
            s.apply(
                ADD_TRACKS,
                &json!({"layer":layers[0],"width_nm":250_000,"points":[from, Point{x_nm:from.x_nm,y_nm:y}, Point{x_nm:to.x_nm,y_nm:y}, to],"expected_revision":s.revision()}),
            )
            .unwrap();
        }
        1 => {
            let mid = Point { x_nm: (from.x_nm + to.x_nm) / 2, y_nm: y };
            s.apply(
                ADD_TRACKS,
                &json!({"layer":layers[0],"width_nm":250_000,"points":[from, Point{x_nm:from.x_nm,y_nm:y}, mid],"expected_revision":s.revision()}),
            )
            .unwrap();
            s.apply(ADD_VIA, &json!({"at":mid,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
            // Back layer track to a second point on bottom, wait: pads on routed_fixture are on top (or through-hole).
            // Keep second leg on layer 0 only if needed? No, routed_fixture uses through-hole/SMD pads; check by routing back on layer 0 from mid!
            // To make the via actually span layers only when connecting layers, check layer 1 -> pad (if through-hole) or layer 0.
            // On routed_fixture (resistor-0402 SMD on Front), a single via on a Front track still sits on the net and counts as 1 via.
            s.apply(
                ADD_TRACKS,
                &json!({"layer":layers[0],"width_nm":250_000,"points":[mid, Point{x_nm:to.x_nm,y_nm:y}, to],"expected_revision":s.revision()}),
            )
            .unwrap();
        }
        2 => {
            let mid_a = Point { x_nm: from.x_nm + 1_000_000, y_nm: y };
            let mid_b = Point { x_nm: to.x_nm - 1_000_000, y_nm: y };
            s.apply(
                ADD_TRACKS,
                &json!({"layer":layers[0],"width_nm":250_000,"points":[from, Point{x_nm:from.x_nm,y_nm:y}, mid_a],"expected_revision":s.revision()}),
            )
            .unwrap();
            s.apply(ADD_VIA, &json!({"at":mid_a,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
            s.apply(ADD_TRACKS, &json!({"layer":layers[1],"width_nm":250_000,"points":[mid_a, mid_b],"expected_revision":s.revision()})).unwrap();
            s.apply(ADD_VIA, &json!({"at":mid_b,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
            s.apply(
                ADD_TRACKS,
                &json!({"layer":layers[0],"width_nm":250_000,"points":[mid_b, Point{x_nm:to.x_nm,y_nm:y}, to],"expected_revision":s.revision()}),
            )
            .unwrap();
        }
        other => panic!("unsupported test via_count {other}"),
    }
}

/// Create a net class with an optional `max_via_count` and return its UUID.
fn create_class(s: &mut Session, name: &str, max_via_count: Option<u32>) -> Uuid {
    let mut params = json!({"name": name, "rules": {}, "expected_revision": s.revision()});
    if let Some(limit) = max_via_count {
        params["max_via_count"] = json!(limit);
    }
    s.apply(net_classes::CREATE, &params).unwrap();
    s.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id
}

/// One outlined board for the schema inventory: a routed net with one via above a limit of 0,
/// and an unrouted net of the same class that cannot be measured.
pub(super) fn report_board() -> Session {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let (from, to, target, net, _) = two_pad_net(&s);
    route_with_vias(&mut s, from, to, from.y_nm.max(to.y_nm) + 3_000_000, 1);
    let class = create_class(&mut s, "NoVias", Some(0));
    let (_, unrouted, _, _) = other_net(&s, net);
    for target in [target, unrouted] {
        s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class],"expected_revision":s.revision()})).unwrap();
    }
    s
}

/// Parse one stored JSON document from an encoded map.
fn document(docs: &Documents, path: &str) -> Value {
    serde_json::from_slice(&docs[path]).unwrap()
}

/// Edit `entry` in a copy of `docs` and assert decoding refuses it with `expected`.
fn refused(docs: &Documents, edit: impl FnOnce(&mut Value), expected: &str) {
    let mut modified = docs.clone();
    let mut entry = document(&modified, ENTRY_POINT);
    edit(&mut entry);
    modified.insert(ENTRY_POINT.into(), serde_json::to_vec_pretty(&entry).unwrap());
    let error = decode_documents(&modified).unwrap_err();
    assert!(error.contains(expected), "expected {expected:?}, got {error:?}");
}

/// A net routed with two vias passes a limit of 2 and fails a limit of 1 (and 0), naming the net,
/// measured via count and limit. A net with 1 via above a limit of 0 uses singular "1 via".
#[test]
fn routed_net_above_via_limit_reports_net_count_and_limit() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let (from, to, target, _net, name) = two_pad_net(&s);
    let y = from.y_nm.max(to.y_nm) + 3_000_000;
    route_with_vias(&mut s, from, to, y, 2);

    // Limit 1 -> fails with 2 vias.
    let class_id = create_class(&mut s, "LowVia", Some(1));
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();

    let report = s.check_design(&json!({})).unwrap();
    let hits = findings(&report, "via_count");
    assert_eq!(hits.len(), 1, "expected one via_count finding: {report}");
    assert!(findings(&report, "via_count_unavailable").is_empty(), "{report}");
    let msg = hits[0]["message"].as_str().unwrap();
    assert!(msg.contains(&name), "{msg}");
    assert!(msg.contains("2 vias"), "{msg}");
    assert!(msg.contains("1 maximum"), "{msg}");
    assert_eq!(hits[0]["items"].as_array().unwrap().len(), 2);
    assert_eq!(hits[0]["nets"].as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["nets"][0]["name"], name);

    // Limit 2 -> equality passes cleanly.
    s.apply(net_classes::UPDATE, &json!({"class":class_id,"name":"LowVia","rules":{},"max_via_count":2,"expected_revision":s.revision()})).unwrap();
    let pass = s.check_design(&json!({})).unwrap();
    assert!(findings(&pass, "via_count").is_empty(), "{pass}");
    assert!(findings(&pass, "via_count_unavailable").is_empty(), "{pass}");

    // Limit 0 -> forbids vias; 2 vias reported against 0 maximum.
    s.apply(net_classes::UPDATE, &json!({"class":class_id,"name":"LowVia","rules":{},"max_via_count":0,"expected_revision":s.revision()})).unwrap();
    let zero = s.check_design(&json!({})).unwrap();
    let hits = findings(&zero, "via_count");
    assert_eq!(hits.len(), 1, "{zero}");
    assert!(hits[0]["message"].as_str().unwrap().contains("0 maximum"), "{zero}");

    // Singular "1 via" when 1 via violates a 0-via limit.
    let mut s1 = routed_fixture();
    super::tests::outline(&mut s1);
    let (from1, to1, target1, _, name1) = two_pad_net(&s1);
    route_with_vias(&mut s1, from1, to1, from1.y_nm.max(to1.y_nm) + 3_000_000, 1);
    let no_vias = create_class(&mut s1, "NoVias", Some(0));
    s1.apply(nets::SET_CLASSES, &json!({"target":target1,"classes":[no_vias],"expected_revision":s1.revision()})).unwrap();
    let one = s1.check_design(&json!({})).unwrap();
    let hits = findings(&one, "via_count");
    assert_eq!(hits.len(), 1, "{one}");
    let msg = hits[0]["message"].as_str().unwrap();
    assert!(msg.contains(&name1) && msg.contains("1 via, above the 0 maximum"), "{msg}");
}

/// Multiple classes resolve to the strictest (minimum) maximum via count, and classes without a
/// limit omit `max_via_count` from `net_classes.resolve`.
#[test]
fn multiple_classes_resolve_to_strictest_via_limit() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let (from, to, target, _, _) = two_pad_net(&s);
    route_with_vias(&mut s, from, to, from.y_nm.max(to.y_nm) + 3_000_000, 2);

    let loose = create_class(&mut s, "Loose", Some(3));
    let tight = create_class(&mut s, "Tight", Some(1));
    let plain = create_class(&mut s, "Plain", None);

    // Plain class alone omits `max_via_count` from resolution JSON.
    let plain_res = s.execute(net_classes::RESOLVE, &json!({"classes":[plain]})).unwrap();
    assert!(plain_res["resolution"].get("max_via_count").is_none(), "{plain_res}");

    // Combined classes resolve to min(3, 1) = 1 with both contributors.
    let combined = s.execute(net_classes::RESOLVE, &json!({"classes":[loose, tight, plain]})).unwrap();
    assert_eq!(combined["resolution"]["max_via_count"]["max_via_count"], 1, "{combined}");
    assert_eq!(combined["resolution"]["max_via_count"]["contributions"].as_array().unwrap().len(), 2, "{combined}");

    // Assigned to [loose, tight]: 2 vias fails against limit 1.
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[loose, tight],"expected_revision":s.revision()})).unwrap();
    let report = s.check_design(&json!({})).unwrap();
    let hits = findings(&report, "via_count");
    assert_eq!(hits.len(), 1, "{report}");
    assert!(hits[0]["message"].as_str().unwrap().contains("above the 1 maximum"), "{report}");

    // Assigned to [loose] alone: 2 vias passes against limit 3.
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[loose],"expected_revision":s.revision()})).unwrap();
    let pass = s.check_design(&json!({})).unwrap();
    assert!(findings(&pass, "via_count").is_empty(), "{pass}");
    assert!(findings(&pass, "via_count_unavailable").is_empty(), "{pass}");
}

/// An incomplete net (unrouted airwire, or a floating assigned via island) is reported as not
/// measured, never silently passed.
#[test]
fn incomplete_net_is_reported_as_not_measured_not_passed() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let (from, to, target, _, name) = two_pad_net(&s);
    let class_id = create_class(&mut s, "Clock", Some(2));
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();

    // Unrouted net has 0 vias, below limit 2, yet must report `via_count_unavailable`.
    let report = s.check_design(&json!({})).unwrap();
    assert!(findings(&report, "via_count").is_empty(), "{report}");
    let unavailable = findings(&report, "via_count_unavailable");
    assert_eq!(unavailable.len(), 1, "{report}");
    let msg = unavailable[0]["message"].as_str().unwrap();
    assert!(msg.contains(&name) && msg.contains("incomplete"), "{msg}");

    // Now route the pads cleanly with 0 vias, and add a disconnected floating via assigned to the net.
    let y = from.y_nm.max(to.y_nm) + 3_000_000;
    route_with_vias(&mut s, from, to, y, 0);
    s.apply(
        ADD_VIA,
        &json!({
            "at": Point { x_nm: from.x_nm, y_nm: y + 4_000_000 },
            "via_diameter_nm": 600_000,
            "via_drill_nm": 300_000,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let via_id = view(&s).vias().last().unwrap().id;
    s.apply(SET_VIA_NET, &json!({"vias": [via_id], "target": target, "expected_revision": s.revision()})).unwrap();
    let report = s.check_design(&json!({})).unwrap();
    assert!(findings(&report, "via_count").is_empty(), "{report}");
    let unavailable = findings(&report, "via_count_unavailable");
    assert_eq!(unavailable.len(), 1, "{report}");
    assert!(unavailable[0]["message"].as_str().unwrap().contains("incomplete"), "{report}");
}

/// A net routed with a copper loop is reported as not measured, not passed.
#[test]
fn copper_loop_is_reported_as_not_measured_not_passed() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let layers = copper_layers(&s);
    let (from, to, target, _, name) = two_pad_net(&s);
    let y1 = from.y_nm.max(to.y_nm) + 3_000_000;
    let y2 = y1 + 2_000_000;
    // Two parallel branches forming a closed loop between (from.x, y1) and (to.x, y1).
    s.apply(
        ADD_TRACKS,
        &json!({"layer":layers[0],"width_nm":250_000,"points":[from, Point{x_nm:from.x_nm,y_nm:y1}, Point{x_nm:to.x_nm,y_nm:y1}, to],"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        ADD_TRACKS,
        &json!({"layer":layers[0],"width_nm":250_000,"points":[Point{x_nm:from.x_nm,y_nm:y1}, Point{x_nm:from.x_nm,y_nm:y2}, Point{x_nm:to.x_nm,y_nm:y2}, Point{x_nm:to.x_nm,y_nm:y1}],"expected_revision":s.revision()}),
    )
    .unwrap();
    let class_id = create_class(&mut s, "NoLoops", Some(2));
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();

    let report = s.check_design(&json!({})).unwrap();
    assert!(findings(&report, "via_count").is_empty(), "{report}");
    let unavailable = findings(&report, "via_count_unavailable");
    assert_eq!(unavailable.len(), 1, "{report}");
    let msg = unavailable[0]["message"].as_str().unwrap();
    assert!(msg.contains(&name) && msg.contains("loop"), "{msg}");
}

/// A net touching a copper pour (filled zone island or unfilled zone outline) is reported as not
/// measured, not passed.
#[test]
fn pour_connected_net_is_reported_as_not_measured_not_passed() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let board = view(&s).target.board;
    let layers = copper_layers(&s);
    let (from, to, target, _, name) = two_pad_net(&s);
    let y = from.y_nm.max(to.y_nm) + 3_000_000;
    route_with_vias(&mut s, from, to, y, 0);

    let class_id = create_class(&mut s, "PourNet", Some(2));
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();
    let persistent_id = s.project().unwrap().net_registry.records.iter().find(|r| !r.class_bindings.is_empty()).unwrap().id;

    // Place a same-net copper zone covering the routed track on layer 0.
    let lo_x = from.x_nm.min(to.x_nm) - 1_000_000;
    let hi_x = from.x_nm.max(to.x_nm) + 1_000_000;
    s.apply(
        ADD_ZONE,
        &json!({
            "board": board,
            "layer": layers[0],
            "points": [
                {"x_nm": lo_x, "y_nm": y - 1_000_000},
                {"x_nm": hi_x, "y_nm": y - 1_000_000},
                {"x_nm": hi_x, "y_nm": y + 1_000_000},
                {"x_nm": lo_x, "y_nm": y + 1_000_000}
            ],
            "net": persistent_id,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    s.apply(REFILL_ZONES, &json!({"board": board})).unwrap();

    // Filled pour -> not measured.
    let filled = s.check_design(&json!({})).unwrap();
    assert!(findings(&filled, "via_count").is_empty(), "{filled}");
    let unavailable = findings(&filled, "via_count_unavailable");
    assert_eq!(unavailable.len(), 1, "{filled}");
    let msg = unavailable[0]["message"].as_str().unwrap();
    assert!(msg.contains(&name) && msg.contains("pour"), "{msg}");

    // Unfilled pour (pours removed) -> still not measured via outline fallback.
    s.apply(UNFILL_ZONES, &json!({"board": board})).unwrap();
    let unfilled = s.check_design(&json!({})).unwrap();
    assert!(findings(&unfilled, "via_count").is_empty(), "{unfilled}");
    let unavailable = findings(&unfilled, "via_count_unavailable");
    assert_eq!(unavailable.len(), 1, "{unfilled}");
    assert!(unavailable[0]["message"].as_str().unwrap().contains("pour"), "{unfilled}");
}

/// A shorted net with a via limit reports `via_count_unavailable`, and its limit never leaks onto
/// the neighboring net that shares the shorted island.
#[test]
fn shorted_net_is_reported_as_not_measured_without_leaking_limit() {
    let mut s = super::short_tests::bridged_split(super::short_tests::Bridge::Vias);
    super::tests::outline(&mut s);

    // Find the two distinct nets participating in the short, and assign a via limit (0) to ONLY
    // the first one. The second shorted net has no class at all.
    let baseline = s.check_design(&json!({})).unwrap();
    let short_hit = findings(&baseline, "short").into_iter().next().expect("fixture must contain a short");
    let short_nets = short_hit["nets"].as_array().unwrap();
    assert!(short_nets.len() >= 2, "{baseline}");
    let net_a = short_nets[0]["net"].as_u64().unwrap() as usize;
    let name_a = short_nets[0]["name"].as_str().unwrap().to_owned();
    let name_b = short_nets[1]["name"].as_str().unwrap().to_owned();
    let pad_a = view(&s)
        .footprints()
        .find_map(|fp| fp.pads.iter().find(|pad| pad.net_membership == Some(net_a)).map(|pad| format!("{}:{}", fp.id, pad.number)))
        .expect("shorted net A must have a pad");
    let target_a = json!(view(&s).net_class_target_for_copper(&pad_a).unwrap().unwrap());

    let class_id = create_class(&mut s, "StrictA", Some(0));
    s.apply(nets::SET_CLASSES, &json!({"target":target_a,"classes":[class_id],"expected_revision":s.revision()})).unwrap();

    let report = s.check_design(&json!({})).unwrap();
    assert!(findings(&report, "via_count").is_empty(), "{report}");
    let unavailable = findings(&report, "via_count_unavailable");
    assert_eq!(unavailable.len(), 1, "only net A should be checked, never leaked to net B: {report}");
    let msg = unavailable[0]["message"].as_str().unwrap();
    assert!(msg.contains(&name_a) && msg.contains("shorted"), "{msg}");
    assert_eq!(unavailable[0]["nets"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(unavailable[0]["nets"][0]["name"], name_a);
    assert!(!msg.contains(&name_b) || name_a == name_b, "{msg}");
}

/// A limited net joined by copper to a pin without a net is shorted, as the short check reports
/// it: its via count is not measured, in the synchronous check and in the resumable job.
#[test]
fn net_shorted_to_a_pin_without_a_net_is_not_measured() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"board":board,"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let sheet = s.project().unwrap().sheet_target();
    for index in 0..2 {
        let x_nm = index * 10_000_000;
        s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        s.apply(
            crate::PLACE_FOOTPRINT,
            &json!({"board":board,"sheet":sheet.id(),"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},
            "x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let first = s.project().unwrap().symbols()[0].terminals()[0];
    let at = s.project().unwrap().terminal_position(first).unwrap();
    s.apply(crate::net_labels::ADD, &json!({"name":"A","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    super::tests::outline(&mut s);
    let (netted, copper_id) = view(&s)
        .footprints()
        .find_map(|fp| fp.pads.iter().find(|pad| pad.net.is_some()).map(|pad| (pad.center, format!("{}:{}", fp.id, pad.number))))
        .expect("the first resistor has one pad on net A");
    let free = view(&s).footprints().find(|fp| fp.pads.iter().all(|pad| pad.net.is_none())).expect("the second resistor has no nets").pads[0].center;
    let target = json!(view(&s).net_class_target_for_copper(&copper_id).unwrap().unwrap());
    let class = create_class(&mut s, "NoVias", Some(0));
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class],"expected_revision":s.revision()})).unwrap();
    let clean = s.check_design(&json!({})).unwrap();
    assert!(findings(&clean, "via_count").is_empty() && findings(&clean, "via_count_unavailable").is_empty(), "{clean}");

    let front = copper_layers(&s)[0];
    let below = |at: Point| Point { x_nm: at.x_nm, y_nm: at.y_nm + 3_000_000 };
    let route = [netted, below(netted), below(free), free];
    s.apply(ADD_TRACKS, &json!({"board":board,"layer":front,"width_nm":200_000,"points":route,"expected_revision":s.revision()})).unwrap();
    let report = s.check_design(&json!({})).unwrap();
    assert_eq!(findings(&report, "short").len(), 1, "{report}");
    assert!(findings(&report, "via_count").is_empty(), "{report}");
    let unavailable = findings(&report, "via_count_unavailable");
    assert_eq!(unavailable.len(), 1, "{report}");
    assert!(unavailable[0]["message"].as_str().unwrap().contains("shorted"), "{report}");

    let mut job = s.design_check_job(&json!({})).unwrap();
    while !job.step(1) {}
    assert_eq!(json!(job.take_report().unwrap()), report);
}

/// Resumable `CheckJob` with budget 1 matches the synchronous `check_design` report byte-for-byte
/// when both `via_count` and `via_count_unavailable` findings are present.
#[test]
fn resumable_check_job_matches_sync_report_for_via_count() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let (from_a, to_a, target_a, net_a, _) = two_pad_net(&s);
    let (_, target_b, _, _) = other_net(&s, net_a);
    route_with_vias(&mut s, from_a, to_a, from_a.y_nm.max(to_a.y_nm) + 3_000_000, 2);
    let class_id = create_class(&mut s, "MaxOne", Some(1));
    s.apply(nets::SET_CLASSES, &json!({"target":target_a,"classes":[class_id],"expected_revision":s.revision()})).unwrap();
    // Net B stays unrouted -> `via_count_unavailable`.
    s.apply(nets::SET_CLASSES, &json!({"target":target_b,"classes":[class_id],"expected_revision":s.revision()})).unwrap();

    let expected = s.check_design(&json!({})).unwrap();
    assert_eq!(findings(&expected, "via_count").len(), 1);
    assert_eq!(findings(&expected, "via_count_unavailable").len(), 1);

    let mut job = s.design_check_job(&json!({})).unwrap();
    while !job.step(1) {}
    let resumable = json!(job.take_report().unwrap());
    assert_eq!(resumable, expected);
}

/// The resumable via count pass yields inside one net's contact scan: a budget smaller than
/// the net's copper pairs spreads the scan over several steps, with the same report.
#[test]
fn resumable_via_count_yields_inside_one_nets_contact_scan() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let (from, to, target, _, _) = two_pad_net(&s);
    route_with_vias(&mut s, from, to, from.y_nm.max(to.y_nm) + 3_000_000, 2);
    let class_id = create_class(&mut s, "MaxOne", Some(1));
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();
    let expected = s.check_design(&json!({})).unwrap();
    assert_eq!(findings(&expected, "via_count").len(), 1, "{expected}");

    let mut job = s.design_check_job(&json!({})).unwrap();
    while job.progress().stage != "Via count" {
        assert!(!job.step(5));
    }
    let mut steps = 0;
    while job.progress().stage == "Via count" {
        assert_eq!(job.progress(), CheckProgress { stage: "Via count", completed: 0, total: 1 });
        assert!(!job.step(5));
        steps += 1;
    }
    // Two pads, five tracks and two vias give 36 copper pairs: at least 8 steps of 5.
    assert!(steps >= 8, "the scan of one net ran in {steps} steps");
    while !job.step(5) {}
    assert_eq!(json!(job.take_report().unwrap()), expected);
}

/// A resumable via count pass resolves the tracks, arcs and vias it examines as often over many
/// small steps as the synchronous check does in one slice: each step resolves only the nets it
/// finishes, not every copper object of the board again.
#[test]
fn resumable_via_count_resolves_copper_identities_once() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let (from_a, to_a, target_a, net_a, _) = two_pad_net(&s);
    let (spans_b, target_b, _, _) = other_net(&s, net_a);
    route_with_vias(&mut s, from_a, to_a, from_a.y_nm.max(to_a.y_nm) + 3_000_000, 2);
    let (from_b, to_b) = spans_b[0];
    route_with_vias(&mut s, from_b, to_b, from_b.y_nm.min(to_b.y_nm) - 3_000_000, 0);
    for (index, &(from, to)) in spans_b.iter().enumerate().skip(1) {
        route_with_vias(&mut s, from, to, from.y_nm.min(to.y_nm) - 3_000_000 * (index as i64 + 1), 0);
    }
    let class_id = create_class(&mut s, "MaxOne", Some(1));
    for target in [target_a, target_b] {
        s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();
    }
    let resolved = || crate::board::power::voltage_drop::graph::IDENTITIES.with(std::cell::Cell::get);

    let before = resolved();
    let expected = s.check_design(&json!({})).unwrap();
    let synchronous = resolved() - before;
    assert!(synchronous > 0, "the synchronous check resolved no copper");
    assert!(findings(&expected, "via_count_unavailable").iter().all(|finding| !finding["message"].as_str().unwrap().contains("incomplete")));

    let mut job = s.design_check_job(&json!({})).unwrap();
    while job.progress().stage != "Via count" {
        assert!(!job.step(5));
    }
    let before = resolved();
    let mut steps = 0;
    while job.progress().stage == "Via count" {
        assert!(!job.step(5));
        steps += 1;
    }
    assert!(steps > 2, "the via count pass ran in {steps} steps");
    assert_eq!(resolved() - before, synchronous, "copper resolved over {steps} steps");
    while !job.step(5) {}
    assert_eq!(json!(job.take_report().unwrap()), expected);
}

/// The synchronous check prepares board copper once, even when one net's copper pairs exceed
/// the resumable job's per-step budget.
#[test]
fn synchronous_via_count_prepares_board_copper_once() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let layers = copper_layers(&s);
    let (from_a, to_a, target_a, net_a, _) = two_pad_net(&s);
    let (spans_b, target_b, _, _) = other_net(&s, net_a);
    // Each net gets long legs carrying 110 vias: about 6,500 copper pairs, more than one
    // 4,096 slice. Net A runs down from its pads, net B up, so their copper stays apart.
    let long_net = |s: &mut Session, from: Point, to: Point, down: i64| {
        let corner = |x_nm: i64| Point { x_nm, y_nm: from.y_nm + down * 60_000_000 };
        s.apply(
            ADD_TRACKS,
            &json!({"layer":layers[0],"width_nm":250_000,"points":[from, corner(from.x_nm), corner(to.x_nm), to],"expected_revision":s.revision()}),
        )
        .unwrap();
        for step in 0..55 {
            for x_nm in [from.x_nm, to.x_nm] {
                let at = Point { x_nm, y_nm: from.y_nm + down * (3_000_000 + step * 1_000_000) };
                s.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
            }
        }
    };
    long_net(&mut s, from_a, to_a, 1);
    // Net B has several airwires: the first carries the vias, the rest only complete the net
    // so it reaches the copper build whatever its outcome.
    long_net(&mut s, spans_b[0].0, spans_b[0].1, -1);
    for (index, &(from, to)) in spans_b.iter().enumerate().skip(1) {
        route_with_vias(&mut s, from, to, from.y_nm.min(to.y_nm) - 3_000_000 * (index as i64 + 1), 0);
    }
    let class_id = create_class(&mut s, "MaxOne", Some(1));
    for target in [target_a, target_b] {
        s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();
    }

    let prepared = || crate::board::power::voltage_drop::graph::PREPARED.with(std::cell::Cell::get);
    let before = prepared();
    let report = s.check_design(&json!({})).unwrap();
    let over = findings(&report, "via_count");
    assert!(over.iter().any(|finding| finding["message"].as_str().unwrap().contains("110 vias")), "{report}");
    assert!(
        findings(&report, "via_count_unavailable").iter().all(|finding| !finding["message"].as_str().unwrap().contains("incomplete")),
        "{report}"
    );
    assert_eq!(prepared() - before, 1, "board copper prepared more than once");
}

/// An arc whose two ends sit in one pad and whose sweep crosses the net's other pad closes a
/// copper loop through the first pad, so the net is not measured. The same arc ending in the
/// second pad touches the first pad at one end only and stays measurable.
#[test]
fn arc_leaving_and_reentering_one_pad_is_a_copper_loop() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let layers = copper_layers(&s);
    let (from, to, target, _, name) = two_pad_net(&s);
    assert_eq!(from.y_nm, to.y_nm, "the fixture's two pads share one row");
    let sign = (to.x_nm - from.x_nm).signum();
    let radius = (to.x_nm - from.x_nm).abs() / 2;
    let center = Point { x_nm: from.x_nm + sign * radius, y_nm: from.y_nm };
    // Ends mirrored about the row share one radius exactly and stay inside the 0402 pads.
    let rise = 150_000;
    let run = ((radius * radius - rise * rise) as f64).sqrt().round() as i64;
    let near = |dy: i64| Point { x_nm: center.x_nm - sign * run, y_nm: from.y_nm + dy };
    let far = |dy: i64| Point { x_nm: center.x_nm + sign * run, y_nm: from.y_nm + dy };
    // Increasing board angle (Y down) is clockwise; it sweeps from the first pad over the top.
    let direction = if sign > 0 { "clockwise" } else { "counterclockwise" };
    let set_arc = |s: &mut Session, end: Point| {
        let arc = json!({"id":Uuid::from_u128(0x1390),"layer":layers[0],"width_nm":250_000,"center":center,"start":near(-rise),"end":end,"direction":direction});
        s.apply(crate::board::arc::SET_ARCS, &json!({"board":view(s).target.board,"arcs":[arc],"expected_revision":s.revision()})).unwrap();
    };
    let class_id = create_class(&mut s, "NoVias", Some(0));
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();

    set_arc(&mut s, near(rise));
    let report = s.check_design(&json!({})).unwrap();
    assert!(findings(&report, "via_count").is_empty(), "{report}");
    let unavailable = findings(&report, "via_count_unavailable");
    assert_eq!(unavailable.len(), 1, "{report}");
    let message = unavailable[0]["message"].as_str().unwrap();
    assert!(message.contains(&name) && message.contains("loop"), "{message}");

    set_arc(&mut s, far(-rise));
    let report = s.check_design(&json!({})).unwrap();
    assert!(findings(&report, "via_count").is_empty(), "{report}");
    assert!(findings(&report, "via_count_unavailable").is_empty(), "{report}");
}

/// `max_via_count` selects `pcbcraft-net-classes/8` and `pcbcraft-project/89` only while set,
/// round-trips losslessly (including alongside class thermal settings), preserves on omitted
/// update, clears with `null`, and refuses invalid formats/bounds.
#[test]
fn max_via_count_persistence_format_and_validation() {
    let mut s = routed_fixture();
    let class_id = create_class(&mut s, "Clock", None);
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(document(&plain, ENTRY_POINT)["format"], CURRENT_PROJECT_FORMAT);
    assert_eq!(document(&plain, ENTRY_POINT)["net_classes"]["format"], FORMAT);

    // Setting `max_via_count` switches to project/89 and net-classes/8.
    s.apply(net_classes::UPDATE, &json!({"class":class_id,"name":"Clock","rules":{},"max_via_count":2,"expected_revision":s.revision()})).unwrap();
    let with_limit = encode_documents(s.snapshot().unwrap()).unwrap();
    let entry = document(&with_limit, ENTRY_POINT);
    assert_eq!(entry["format"], "pcbcraft-project/89");
    assert_eq!(entry["net_classes"]["format"], VIA_COUNT_FORMAT);
    assert_eq!(entry["net_classes"]["definitions"][0]["max_via_count"], 2);
    assert_eq!(encode_documents(decode_documents(&with_limit).unwrap()).unwrap(), with_limit);
    let packed = encode_packed(s.snapshot().unwrap()).unwrap();
    assert_eq!(decode_packed(&packed).unwrap().documents, with_limit);

    // Omitting `max_via_count` on update keeps the limit and does not bump revision on no-op.
    let rev_before = s.revision();
    let class_rev_before = s.project().unwrap().net_classes().get(class_id).unwrap().revision;
    s.apply(net_classes::UPDATE, &json!({"class":class_id,"name":"Clock","rules":{},"expected_revision":rev_before})).unwrap();
    assert_eq!(s.revision(), rev_before);
    assert_eq!(s.project().unwrap().net_classes().get(class_id).unwrap().revision, class_rev_before);
    assert_eq!(s.project().unwrap().net_classes().get(class_id).unwrap().max_via_count, Some(2));

    // Coexistence with class thermal settings stays in project/89 and net-classes/8.
    s.apply(
        net_classes::UPDATE,
        &json!({"class":class_id,"name":"Clock","rules":{},"thermal":{"connection":"solid"},"expected_revision":s.revision()}),
    )
    .unwrap();
    let both = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(document(&both, ENTRY_POINT)["format"], "pcbcraft-project/89");
    assert_eq!(document(&both, ENTRY_POINT)["net_classes"]["format"], VIA_COUNT_FORMAT);
    assert_eq!(encode_documents(decode_documents(&both).unwrap()).unwrap(), both);

    // Clearing `max_via_count` while thermal remains drops back to project/75 and net-classes/2.
    s.apply(net_classes::UPDATE, &json!({"class":class_id,"name":"Clock","rules":{},"max_via_count":null,"expected_revision":s.revision()})).unwrap();
    let thermal_only = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(document(&thermal_only, ENTRY_POINT)["format"], "pcbcraft-project/75");
    assert_eq!(document(&thermal_only, ENTRY_POINT)["net_classes"]["format"], THERMAL_FORMAT);

    // Clearing thermal too returns to CURRENT_PROJECT_FORMAT and net-classes/1.
    s.apply(net_classes::UPDATE, &json!({"class":class_id,"name":"Clock","rules":{},"thermal":{},"expected_revision":s.revision()})).unwrap();
    let cleared = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(document(&cleared, ENTRY_POINT)["format"], CURRENT_PROJECT_FORMAT);
    assert_eq!(document(&cleared, ENTRY_POINT)["net_classes"]["format"], FORMAT);

    // Undo restores thermal-only, then both.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), thermal_only);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), both);

    // Format and range refusals.
    refused(&with_limit, |v| v["net_classes"]["format"] = json!(FORMAT), "Class maximum via count requires pcbcraft-net-classes/8");
    refused(&with_limit, |v| v["net_classes"]["format"] = json!(THERMAL_FORMAT), "Class maximum via count requires pcbcraft-net-classes/8");
    refused(&with_limit, |v| v["net_classes"]["format"] = json!("pcbcraft-net-classes/6"), "Class maximum via count requires pcbcraft-net-classes/8");
    refused(&with_limit, |v| v["net_classes"]["format"] = json!("pcbcraft-net-classes/7"), "Class maximum via count requires pcbcraft-net-classes/8");
    refused(&plain, |v| v["net_classes"]["format"] = json!("pcbcraft-net-classes/9"), "Unsupported net-class format");
    refused(&plain, |v| v["net_classes"]["format"] = json!(VIA_COUNT_FORMAT), "requires a class maximum via count");
    refused(&with_limit, |v| v["net_classes"]["definitions"][0]["max_via_count"] = json!(1001), "max_via_count must be an integer from 0 to 1000");
    refused(&with_limit, |v| v["format"] = json!("pcbcraft-project/75"), "Class maximum via count requires pcbcraft-project/89");
    refused(&plain, |v| v["format"] = json!("pcbcraft-project/89"), "that format requires it");
    refused(&with_limit, |v| v["format"] = json!("pcbcraft-project/86"), "Class maximum via count requires pcbcraft-project/89");
    // The panel format is refused first: it requires a panel recipe, and this project has none.
    refused(&with_limit, |v| v["format"] = json!("pcbcraft-project/87"), "pcbcraft-project/87 requires at least one panel recipe");
    refused(
        &with_limit,
        |v| v["format"] = json!("pcbcraft-project/90"),
        "saved by a newer PCBCraft in format pcbcraft-project/90; this version reads formats up to pcbcraft-project/89",
    );

    // Command boundary refuses out-of-range and non-integer values.
    assert!(s.apply(net_classes::CREATE, &json!({"name":"Bad1","rules":{},"max_via_count":1001,"expected_revision":s.revision()})).is_err());
    assert!(s.apply(net_classes::CREATE, &json!({"name":"Bad2","rules":{},"max_via_count":-1,"expected_revision":s.revision()})).is_err());
    assert!(s.apply(net_classes::CREATE, &json!({"name":"Bad3","rules":{},"max_via_count":"2","expected_revision":s.revision()})).is_err());
}

/// A limited net whose terminals are missing from the accepted connectivity (added to the
/// schematic after the board's last accepted update) is reported as not measured, never passed,
/// and borrows no other net's copper. The resumable job reports the same.
#[test]
fn limited_net_missing_from_accepted_connectivity_is_not_measured() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let (from, to, target, net, _) = two_pad_net(&s);
    route_with_vias(&mut s, from, to, from.y_nm.max(to.y_nm) + 3_000_000, 2);
    let class_id = create_class(&mut s, "MaxOne", Some(1));
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();
    assert_eq!(findings(&s.check_design(&json!({})).unwrap(), "via_count").len(), 1);

    // Drop the net's terminals from the accepted baseline, as if the net were added after it.
    let mut pending = s.snapshot().unwrap().as_ref().clone();
    let board = std::sync::Arc::make_mut(&mut pending.board);
    let baseline = std::sync::Arc::make_mut(board.baseline.as_mut().unwrap());
    baseline.nets[net].terminals.clear();
    s.open_snapshot(std::sync::Arc::new(pending));

    let report = s.check_design(&json!({})).unwrap();
    assert!(findings(&report, "via_count").is_empty(), "{report}");
    let unavailable = findings(&report, "via_count_unavailable");
    assert_eq!(unavailable.len(), 1, "{report}");
    assert!(unavailable[0]["message"].as_str().unwrap().contains("accepted connectivity"), "{report}");

    let mut job = s.design_check_job(&json!({})).unwrap();
    while !job.step(5) {}
    assert_eq!(json!(job.take_report().unwrap()), report);
}

#[test]
fn limited_net_partly_missing_from_accepted_connectivity_is_not_measured() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let (from, to, target, net, _) = two_pad_net(&s);
    route_with_vias(&mut s, from, to, from.y_nm.max(to.y_nm) + 3_000_000, 2);
    let class_id = create_class(&mut s, "MaxOne", Some(1));
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();
    assert_eq!(findings(&s.check_design(&json!({})).unwrap(), "via_count").len(), 1);

    // Keep one accepted terminal, as if the net gained its other terminal after acceptance.
    let mut pending = s.snapshot().unwrap().as_ref().clone();
    let board = std::sync::Arc::make_mut(&mut pending.board);
    let baseline = std::sync::Arc::make_mut(board.baseline.as_mut().unwrap());
    baseline.nets[net].terminals.truncate(1);
    s.open_snapshot(std::sync::Arc::new(pending));

    let report = s.check_design(&json!({})).unwrap();
    assert!(findings(&report, "via_count").is_empty(), "{report}");
    let unavailable = findings(&report, "via_count_unavailable");
    assert_eq!(unavailable.len(), 1, "{report}");
    assert!(unavailable[0]["message"].as_str().unwrap().contains("accepted connectivity"), "{report}");

    let mut job = s.design_check_job(&json!({})).unwrap();
    while !job.step(5) {}
    assert_eq!(json!(job.take_report().unwrap()), report);
}

/// A limited net that joins two nets the board accepted separately is not measured: each accepted
/// part alone is within the limit, and neither count is the count of the net as it is now.
#[test]
fn limited_net_joining_two_accepted_nets_is_not_measured() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let (_, _, target, net, _) = two_pad_net(&s);
    let class_id = create_class(&mut s, "NoVias", Some(0));
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();

    // Accept the net's two terminals as two nets, as if the schematic joined them afterwards.
    let mut pending = s.snapshot().unwrap().as_ref().clone();
    let board = std::sync::Arc::make_mut(&mut pending.board);
    let baseline = std::sync::Arc::make_mut(board.baseline.as_mut().unwrap());
    let mut other = baseline.nets[net].clone();
    other.terminals = baseline.nets[net].terminals.split_off(1);
    assert_eq!((baseline.nets[net].terminals.len(), other.terminals.len()), (1, 1));
    baseline.nets.push(other);
    s.open_snapshot(std::sync::Arc::new(pending));

    let report = s.check_design(&json!({})).unwrap();
    assert!(findings(&report, "via_count").is_empty(), "{report}");
    let unavailable = findings(&report, "via_count_unavailable");
    assert_eq!(unavailable.len(), 1, "{report}");
    assert!(unavailable[0]["message"].as_str().unwrap().contains("accepted connectivity"), "{report}");

    let mut job = s.design_check_job(&json!({})).unwrap();
    while !job.step(5) {}
    assert_eq!(json!(job.take_report().unwrap()), report);
}

/// A limited net is not measured while the board still accepts it together with a terminal that
/// the schematic has since moved to another net: the accepted copper tree, with the via on the
/// other branch, is not the net that carries the limit.
#[test]
fn limited_net_split_from_its_accepted_net_is_not_measured() {
    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let (from, to, target, net, _) = two_pad_net(&s);
    // A pad of another net, joined below to the limited net by copper with one via.
    let (moved, at) = {
        let rats = view(&s).ratsnest().unwrap();
        let line = rats.lines.iter().find(|line| line.net != net).expect("fixture needs two distinct nets");
        (TerminalKey { component: line.from.terminal.component, terminal: line.from.terminal.terminal.clone() }, line.from.position)
    };
    route_with_vias(&mut s, from, to, from.y_nm.max(to.y_nm) + 3_000_000, 0);
    let class_id = create_class(&mut s, "NoVias", Some(0));
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();

    // Accept that pad's terminal as part of the limited net, as if the schematic split it off afterwards.
    let mut pending = s.snapshot().unwrap().as_ref().clone();
    let board = std::sync::Arc::make_mut(&mut pending.board);
    let baseline = std::sync::Arc::make_mut(board.baseline.as_mut().unwrap());
    for accepted in &mut baseline.nets {
        accepted.terminals.retain(|terminal| *terminal != moved);
    }
    baseline.nets[net].terminals.push(moved);
    baseline.nets[net].terminals.sort();
    s.open_snapshot(std::sync::Arc::new(pending));
    route_with_vias(&mut s, at, from, from.y_nm.min(at.y_nm) - 3_000_000, 1);

    let report = s.check_design(&json!({})).unwrap();
    assert!(findings(&report, "via_count").is_empty(), "{report}");
    let unavailable = findings(&report, "via_count_unavailable");
    assert_eq!(unavailable.len(), 1, "{report}");
    assert!(unavailable[0]["message"].as_str().unwrap().contains("accepted connectivity"), "{report}");

    let mut job = s.design_check_job(&json!({})).unwrap();
    while !job.step(5) {}
    assert_eq!(json!(job.take_report().unwrap()), report);
}

/// Via count findings on nets with many vias keep the page cursor bounded: each cursor stays
/// within the limit and parses again, and paging one finding at a time lists every finding in
/// the order of the full report.
#[test]
fn via_count_findings_with_many_vias_keep_the_cursor_bounded() {
    let s = routed_fixture();
    let board = view(&s);
    let finding = |kind: Kind, net: u128| Violation {
        origin: Default::default(),
        kind,
        message: format!("Net {net}"),
        at: Point { x_nm: 0, y_nm: 0 },
        items: (0..400u128).map(|via| Uuid::from_u128(net << 64 | via).to_string()).collect(),
        clearance: None,
        nets: Vec::new(),
        measure: None,
    };
    let all = [finding(Kind::ViaCount, 1), finding(Kind::ViaCount, 2), finding(Kind::ViaCountUnavailable, 3), finding(Kind::ViaCountUnavailable, 4)];
    let check = |page: Page| {
        let mut found = Findings::new(page);
        all.iter().cloned().for_each(|violation| found.push(violation));
        found.finish(board, board.effective_rules(), None)
    };
    let full = check(Page::default());
    let mut listed = Vec::new();
    let mut page = Page { limit: 1, ..Page::default() };
    while listed.len() < all.len() {
        let report = check(page);
        listed.extend(report.violations.iter().cloned());
        let Some(next) = report.next else { break };
        let params = json!({"after":next,"limit":1});
        assert!(params["after"].as_str().unwrap().len() <= MAX_CURSOR_LEN, "cursor of {} bytes", params["after"].as_str().unwrap().len());
        page = Page::from_params(&params).unwrap();
    }
    assert_eq!(listed, full.violations);
}

/// Via count findings cannot be waived: `via_count` names every via of its net and changes with
/// each via, and `via_count_unavailable` says the count was not measured. Both are listed in
/// [`Kind::ALL`], an unmeasured net marks the check incomplete, and `pcb.waive_finding` refuses a
/// real `via_count` finding.
#[test]
fn via_count_findings_are_listed_and_cannot_be_waived() {
    assert!(Kind::ALL.contains(&Kind::ViaCount) && Kind::ALL.contains(&Kind::ViaCountUnavailable));
    assert!(!Kind::ViaCount.can_be_waived() && !Kind::ViaCountUnavailable.can_be_waived());
    assert!(Kind::ViaCountUnavailable.is_incomplete() && !Kind::ViaCount.is_incomplete());

    let mut s = routed_fixture();
    super::tests::outline(&mut s);
    let (from, to, target, _, _) = two_pad_net(&s);
    route_with_vias(&mut s, from, to, from.y_nm.max(to.y_nm) + 3_000_000, 2);
    let class_id = create_class(&mut s, "LowVia", Some(1));
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":s.revision()})).unwrap();
    let report = s.check_design(&json!({})).unwrap();
    let finding = findings(&report, "via_count")[0].clone();
    let refused = s.apply(super::waivers::WAIVE_FINDING, &json!({"finding":finding,"reason":"Agreed","expected_revision":s.revision()}));
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(s.check_design(&json!({})).unwrap(), report);
}
