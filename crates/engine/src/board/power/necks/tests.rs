//! Current-neck acceptance through the shared commands. Intent values are made up for the
//! tests; required widths come from the shared estimate rather than from any table.

use super::{CURRENT_NECKS, is_neck};
use crate::{
    ADD_TRACKS, SET_BOARD_SETUP, Session,
    board::{
        power::{CopperClass, ipc2221_capacity_a, resolve_net_membership, width_estimate},
        track::tests::{copper_layers, routed_fixture, view},
        view::PadView,
    },
    net_classes,
    nets::{ClassTarget, SET_CLASSES, State, intent},
    schematic::Point,
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

/// Route one 0.2 mm front track from the first connected pad 3 mm into free space. With
/// `thickness`, both copper strata first get a finished 35 µm nominal thickness. Returns the
/// session, the routed pad's persistent net and the front copper layer.
fn routed(thickness: bool) -> (Session, Uuid, Uuid) {
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    if thickness {
        set_thickness(&mut session);
    }
    let start = routed_pad(&session).center;
    let end = Point { x_nm: start.x_nm, y_nm: start.y_nm - 3_000_000 };
    session
        .apply(ADD_TRACKS, &json!({"board":board,"layer":layer,"points":[start,end],"width_nm":200_000,"expected_revision":session.revision()}))
        .unwrap();
    let net = net_of(&session, routed_pad(&session).net_membership.unwrap());
    (session, net, layer)
}

/// Set every copper stratum to a 35 µm nominal finished thickness and initialize
/// `layer_groups` to an empty array when absent before applying the board setup.
fn set_thickness(session: &mut Session) {
    let board = view(session).target.board;
    let mut setup = serde_json::to_value(session.project().unwrap().board.setup.as_ref().unwrap()).unwrap();
    for stratum in setup["stackup"]["strata"].as_array_mut().unwrap() {
        if stratum["kind"] == "copper" {
            stratum["thickness_nm"] = json!(35_000);
            stratum["thickness_basis"] = json!("nominal");
        }
    }
    if setup["stackup"].get("layer_groups").is_none() {
        setup["stackup"]["layer_groups"] = json!([]);
    }
    session.apply(SET_BOARD_SETUP, &json!({"board":board,"setup":setup,"expected_revision":session.revision()})).unwrap();
}

/// The pad the fixture routes from: the first pad on a connected net.
fn routed_pad(session: &Session) -> PadView {
    view(session).footprints().flat_map(|footprint| footprint.pads.into_iter()).find(|pad| pad.net_membership.is_some()).unwrap()
}

/// The active registry net that resolves to one board membership.
fn net_of(session: &Session, membership: usize) -> Uuid {
    let project = session.project().unwrap();
    let board_view = view(session);
    project
        .net_registry
        .records
        .iter()
        .filter(|record| matches!(record.state, State::Active {}))
        .find(|record| {
            let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: record.id };
            matches!(resolve_net_membership(project, board_view, &target), Ok((resolved, _)) if resolved == membership)
        })
        .expect("the routed pad belongs to an active net")
        .id
}

/// Made-up current and rise inputs in their canonical spelling.
fn inputs(current: &str, rise: &str) -> Value {
    json!({"maximum_continuous_current":{"value":current,"unit":"A"},"allowed_temperature_rise":{"value":rise,"unit":"K"}})
}

/// Author intent on one target through the shared command.
fn set_intent(session: &mut Session, target: Value, values: Value) {
    session.apply(intent::SET, &json!({"version":1,"target":target,"intent":values,"expected_revision":session.revision()})).unwrap();
}

fn net_target(session: &Session, net: Uuid) -> Value {
    let project = session.project().unwrap();
    json!({"kind":"net","address":{"project":project.id,"scope":project.net_scope(),"net":net}})
}

fn class_target(session: &Session, class: Uuid) -> Value {
    json!({"kind":"net_class","project":session.project().unwrap().id,"class":class})
}

/// Create a class and return its identity.
fn class(session: &mut Session, name: &str) -> Uuid {
    session.apply(net_classes::CREATE, &json!({"name":name,"rules":{},"expected_revision":session.revision()})).unwrap();
    session.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id
}

/// Bind classes to the net through its persistent address.
fn bind(session: &mut Session, net: Uuid, classes: &[Uuid]) {
    let target = {
        let project = session.project().unwrap();
        json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net})
    };
    session.apply(SET_CLASSES, &json!({"target":target,"classes":classes,"expected_revision":session.revision()})).unwrap();
}

fn necks(session: &mut Session) -> Value {
    session.execute(CURRENT_NECKS, &json!({})).unwrap()["current_necks"].clone()
}

/// The report row of one net.
fn row(report: &Value, net: Uuid) -> Value {
    report["nets"].as_array().unwrap().iter().find(|row| row["net"] == json!(net)).cloned().expect("the net is listed")
}

/// The width the shared estimate requires on one layer at a 10 K rise.
fn required(session: &Session, layer: Uuid, current: &str) -> i64 {
    width_estimate(session.project().unwrap().board_setup(), layer, current, "10").0.expect("finished copper gives a requirement")
}

/// The routed pad's narrowest land dimension on one layer.
fn pad_min(session: &Session, layer: Uuid) -> i64 {
    let land = routed_pad(session).copper_land_on(layer).expect("the routed pad has copper on the routed layer");
    land.size_nm.0.min(land.size_nm.1)
}

fn active_nets(session: &Session) -> usize {
    session.project().unwrap().net_registry.records.iter().filter(|record| matches!(record.state, State::Active {})).count()
}

/// Strictly narrower is a neck; an exact match passes.
#[test]
fn only_strictly_narrower_copper_is_a_neck() {
    assert!(is_neck(99_999, 100_000));
    assert!(!is_neck(100_000, 100_000));
    assert!(!is_neck(100_001, 100_000));
}

/// A track narrower than the width its net's authored current needs is a neck with both
/// widths, the segment and its ends. The query edits nothing and an explicit board matches
/// the default.
#[test]
fn tracks_narrower_than_net_intent_are_necks() {
    let (mut session, net, layer) = routed(true);
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("1", "10"));
    let revision = session.revision();
    let before = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let reply = session.execute(CURRENT_NECKS, &json!({})).unwrap();
    assert_eq!(before, crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap());
    assert_eq!(session.revision(), revision);
    assert_eq!(reply["revision"], json!(revision));
    let board = view(&session).target.board;
    assert_eq!(session.execute(CURRENT_NECKS, &json!({"board":board})).unwrap(), reply);
    assert!(session.execute(CURRENT_NECKS, &json!({"board":Uuid::from_u128(0x6e65636b)})).is_err());

    let report = &reply["current_necks"];
    assert_eq!(report["version"], 2);
    assert_eq!(report["method"]["name"], "ipc2221a_fig6_4_v1");
    assert_eq!(report["method"]["checked"], json!(["tracks", "arc_tracks", "pad_entry", "filled_zones", "vias"]));
    assert_eq!(report["method"]["not_checked"], json!(["branch_currents", "thermal_coupling"]));
    assert!(report["method"]["via_barrel"]["count"].as_str().unwrap().contains("thin plating"));
    let need = required(&session, layer, "1");
    assert!(need > 200_000, "1 A needs more than the routed 0.2 mm, got {need} nm");
    let row = row(report, net);
    assert_eq!(row["status"], "necks");
    assert_eq!(row["source"], json!({"net": net}));
    assert_eq!(row["current"], json!({"value":"1","unit":"A","provenance":"authored"}));
    assert_eq!(row["temperature_rise"], json!({"value":"10","unit":"K","provenance":"authored"}));
    assert_eq!(row["segments_checked"], 1);
    assert_eq!(row["segments_unknown"], 0);
    assert_eq!(row["necks"], 1);
    let layers = row["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 2, "one requirement per copper layer");
    let front = layers.iter().find(|row| row["layer"] == json!(layer)).unwrap();
    assert_eq!(front["required_width_nm"], need);
    assert_eq!(front["layer_class"], "outer");
    assert_eq!(front["thickness_source"], "finished");
    assert_eq!(front["thickness_nm"], 35_000);
    assert_eq!(front["status"], "unverified");

    let track = view(&session).tracks()[0].clone();
    let findings = report["findings"].as_array().unwrap();
    let neck = findings.iter().find(|finding| finding["kind"] == "current_neck").unwrap();
    assert_eq!(neck["items"], json!([track.id.to_string()]));
    let detail = &neck["detail"];
    assert_eq!(detail["actual_width_nm"], 200_000);
    assert_eq!(detail["required_width_nm"], need);
    assert_eq!(detail["segment"], "track");
    assert_eq!(detail["layer"], json!(layer));
    assert_eq!(detail["layer_class"], "outer");
    assert_eq!(detail["net"], json!(net));
    assert_eq!(detail["basis"], "current_intent");
    assert_eq!(detail["location"], json!({"start": track.start, "end": track.end}));
    assert!(neck["message"].as_str().unwrap().contains(&format!("{need} nm")));

    // The routed pad is the only pad entered; it is a finding only when its land is narrower.
    let pad_entries = usize::from(pad_min(&session, layer) < need);
    assert_eq!(row["pads_checked"], 1);
    assert_eq!(row["pad_entries"], pad_entries);
    assert_eq!(findings.len(), 1 + pad_entries);
    let totals = &report["totals"];
    assert_eq!(totals["nets_with_intent"], 1);
    assert_eq!(totals["nets_scanned"], 1);
    assert_eq!(totals["necks"], 1);
    assert_eq!(totals["nets_without_intent"], active_nets(&session) - 1);
    assert_eq!(report["net_total"], 1);
    assert_eq!(report["nets_omitted"], 0);
    assert_eq!(report["finding_total"], 1 + pad_entries);
    assert_eq!(report["findings_omitted"], 0);
}

/// One request checks both routed nets, keeping their different requirements and findings apart.
#[test]
fn one_scan_uses_each_nets_own_current() {
    let (mut session, first, layer) = routed(true);
    let membership = routed_pad(&session).net_membership.unwrap();
    let other = view(&session)
        .footprints()
        .flat_map(|footprint| footprint.pads.into_iter())
        .find(|pad| pad.net_membership.is_some_and(|index| index != membership))
        .unwrap();
    let second = net_of(&session, other.net_membership.unwrap());
    let end = Point { x_nm: other.center.x_nm, y_nm: other.center.y_nm - 3_000_000 };
    session.apply(ADD_TRACKS, &json!({"layer":layer,"points":[other.center,end],"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
    for (net, current) in [(first, "0.5"), (second, "1")] {
        let target = net_target(&session, net);
        set_intent(&mut session, target, inputs(current, "10"));
    }

    let report = necks(&mut session);
    assert_eq!(report["totals"]["nets_scanned"], 2);
    assert_eq!(report["totals"]["segments_checked"], 2);
    assert_eq!(row(&report, first)["status"], "ok");
    assert_eq!(row(&report, second)["status"], "necks");
    assert_eq!(report["totals"]["necks"], 1);
    let detail = &report["findings"][0]["detail"];
    assert_eq!(detail["net"], json!(second));
    assert_eq!(detail["location"]["start"], json!(other.center));
    assert_eq!(detail["required_width_nm"], required(&session, layer, "1"));
}

/// An accepted split leaves a bridge with two intended owners. Neither can pass on the
/// strength of an adequate track on another island, or claim the bridge as its own.
#[test]
fn conflicting_route_keeps_both_owners_unchecked() {
    use crate::board::drc::short_tests::{Bridge, bridged_split};
    let mut session = bridged_split(Bridge::Track);
    set_thickness(&mut session);
    let bridge = view(&session).tracks()[0].clone();
    let pads: Vec<_> = view(&session).footprints().flat_map(|footprint| footprint.pads).collect();
    let owners = [bridge.start, bridge.end].map(|at| pads.iter().find(|pad| pad.center == at).unwrap().net_membership.unwrap());
    assert_ne!(owners[0], owners[1]);
    let start = pads.iter().find(|pad| pad.center != bridge.start && pad.net_membership == Some(owners[0])).unwrap().center;
    let end = Point { x_nm: start.x_nm, y_nm: start.y_nm - 3_000_000 };
    crate::board::track::tests::route(&mut session, bridge.layer, &[start, end]).unwrap();
    let nets = owners.map(|membership| net_of(&session, membership));
    for net in nets {
        let target = net_target(&session, net);
        set_intent(&mut session, target, inputs("0.5", "10"));
    }
    let report = necks(&mut session);
    for net in nets {
        let affected = row(&report, net);
        assert_eq!(affected["status"], "routes_unchecked");
        assert_eq!(affected["route_conflicts"], 1);
        assert_eq!(affected["routes_unresolved"], 0);
    }
    assert_eq!(row(&report, nets[0])["segments_checked"], 1);
    assert_eq!(report["totals"]["segments_checked"], 1);
    assert_eq!(report["totals"]["route_conflicts"], 2);
    assert_eq!(report["findings"], json!([]));
}

/// A stale via assignment makes only its own contact group unresolved.
#[test]
fn unresolved_route_does_not_hide_other_nets_findings() {
    let (mut session, first, layer) = routed(true);
    let membership = routed_pad(&session).net_membership.unwrap();
    let other = view(&session)
        .footprints()
        .flat_map(|footprint| footprint.pads)
        .find(|pad| pad.net_membership.is_some_and(|index| index != membership))
        .unwrap();
    let second = net_of(&session, other.net_membership.unwrap());
    let end = Point { x_nm: other.center.x_nm, y_nm: other.center.y_nm - 3_000_000 };
    crate::board::track::tests::route(&mut session, layer, &[other.center, end]).unwrap();
    let at = view(&session).tracks().iter().find(|track| track.width_nm == 200_000).unwrap().end;
    session.apply(crate::ADD_VIA, &json!({"at":at,"expected_revision":session.revision()})).unwrap();
    for net in [first, second] {
        let target = net_target(&session, net);
        set_intent(&mut session, target, inputs("1", "10"));
    }
    let mut project = (*session.snapshot().unwrap()).clone();
    let missing = crate::nets::NetAddress { project: project.id, scope: project.net_scope(), net: Uuid::from_u128(9876) };
    Arc::make_mut(&mut project.board).vias[0].net_assignment = Some(missing);
    session.open_snapshot(Arc::new(project));
    let report = necks(&mut session);
    let affected = row(&report, first);
    assert_eq!(affected["status"], "routes_unchecked");
    assert_eq!(affected["routes_unresolved"], 1);
    assert_eq!(affected["segments_checked"], 0);
    assert_eq!(report["totals"]["routes_unresolved"], 1);
    assert_eq!(row(&report, second)["status"], "necks");
    assert_eq!(report["findings"][0]["detail"]["net"], json!(second));
}

/// A requirement at or below the routed width passes, and so does a track exactly as wide as
/// the requirement.
#[test]
fn wide_enough_and_exactly_required_tracks_pass() {
    let (mut session, net, layer) = routed(true);
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("0.5", "10"));
    let need = required(&session, layer, "0.5");
    assert!(need < 200_000, "0.5 A needs less than the routed 0.2 mm, got {need} nm");
    assert!(pad_min(&session, layer) >= need);
    let report = necks(&mut session);
    assert_eq!(row(&report, net)["status"], "ok");
    assert_eq!(report["findings"], json!([]));

    let board = view(&session).target.board;
    let start = routed_pad(&session).center;
    let end = Point { x_nm: start.x_nm + 254_000, y_nm: start.y_nm - 3_000_000 };
    session
        .apply(ADD_TRACKS, &json!({"board":board,"layer":layer,"points":[start,end],"width_nm":need,"expected_revision":session.revision()}))
        .unwrap();
    let report = necks(&mut session);
    let row = row(&report, net);
    assert_eq!(row["segments_checked"], 2);
    assert_eq!(row["necks"], 0);
    assert_eq!(row["status"], "ok");
    assert_eq!(report["findings"], json!([]));
}

/// Class intent applies to a net without its own, and the net's own intent wins over it.
#[test]
fn class_intent_applies_and_net_intent_overrides() {
    let (mut session, net, _) = routed(true);
    let power = class(&mut session, "Power");
    bind(&mut session, net, &[power]);
    let target = class_target(&session, power);
    set_intent(&mut session, target, inputs("1", "10"));
    let report = necks(&mut session);
    let by_class = row(&report, net);
    assert_eq!(by_class["status"], "necks");
    assert_eq!(by_class["source"], json!({"net_classes": [power]}));

    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("0.5", "10"));
    let report = necks(&mut session);
    let by_net = row(&report, net);
    assert_eq!(by_net["status"], "ok");
    assert_eq!(by_net["source"], json!({"net": net}));
    assert_eq!(report["findings"], json!([]));
}

/// Conflicting class targets and incomplete intent are reported, never tie-broken, guessed or
/// passed; their copper is not compared.
#[test]
fn conflicting_and_incomplete_intent_are_statuses() {
    let (mut session, net, _) = routed(true);
    let first = class(&mut session, "First");
    let second = class(&mut session, "Second");
    bind(&mut session, net, &[first, second]);
    let target = class_target(&session, first);
    set_intent(&mut session, target, inputs("1", "10"));
    let target = class_target(&session, second);
    set_intent(&mut session, target, inputs("2", "10"));
    let report = necks(&mut session);
    let conflicting = row(&report, net);
    assert_eq!(conflicting["status"], "conflicting_classes");
    assert_eq!(conflicting["segments_checked"], 0);
    assert_eq!(conflicting["layers"], json!([]));
    assert_eq!(report["findings"], json!([]));
    assert_eq!(report["totals"]["nets_scanned"], 0);

    let target = net_target(&session, net);
    set_intent(&mut session, target, json!({"maximum_continuous_current":{"value":"1","unit":"A"}}));
    let report = necks(&mut session);
    let incomplete = row(&report, net);
    assert_eq!(incomplete["status"], "incomplete_intent");
    assert_eq!(incomplete["current"]["value"], "1");
    assert!(incomplete["temperature_rise"].is_null());
    assert_eq!(report["findings"], json!([]));
}

/// A layer without usable copper thickness has no requirement, so its segments are counted as
/// unknown and the net never passes.
#[test]
fn unknown_thickness_never_passes() {
    let (mut session, net, layer) = routed(false);
    assert_eq!(width_estimate(session.project().unwrap().board_setup(), layer, "1", "10").1["status"], "unknown_thickness");
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("1", "10"));
    let report = necks(&mut session);
    let row = row(&report, net);
    assert_eq!(row["status"], "unknown_thickness");
    assert_eq!(row["segments_checked"], 1);
    assert_eq!(row["segments_unknown"], 1);
    assert!(row["layers"].as_array().unwrap().iter().all(|layer| layer["required_width_nm"].is_null()));
    assert_eq!(report["findings"], json!([]));
}

/// Arc tracks are walked too, and their neck findings locate the arc by its center as well.
#[test]
fn arc_necks_report_their_center() {
    let (mut session, net, layer) = routed(true);
    let board = view(&session).target.board;
    let pad = routed_pad(&session).center;
    let id = Uuid::from_u128(0x6e65636b_0000_4000_8000_000000000001);
    let center = Point { x_nm: pad.x_nm + 1_000_000, y_nm: pad.y_nm };
    let arc = json!({
        "id": id, "layer": layer, "width_nm": 300_000, "center": center,
        "start": {"x_nm": pad.x_nm, "y_nm": pad.y_nm}, "end": {"x_nm": pad.x_nm + 2_000_000, "y_nm": pad.y_nm},
        "direction": "clockwise"
    });
    session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[arc],"expected_revision":session.revision()})).unwrap();
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("2", "10"));
    let need = required(&session, layer, "2");
    assert!(need > 300_000, "2 A needs more than the 0.3 mm arc, got {need} nm");
    let report = necks(&mut session);
    let row = row(&report, net);
    assert_eq!(row["segments_checked"], 2);
    assert_eq!(row["necks"], 2);
    let findings = report["findings"].as_array().unwrap();
    let neck = findings.iter().find(|finding| finding["items"] == json!([id.to_string()])).expect("the arc is a neck");
    assert_eq!(neck["detail"]["segment"], "arc");
    assert_eq!(neck["detail"]["actual_width_nm"], 300_000);
    assert_eq!(neck["detail"]["required_width_nm"], need);
    assert_eq!(neck["detail"]["location"]["center"], json!(center));
    assert_eq!(neck["detail"]["location"]["start"], json!(pad));
}

/// A pad entered by routed copper is a finding when its land is narrower than the requirement on
/// the routed layer.
#[test]
fn narrow_entered_pads_are_pad_entry_findings() {
    let (mut session, net, layer) = routed(true);
    let narrowest = pad_min(&session, layer);
    // A whole-ampere current whose requirement is wider than the pad, from the forward formula.
    let capacity = ipc2221_capacity_a(narrowest * 2, 35_000, 10., CopperClass::Outer);
    let current = format!("{}", capacity.ceil() as i64);
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs(&current, "10"));
    let need = required(&session, layer, &current);
    assert!(need > narrowest, "{current} A needs {need} nm, not more than the {narrowest} nm pad");
    let report = necks(&mut session);
    let row = row(&report, net);
    assert_eq!(row["pad_entries"], 1);
    assert_eq!(row["status"], "necks");
    let entry = report["findings"].as_array().unwrap().iter().find(|finding| finding["kind"] == "pad_entry").unwrap().clone();
    let footprint = view(&session).footprints().find(|footprint| footprint.pads.iter().any(|pad| pad.net_membership.is_some())).unwrap();
    let pad = routed_pad(&session);
    assert_eq!(entry["items"], json!([format!("{}:{}", footprint.id, pad.number)]));
    assert_eq!(entry["detail"]["actual_width_nm"], narrowest);
    assert_eq!(entry["detail"]["pad_min_dimension_nm"], narrowest);
    assert_eq!(entry["detail"]["required_width_nm"], need);
    assert_eq!(entry["detail"]["layer"], json!(layer));
    assert_eq!(report["totals"]["pads_unchecked"], 0);
}

/// A 1 mm diamond has only about 707 µm between opposite sides. Its envelope cannot
/// pass an intermediate requirement or provide an actual width for a larger one.
#[test]
fn diamond_land_is_unchecked_not_measured_by_its_envelope() {
    use crate::board::definition::{POLYGON_PAD_FORMAT, PadShape};
    let (mut session, net, layer) = routed(true);
    let target = net_target(&session, net);
    set_intent(&mut session, target.clone(), inputs("2", "10"));
    let need = required(&session, layer, "2");
    assert!((707_108..1_000_000).contains(&need));
    let number = routed_pad(&session).number;
    let mut project = (*session.snapshot().unwrap()).clone();
    let board = Arc::make_mut(&mut project.board);
    board.tracks[0].width_nm = need;
    for definition in board.definitions.values_mut() {
        let definition = Arc::make_mut(definition);
        definition.format = POLYGON_PAD_FORMAT.into();
        let pad = definition.pads.iter_mut().find(|pad| pad.number == number).unwrap();
        let points = [[500_000, 0], [0, 500_000], [-500_000, 0], [0, -500_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        pad.shape = PadShape::Polygon { points: points.into(), stroke_nm: 0 };
        pad.corner_radius_nm = 0;
        pad.update_polygon_envelope();
    }
    session.open_snapshot(Arc::new(project));
    assert_eq!(pad_min(&session, layer), 1_000_000);
    let report = necks(&mut session);
    let affected = row(&report, net);
    assert_eq!(affected["status"], "pads_unchecked");
    assert_eq!(affected["pads_checked"], 0);
    assert_eq!(affected["pads_unchecked"], 1);
    assert_eq!(affected["segments_checked"], 1);
    assert_eq!(report["findings"], json!([]));
    set_intent(&mut session, target, inputs("3", "10"));
    assert!(required(&session, layer, "3") > 1_000_000);
    let report = necks(&mut session);
    assert_eq!(row(&report, net)["pad_entries"], 0);
    assert_eq!(report["totals"]["pads_unchecked"], 1);
}

/// Failed pad-owned copper artwork projection leaves the bare land without an analytic overlay.
/// On a zero-zone board with an adequate route, the check must refuse with the projection error
/// rather than passing as `ok` or emitting a bare-land `pad_entry` finding.
#[test]
fn failed_pad_artwork_projection_refuses_instead_of_measuring_bare_land() {
    use crate::{
        CommandError,
        board::{
            definition::USER_ARTWORK_FORMAT,
            user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
        },
        library_graphics::{Fill, Geometry, Graphic},
    };
    let (mut session, net, layer) = routed(true);
    assert!(view(&session).zones().is_empty());
    let target = net_target(&session, net);
    set_intent(&mut session, target.clone(), inputs("0.5", "10"));
    let need = required(&session, layer, "0.5");
    assert!(need < 200_000);
    assert!(pad_min(&session, layer) >= need);
    assert_eq!(row(&necks(&mut session), net)["status"], "ok");

    let first = view(&session).footprints().next().unwrap();
    let footprint = first.id.clone();
    let pad_number = routed_pad(&session).number;
    assert!(first.pads.iter().any(|pad| pad.number == pad_number && pad.net_membership.is_some()));

    let mut snapshot = session.snapshot().unwrap();
    let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    let key = physical.footprints()[0].key().unwrap();
    let mut definition = physical.definitions[&key].as_ref().clone();
    definition.revision += 1;
    definition.format = USER_ARTWORK_FORMAT.into();
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number: pad_number.clone() } },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: Point { x_nm: 0, y_nm: 5_000_000 }, max: Point { x_nm: 500_000, y_nm: 5_500_000 } },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    physical.footprints[0].definition_revision = definition.revision;
    physical.definitions.insert((key.0, key.1, definition.revision), Arc::new(definition));
    session.open_snapshot(snapshot);

    let placed = view(&session).footprint(&footprint).unwrap();
    let expected = placed.pad_copper_error.unwrap();
    assert!(expected.contains(&format!("pad {pad_number}: the artwork and pad land must form one connected copper region")), "{expected}");
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let error = session.execute(CURRENT_NECKS, &json!({})).unwrap_err();
    assert!(matches!(error, CommandError::Unavailable(ref reason) if reason == &expected), "{error}");
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

    // Even when the net requires wider copper than the bare land, the failed projection
    // must still refuse rather than inventing a bare-land `pad_entry` finding.
    let narrowest = pad_min(&session, layer);
    let capacity = ipc2221_capacity_a(narrowest * 2, 35_000, 10., CopperClass::Outer);
    let high_current = format!("{}", capacity.ceil() as i64);
    assert!(required(&session, layer, &high_current) > narrowest);
    set_intent(&mut session, target, inputs(&high_current, "10"));
    let error = session.execute(CURRENT_NECKS, &json!({})).unwrap_err();
    assert!(matches!(error, CommandError::Unavailable(ref reason) if reason == &expected), "{error}");
}

/// Successfully projected pad-owned copper artwork attaches analytic material and counts as
/// `pads_unchecked`, never passing as `ok` or emitting a bare-land `pad_entry` finding.
#[test]
fn projected_pad_artwork_is_unchecked_not_measured_as_bare_land() {
    use crate::{
        board::{
            definition::USER_ARTWORK_FORMAT,
            user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
        },
        library_graphics::{Fill, Geometry, Graphic},
    };
    let (mut session, net, layer) = routed(true);
    let target = net_target(&session, net);
    set_intent(&mut session, target.clone(), inputs("0.5", "10"));
    let first = view(&session).footprints().next().unwrap();
    let footprint = first.id.clone();
    let pad_number = routed_pad(&session).number;

    let mut snapshot = session.snapshot().unwrap();
    let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    let key = physical.footprints()[0].key().unwrap();
    let mut definition = physical.definitions[&key].as_ref().clone();
    let pad_center = definition.pads.iter().find(|pad| pad.number == pad_number).unwrap().center;
    definition.revision += 1;
    definition.format = USER_ARTWORK_FORMAT.into();
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number: pad_number.clone() } },
        shape: Graphic {
            geometry: Geometry::Rectangle {
                min: Point { x_nm: pad_center.x_nm - 100_000, y_nm: pad_center.y_nm },
                max: Point { x_nm: pad_center.x_nm + 100_000, y_nm: pad_center.y_nm + 1_000_000 },
            },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    physical.footprints[0].definition_revision = definition.revision;
    physical.definitions.insert((key.0, key.1, definition.revision), Arc::new(definition));
    session.open_snapshot(snapshot);

    let placed = view(&session).footprint(&footprint).unwrap();
    assert_eq!(placed.pad_copper_error, None);
    let land = placed.pads.iter().find(|pad| pad.number == pad_number).unwrap().copper_land_on(layer).unwrap();
    assert!(land.analytic_material().is_some());

    let report = necks(&mut session);
    let affected = row(&report, net);
    assert_eq!(affected["status"], "pads_unchecked");
    assert_eq!(affected["pads_checked"], 0);
    assert_eq!(affected["pads_unchecked"], 1);
    assert_eq!(affected["segments_checked"], 1);
    assert_eq!(report["findings"], json!([]));

    let narrowest = pad_min(&session, layer);
    let capacity = ipc2221_capacity_a(narrowest * 2, 35_000, 10., CopperClass::Outer);
    let high_current = format!("{}", capacity.ceil() as i64);
    assert!(required(&session, layer, &high_current) > narrowest);
    set_intent(&mut session, target, inputs(&high_current, "10"));
    let report = necks(&mut session);
    assert_eq!(row(&report, net)["pad_entries"], 0);
    assert_eq!(report["totals"]["pads_unchecked"], 1);
}

#[test]
fn legacy_marker_on_an_adequate_route_is_unchecked_not_conductive() {
    let mut session = crate::board::ratsnest::tests::legacy_marker_fixture();
    set_thickness(&mut session);
    let layer = copper_layers(&session)[0];
    let net = net_of(&session, routed_pad(&session).net_membership.unwrap());
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("0.5", "10"));
    let points = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 0, y_nm: 10_000_000 }];
    crate::board::track::tests::route(&mut session, layer, &points).unwrap();
    let report = necks(&mut session);
    let row = row(&report, net);
    assert_eq!(row["status"], "pads_unchecked");
    assert_eq!(row["pads_checked"], 2);
    assert_eq!(row["pads_unchecked"], 1);
    assert_eq!(row["segments_checked"], 1);
    assert_eq!(report["totals"]["pads_unchecked"], 1);
    assert_eq!(report["findings"], json!([]));
    assert_eq!(view(&session).ratsnest().unwrap().lines.len(), 1);
}

/// Nets without any current intent are counted, not listed, and nothing is a finding.
#[test]
fn nets_without_intent_are_counted_not_listed() {
    let (mut session, _, _) = routed(true);
    let report = necks(&mut session);
    assert_eq!(report["nets"], json!([]));
    assert_eq!(report["net_total"], 0);
    assert_eq!(report["findings"], json!([]));
    assert_eq!(report["totals"]["nets_without_intent"], active_nets(&session));
    assert_eq!(report["totals"]["nets_scanned"], 0);
}

/// A board with active teardrops refuses, as the other copper analyses do: the copper
/// presentation cannot resolve them.
#[test]
fn teardrop_boards_are_refused() {
    use crate::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record};
    let (mut session, _, layer) = routed(true);
    let board = view(&session).target.board;
    let edge = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    session
        .apply(
            crate::ADD_DRAWING,
            &json!({"layer":edge,"points":[
                {"x_nm":-20_000_000,"y_nm":-20_000_000},{"x_nm":20_000_000,"y_nm":-20_000_000},
                {"x_nm":20_000_000,"y_nm":20_000_000},{"x_nm":-20_000_000,"y_nm":20_000_000}],
                "closed":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    let at = Point { x_nm: 0, y_nm: 10_000_000 };
    let end = Point { x_nm: 600_000, y_nm: 10_000_000 };
    session.apply(crate::ADD_VIA, &json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()})).unwrap();
    session.apply(ADD_TRACKS, &json!({"layer":layer,"points":[at,end],"width_nm":100_000,"expected_revision":session.revision()})).unwrap();
    let (via, track) = {
        let board_view = view(&session);
        let via = board_view.vias().iter().find(|via| via.at == at).unwrap().id;
        let track = board_view.tracks().iter().find(|track| track.start == at).unwrap().id;
        (via, track)
    };
    let record = Record {
        id: Uuid::from_u128(0x74656172_0000_4000_8000_000000000002),
        via,
        track,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    session
        .apply(
            EDIT_TEARDROPS,
            &json!({"board":board,"expected_revision":session.revision(),"edits":{"add":[serde_json::to_value(record).unwrap()],"remove":[]}}),
        )
        .unwrap();
    let error = session.execute(CURRENT_NECKS, &json!({})).unwrap_err();
    assert!(error.to_string().contains("teardrops are stored but unsupported"), "error was {error}");
}

/// More findings than the shared listing budget report totals and omitted counts instead of an
/// oversized reply.
#[test]
fn oversized_reports_totals_and_omissions() {
    let (mut session, net, layer) = routed(true);
    let board = view(&session).target.board;
    let pad = routed_pad(&session).center;
    for index in 0..501 {
        let end = Point { x_nm: pad.x_nm + (index % 3) as i64 * 254_000 - 254_000, y_nm: pad.y_nm - 3_000_000 - index as i64 * 300 };
        session
            .apply(ADD_TRACKS, &json!({"board":board,"layer":layer,"points":[pad,end],"width_nm":200_000,"expected_revision":session.revision()}))
            .unwrap();
    }
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("1", "10"));
    let report = necks(&mut session);
    assert_eq!(report["totals"]["necks"], 502);
    let total = report["finding_total"].as_u64().unwrap();
    assert!(total >= 502);
    assert_eq!(report["findings"].as_array().unwrap().len(), 500);
    assert_eq!(report["findings_omitted"], total - 500);
    assert_eq!(report["net_total"], 1);
    assert_eq!(report["nets_omitted"], 0);
    assert_eq!(row(&report, net)["segments_checked"], 502);
}

fn add_outline(session: &mut Session) {
    let edge = view(session).layers().into_iter().find(|item| item.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    session
        .apply(
            crate::ADD_DRAWING,
            &json!({"layer":edge,"points":[
                {"x_nm":-30_000_000,"y_nm":-30_000_000},{"x_nm":40_000_000,"y_nm":-30_000_000},
                {"x_nm":40_000_000,"y_nm":40_000_000},{"x_nm":-30_000_000,"y_nm":40_000_000}],
                "closed":true,"expected_revision":session.revision()}),
        )
        .unwrap();
}

/// Only the completed pour joins this wide, via-assigned route to the narrow land.
#[test]
fn fill_snapshot_controls_both_pad_entries_and_pour_checks() {
    let mut session = routed_fixture();
    set_thickness(&mut session);
    add_outline(&mut session);
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    let pad = routed_pad(&session);
    let net = net_of(&session, pad.net_membership.unwrap());
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("2", "10"));
    let width = required(&session, layer, "2");
    assert!(width > pad_min(&session, layer));
    let point = |x: i64, y: i64| Point { x_nm: pad.center.x_nm + x, y_nm: pad.center.y_nm + y };
    let at = point(2_000_000, 2_000_000);
    let end = point(2_000_000, 4_000_000);
    let address = net_target(&session, net)["address"].clone();
    let target = json!({"kind":"persistent","project":address["project"],"scope":address["scope"],"net":net});
    session.apply(crate::ADD_VIA, &json!({"at":at,"target":target,"expected_revision":session.revision()})).unwrap();
    session.apply(ADD_TRACKS, &json!({"layer":layer,"points":[at,end],"width_nm":width,"expected_revision":session.revision()})).unwrap();
    let points = [point(-1_000_000, -1_000_000), point(4_000_000, -1_000_000), point(4_000_000, 5_000_000), point(-1_000_000, 5_000_000)];
    let options = crate::board::zones::Options { connection: crate::board::zones::Connection::Solid, min_width_nm: 0, ..Default::default() };
    session
        .apply(
            crate::board::zones::ADD_ZONE,
            &json!({"layer":layer,"net":net,"points":points,"options":options,"expected_revision":session.revision()}),
        )
        .unwrap();
    let pending = row(&necks(&mut session), net);
    assert_eq!(pending["status"], "zones_unchecked");
    assert_eq!(pending["segments_checked"], 1);
    assert_eq!(pending["pads_checked"], 0);
    assert_eq!(pending["zones_unchecked"], 1);
    assert!(pending["vias_unchecked_reason"].as_str().unwrap().contains("refill"));
    session.execute(crate::board::fill::REFILL_ZONES, &json!({"board":board})).unwrap();
    let ready = row(&necks(&mut session), net);
    assert_eq!(ready["status"], "necks");
    assert_eq!(ready["zones_checked"], 1);
    assert_eq!(ready["segments_checked"], 1);
    assert_eq!(ready["pad_entries"], 1);
    assert!(ready["vias_unchecked_reason"].is_null());
    assert_eq!(ready["via_transitions_checked"], 0, "only one contacted layer");

    // With only the back route, the front contact must come from this same fill.
    let track = view(&session).tracks()[0].id;
    session.apply(crate::board::track::DELETE_TRACKS, &json!({"board":board,"tracks":[track],"expected_revision":session.revision()})).unwrap();
    let back = copper_layers(&session)[1];
    session.apply(ADD_TRACKS, &json!({"layer":back,"points":[at,end],"width_nm":width,"expected_revision":session.revision()})).unwrap();
    session.execute(crate::board::fill::REFILL_ZONES, &json!({"board":board})).unwrap();
    let changed = necks(&mut session);
    assert_eq!(row(&changed, net)["via_transitions_checked"], 1);
    assert_eq!(changed["via_transitions"][0]["detail"]["from_layer"], json!(layer));
    assert_eq!(changed["via_transitions"][0]["detail"]["to_layer"], json!(back));
}

mod via_tests;

/// Add a solid dumbbell with a 3 mm left lobe and a separately sized right lobe.
fn add_dumbbell_zone(session: &mut Session, net: Uuid, layer: Uuid, bridge_width_nm: i64, right: i64) -> Uuid {
    add_outline(session);
    let half = bridge_width_nm / 2;
    let cy = -18_500_000i64;
    let points = [
        [-20_000_000, -20_000_000],
        [-17_000_000, -20_000_000],
        [-17_000_000, cy - half],
        [-16_000_000, cy - half],
        [-16_000_000, cy - right / 2],
        [-16_000_000 + right, cy - right / 2],
        [-16_000_000 + right, cy + right / 2],
        [-16_000_000, cy + right / 2],
        [-16_000_000, cy + half],
        [-17_000_000, cy + half],
        [-17_000_000, -17_000_000],
        [-20_000_000, -17_000_000],
    ]
    .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let options = crate::board::zones::Options {
        connection: crate::board::zones::Connection::Solid,
        min_width_nm: 0,
        remove_unconnected_islands: false,
        ..crate::board::zones::Options::default()
    };
    session
        .apply(
            crate::board::zones::ADD_ZONE,
            &json!({"layer":layer,"net":net,"points":points,"options":options,"expected_revision":session.revision()}),
        )
        .unwrap();
    view(session).zones().last().unwrap().id
}

/// A persistent label can own retained fill without any projected terminals or assigned vias.
#[test]
fn zone_only_net_is_checked_by_its_persistent_id() {
    let mut session = routed_fixture();
    set_thickness(&mut session);
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    session
        .apply(
            crate::net_labels::ADD,
            &json!({"name":"POUR_ONLY","style":"global","x_nm":-50_000_000,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let registry = session.project().unwrap().inspect_net_registry().unwrap();
    let label = registry["nets"].as_array().unwrap().iter().find(|net| net["name"] == "POUR_ONLY").unwrap();
    let net = serde_json::from_value(label["id"].clone()).unwrap();
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("1", "10"));
    assert_eq!(row(&necks(&mut session), net)["status"], "no_board_counterpart");
    let zone = add_dumbbell_zone(&mut session, net, layer, 200_000, 3_000_000);
    assert!(!session.project().unwrap().board_intent_is_accepted());
    let pending = necks(&mut session);
    assert_eq!(pending["totals"]["nets_scanned"], 1);
    assert_eq!(row(&pending, net)["status"], "zones_unchecked");
    assert_eq!(row(&pending, net)["zones_unchecked"], 1);
    session.execute(crate::board::fill::REFILL_ZONES, &json!({"board":board})).unwrap();
    let ready = necks(&mut session);
    assert_eq!(row(&ready, net)["status"], "necks");
    assert_eq!(row(&ready, net)["zones_checked"], 1);
    assert_eq!(ready["totals"]["segments_checked"], 0);
    let finding = &ready["findings"][0];
    assert_eq!(finding["kind"], "pour_neck");
    assert_eq!(finding["detail"]["zone"], json!(zone));
    assert_eq!(finding["detail"]["required_width_nm"], required(&session, layer, "1"));
}

/// An authored zone whose fill is unavailable never passes cleanly; once filled, a narrow
/// connecting bridge in the pour is reported as a `pour_neck` with zone ID, location and both
/// widths even when routed tracks are wide enough.
#[test]
fn filled_pour_narrow_bridge_is_a_pour_neck_and_unfilled_is_unchecked() {
    let (mut session, net, layer) = routed(true);
    let board = view(&session).target.board;
    // Widen the initial track so only the pour bridge is narrow.
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("1", "10"));
    let need = required(&session, layer, "1");
    assert!(need > 200_000, "1 A needs more than a 0.2 mm bridge, got {need} nm");
    assert!(pad_min(&session, layer) >= need, "pad should not be a finding in this fixture");
    let first_track = view(&session).tracks()[0].id;
    session.apply(crate::board::track::DELETE_TRACKS, &json!({"board":board,"tracks":[first_track],"expected_revision":session.revision()})).unwrap();
    let start = routed_pad(&session).center;
    let end = Point { x_nm: start.x_nm, y_nm: start.y_nm - 3_000_000 };
    session
        .apply(
            ADD_TRACKS,
            &json!({"board":board,"layer":layer,"points":[start,end],"width_nm":need + 200_000,"expected_revision":session.revision()}),
        )
        .unwrap();

    let zone_id = add_dumbbell_zone(&mut session, net, layer, 200_000, 3_000_000);

    // Before refilling zones, unavailable fill must not pass as ok.
    let before = necks(&mut session);
    let before_row = row(&before, net);
    assert_eq!(before_row["status"], "zones_unchecked");
    assert_eq!(before_row["zones_unchecked"], 1);
    assert_eq!(before_row["zones_checked"], 0);
    assert_eq!(before_row["pour_necks"], 0);
    assert_eq!(before["totals"]["zones_unchecked"], 1);
    assert_eq!(before["findings"], json!([]));

    // Refill zones and re-check: the 0.2 mm bridge must be flagged as a pour_neck.
    let refilled = session.execute(crate::board::fill::REFILL_ZONES, &json!({"board":board})).unwrap();
    assert_eq!(refilled["zone_fill"]["result"]["state"], "ready");

    let after = necks(&mut session);
    let after_row = row(&after, net);
    assert_eq!(after_row["status"], "necks");
    assert_eq!(after_row["zones_checked"], 1);
    assert_eq!(after_row["zones_unchecked"], 0);
    assert_eq!(after_row["pour_necks"], 1);
    assert_eq!(after["totals"]["zones_checked"], 1);
    assert_eq!(after["totals"]["zones_unchecked"], 0);
    assert_eq!(after["totals"]["pour_necks"], 1);
    let findings = after["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    let pour = &findings[0];
    assert_eq!(pour["kind"], "pour_neck");
    assert_eq!(pour["items"], json!([zone_id.to_string()]));
    let detail = &pour["detail"];
    assert_eq!(detail["net"], json!(net));
    assert_eq!(detail["zone"], json!(zone_id));
    assert_eq!(detail["layer"], json!(layer));
    assert_eq!(detail["layer_class"], "outer");
    assert_eq!(detail["required_width_nm"], need);
    let actual = detail["actual_width_nm"].as_i64().unwrap();
    assert!((199_998..=200_002).contains(&actual), "expected ~200_000 nm bridge width, got {actual}");
    let x = detail["location"]["x_nm"].as_i64().unwrap();
    let y = detail["location"]["y_nm"].as_i64().unwrap();
    assert!((-17_000_000..=-16_000_000).contains(&x), "bridge x={x} should lie in [-17mm, -16mm]");
    assert!((-18_600_000..=-18_400_000).contains(&y), "bridge y={y} should lie near -18.5mm");
}

#[test]
fn narrow_bridge_is_found_before_the_smaller_lobe_disappears() {
    let (mut session, net, layer) = routed(true);
    let board = view(&session).target.board;
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("2", "10"));
    assert!(required(&session, layer, "2") > 300_000);
    add_dumbbell_zone(&mut session, net, layer, 100_000, 300_000);
    session.execute(crate::board::fill::REFILL_ZONES, &json!({"board":board})).unwrap();
    let fill = view(&session).completed_zone_fill().unwrap().1;
    let region = &fill.zones[0].islands[0].region;
    assert_eq!(super::erode(region, 249_999).unwrap().region_count(), 1);
    let (width, point) = super::pour_neck(region, 500_000, &[]).unwrap().unwrap();
    assert!((99_998..=100_002).contains(&width));
    assert!((-17_000_000..=-16_000_000).contains(&point.x_nm));
    assert!((-18_550_000..=-18_450_000).contains(&point.y_nm));
    let report = necks(&mut session);
    let pour = report["findings"].as_array().unwrap().iter().find(|item| item["kind"] == "pour_neck").unwrap();
    assert_eq!(pour["detail"]["actual_width_nm"], width);
    assert_eq!(pour["detail"]["location"], json!(point));
}

/// A collapsing concentric ring reports a location on its copper rather than in the hole,
/// for both origin-centered and translated rings, and passes when its width equals the requirement.
#[test]
fn collapsed_ring_location_is_on_copper_not_in_the_hole() {
    for center in [[0, 0], [-7_000_000, 3_000_000]] {
        let ring = pcbcraft_geometry::planar::Regions::circular_ring(center, 1_000_000.0, 50_000.0).unwrap();
        let (width, point) = super::pour_neck(&ring, 500_000, &[]).unwrap().unwrap();
        assert_eq!(width, 100_000);
        assert_eq!(ring.contains([point.x_nm, point.y_nm]).unwrap(), Some(true));
        assert!(super::pour_neck(&ring, width, &[]).unwrap().is_none());
    }
}

/// A thermal-relief pour whose spokes are narrower than the required width must report a
/// `pour_neck` finding instead of passing as `ok` when erosion removes the spokes without
/// splitting the surrounding pour. When the spokes are at least as wide as required, it passes.
#[test]
fn narrow_thermal_spoke_to_same_net_pad_is_a_pour_neck_not_ok() {
    let mut session = routed_fixture();
    set_thickness(&mut session);
    add_outline(&mut session);
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    let pad = routed_pad(&session);
    let net = net_of(&session, pad.net_membership.unwrap());
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("1", "10"));
    let need = required(&session, layer, "1");
    assert!(need > 200_000, "1 A needs more than a 0.2 mm thermal spoke, got {need} nm");
    assert!(pad_min(&session, layer) >= need, "pad land itself should be wide enough");

    // Add a thermal-relief pour surrounding the pad with 0.2 mm spokes (narrower than `need`).
    let points = [[-10_000_000, -10_000_000], [10_000_000, -10_000_000], [10_000_000, 10_000_000], [-10_000_000, 10_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let narrow_options = crate::board::zones::Options {
        connection: crate::board::zones::Connection::Thermal,
        spoke_width_nm: 200_000,
        thermal_gap_nm: 300_000,
        min_width_nm: 0,
        remove_unconnected_islands: false,
        ..Default::default()
    };
    session
        .apply(
            crate::board::zones::ADD_ZONE,
            &json!({"layer":layer,"net":net,"points":points,"options":narrow_options,"expected_revision":session.revision()}),
        )
        .unwrap();
    let zone_id = view(&session).zones().last().unwrap().id;
    let refilled = session.execute(crate::board::fill::REFILL_ZONES, &json!({"board":board})).unwrap();
    assert_eq!(refilled["zone_fill"]["result"]["state"], "ready");

    let narrow_report = necks(&mut session);
    let narrow_row = row(&narrow_report, net);
    assert_eq!(narrow_row["status"], "necks");
    assert_eq!(narrow_row["zones_checked"], 1);
    assert_eq!(narrow_row["zones_unchecked"], 0);
    assert_eq!(narrow_row["pour_necks"], 1);
    let findings = narrow_report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["kind"], "pour_neck");
    assert_eq!(findings[0]["detail"]["zone"], json!(zone_id));
    assert_eq!(findings[0]["detail"]["required_width_nm"], need);
    let actual = findings[0]["detail"]["actual_width_nm"].as_i64().unwrap();
    assert!((199_998..=200_002).contains(&actual), "expected ~200_000 nm spoke width, got {actual}");

    // Widening the thermal spokes above `need` lets the same pour pass cleanly.
    let wide_options = crate::board::zones::Options { spoke_width_nm: need + 200_000, ..narrow_options };
    session
        .apply(
            crate::board::zones::SET_ZONE,
            &json!({"zone":zone_id,"layer":layer,"net":net,"points":points,"options":wide_options,"expected_revision":session.revision()}),
        )
        .unwrap();
    let refilled = session.execute(crate::board::fill::REFILL_ZONES, &json!({"board":board})).unwrap();
    assert_eq!(refilled["zone_fill"]["result"]["state"], "ready");

    let wide_report = necks(&mut session);
    let wide_row = row(&wide_report, net);
    assert_eq!(wide_row["status"], "ok");
    assert_eq!(wide_row["zones_checked"], 1);
    assert_eq!(wide_row["zones_unchecked"], 0);
    assert_eq!(wide_row["pour_necks"], 0);
    assert_eq!(wide_report["findings"], json!([]));
}

/// A filled pour whose connecting bridge is wider than the required width passes cleanly.
#[test]
fn adequate_filled_pour_bridge_passes() {
    let (mut session, net, layer) = routed(true);
    let board = view(&session).target.board;
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("1", "10"));
    let need = required(&session, layer, "1");
    assert!(pad_min(&session, layer) >= need);
    let first_track = view(&session).tracks()[0].id;
    session.apply(crate::board::track::DELETE_TRACKS, &json!({"board":board,"tracks":[first_track],"expected_revision":session.revision()})).unwrap();
    let start = routed_pad(&session).center;
    let end = Point { x_nm: start.x_nm, y_nm: start.y_nm - 3_000_000 };
    session
        .apply(
            ADD_TRACKS,
            &json!({"board":board,"layer":layer,"points":[start,end],"width_nm":need + 200_000,"expected_revision":session.revision()}),
        )
        .unwrap();

    add_dumbbell_zone(&mut session, net, layer, need + 200_000, 3_000_000);
    let refilled = session.execute(crate::board::fill::REFILL_ZONES, &json!({"board":board})).unwrap();
    assert_eq!(refilled["zone_fill"]["result"]["state"], "ready");

    let report = necks(&mut session);
    let row = row(&report, net);
    assert_eq!(row["status"], "ok");
    assert_eq!(row["zones_checked"], 1);
    assert_eq!(row["zones_unchecked"], 0);
    assert_eq!(row["pour_necks"], 0);
    assert_eq!(report["findings"], json!([]));
}

/// A solid pour that only overlaps a same-net pad at a narrow corner forms a diagonal throat
/// narrower than the requirement and must report a `pour_neck` (never `ok`), whereas a broad
/// shallow edge overlap whose join width exceeds the requirement must pass with no finding,
/// and an external narrow pad that vanishes without splitting the pour must fail as unchecked
/// instead of returning `ok` or fabricating a width.
#[test]
fn partial_pad_to_pour_overlap_checks_actual_join_width() {
    use pcbcraft_geometry::planar::Regions;
    let rect = |x0, y0, x1, y1| Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap();
    let pour = rect(0, 0, 4_000_000, 4_000_000);
    let required_nm = 300_387;

    // Corner overlap: [0, 180_000]^2 has a diagonal throat of sqrt(2) * 180_000 ≈ 254_558 nm.
    let corner_pad = rect(-820_000, -820_000, 180_000, 180_000);
    let corner_bounds = corner_pad.bounds_nm().unwrap();
    let (actual, location) =
        super::pour_neck(&pour, required_nm, &[(corner_pad, corner_bounds)]).unwrap().expect("narrow corner overlap must be flagged");
    assert!((254_556..=254_562).contains(&actual), "expected ~254_558 nm diagonal throat, got {actual}");
    assert_eq!(pour.contains([location.x_nm, location.y_nm]).unwrap(), Some(true));

    // Exact-integer 3-4-5 diagonal overlap: [0, 120_000] x [0, 160_000] has a 200_000 nm throat.
    let exact_pad = rect(-880_000, -840_000, 120_000, 160_000);
    let exact_bounds = exact_pad.bounds_nm().unwrap();
    let (exact_actual, exact_location) =
        super::pour_neck(&pour, required_nm, &[(exact_pad, exact_bounds)]).unwrap().expect("exact diagonal corner overlap must be flagged");
    assert!((199_998..=200_002).contains(&exact_actual), "expected ~200_000 nm diagonal throat, got {exact_actual}");
    assert_eq!(pour.contains([exact_location.x_nm, exact_location.y_nm]).unwrap(), Some(true));

    // Wide flat join: 50_000 nm overlap along a 1_000_000 nm edge exceeds required_nm.
    let flat_pad = rect(-950_000, 1_500_000, 50_000, 2_500_000);
    let flat_bounds = flat_pad.bounds_nm().unwrap();
    assert!(
        super::pour_neck(&pour, required_nm, &[(flat_pad, flat_bounds)]).unwrap().is_none(),
        "broad 1 mm flat join must not produce a spurious pour_neck"
    );

    // Narrow external overhang pad vanishes under erosion without splitting: counts as unchecked.
    let narrow_pad = rect(-100_000, 1_500_000, 50_000, 2_500_000);
    let narrow_bounds = narrow_pad.bounds_nm().unwrap();
    assert!(
        super::pour_neck(&pour, required_nm, &[(narrow_pad, narrow_bounds)]).is_err(),
        "external pad vanishing without a split must be unchecked, not ok or a fabricated width"
    );

    // Wide pad with a tiny overhang mostly inside the pour must still pass cleanly.
    let tiny_overhang_pad = rect(-50_000, 1_500_000, 950_000, 2_500_000);
    let tiny_overhang_bounds = tiny_overhang_pad.bounds_nm().unwrap();
    assert!(
        super::pour_neck(&pour, required_nm, &[(tiny_overhang_pad, tiny_overhang_bounds)]).unwrap().is_none(),
        "wide pad mostly inside a wide pour must not be flagged or marked unchecked"
    );

    // Narrow pad reaching deeply into a wide pour (1 mm outside, 1 mm inside, 200_000 nm wide)
    // must not report ok even though its buried portion overlaps the pour's surviving core.
    let deep_narrow_pad = rect(-1_000_000, 1_500_000, 1_000_000, 1_700_000);
    let deep_narrow_bounds = deep_narrow_pad.bounds_nm().unwrap();
    assert!(
        super::pour_neck(&pour, required_nm, &[(deep_narrow_pad, deep_narrow_bounds)]).is_err(),
        "narrow pad reaching deeply into a wide pour must count as unchecked, not ok"
    );
}

/// A narrow pour strip or narrow annular ring touched by a wide same-net pad must never
/// report `ok` when the pour itself vanishes under erosion while the pad's core survives.
#[test]
fn narrow_pour_beside_wide_pad_never_reports_ok() {
    use pcbcraft_geometry::planar::{Operation, Regions};
    let rect = |x0, y0, x1, y1| Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap();

    // Narrow strip (200_000 nm wide) overlapped by a 1 mm wide pad; required 300_387 nm.
    let strip = rect(0, 0, 3_000_000, 200_000);
    let wide_pad = rect(-900_000, -400_000, 100_000, 600_000);
    let wide_pad_bounds = wide_pad.bounds_nm().unwrap();
    let strip_res = super::pour_neck(&strip, 300_387, &[(wide_pad, wide_pad_bounds)]);
    assert!(!matches!(strip_res, Ok(None)), "narrow strip beside wide pad must not report ok, got {strip_res:?}");

    // Narrow 100_000 nm ring touched by a 1.2 mm pad; required 200_000 nm.
    let outer = Regions::circle([0, 0], 600_000).unwrap();
    let inner = Regions::circle([0, 0], 500_000).unwrap();
    let ring = outer.boolean(&inner, Operation::Difference).unwrap();
    let ring_pad = rect(450_000, -600_000, 1_650_000, 600_000);
    let ring_pad_bounds = ring_pad.bounds_nm().unwrap();
    let ring_res = super::pour_neck(&ring, 200_000, &[(ring_pad, ring_pad_bounds)]);
    assert!(!matches!(ring_res, Ok(None)), "narrow ring touched by wide pad must not report ok, got {ring_res:?}");
}

/// A pour whose exact width equals an odd `required_nm` must never be falsely reported as a
/// neck at any tested position.
#[test]
fn odd_exact_width_pour_passes_across_positions() {
    use pcbcraft_geometry::planar::Regions;
    let rect = |x0, y0, x1, y1| Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap();
    let required_nm = 300_387;
    for offset in [0_i64, 1, 7, 13, 100, 123_457, -50_003, 999_999] {
        let pour = rect(offset, offset, offset + 2_000_000, offset + required_nm);
        let res = super::pour_neck(&pour, required_nm, &[]).unwrap();
        assert!(res.is_none(), "exact odd width {required_nm} at offset {offset} must pass, got {res:?}");
    }
}

/// A pour finger narrower than the requirement that ends on a same-net pad it fully covers
/// erodes away without a split, so it must count as unchecked. This holds for a pad at the
/// finger's tip and for one just past its mouth. The same small pad near the edge of the wide
/// pour, or in a finger that is wide enough, passes.
#[test]
fn narrow_finger_to_covered_pad_never_reports_ok() {
    use pcbcraft_geometry::planar::Regions;
    let rect = |x0, y0, x1, y1| Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap();
    // A 4 x 4 mm body with a 2 mm long finger centered on x = 2 mm.
    let fingered = |half: i64| {
        Regions::polygon(&[
            [0, 0],
            [4_000_000, 0],
            [4_000_000, 4_000_000],
            [2_000_000 + half, 4_000_000],
            [2_000_000 + half, 6_000_000],
            [2_000_000 - half, 6_000_000],
            [2_000_000 - half, 4_000_000],
            [0, 4_000_000],
        ])
        .unwrap()
    };
    let check = |pour: &Regions, pad: Regions| {
        let bounds = pad.bounds_nm().unwrap();
        super::pour_neck(pour, 781_437, &[(pad, bounds)])
    };
    let narrow = fingered(200_000);
    let tip = || rect(1_850_000, 5_100_000, 2_150_000, 5_900_000);
    assert!(super::pour_neck(&narrow, 781_437, &[]).unwrap().is_none(), "without a pad the finger is a dead end, not a connection");
    assert!(check(&narrow, tip()).is_err(), "a narrow finger to a covered pad must count as unchecked");
    assert!(check(&narrow, rect(1_850_000, 4_040_000, 2_150_000, 4_840_000)).is_err(), "touching wide copper at the finger's mouth is not enough");
    assert!(check(&narrow, rect(10_000, 1_000_000, 310_000, 1_800_000)).unwrap().is_none(), "a small pad near the edge of a wide pour passes");
    assert!(check(&fingered(400_000), tip()).unwrap().is_none(), "a finger wider than required passes");
}

/// A pad that is not convex must itself lie near wide copper: a ring around a wide core whose
/// center is inside that core is reached only when its own copper is within the radius.
#[test]
fn ring_pad_is_not_reached_through_its_empty_center() {
    use pcbcraft_geometry::planar::Regions;
    let core = Regions::polygon(&[[-500_000, -500_000], [500_000, -500_000], [500_000, 500_000], [-500_000, 500_000]]).unwrap();
    let reached = |radius_nm: f64| {
        let ring = Regions::circular_ring([0, 0], radius_nm, 50_000.0).unwrap();
        let bounds = ring.bounds_nm().unwrap();
        super::wide_copper_reaches(&core, &ring, bounds, 100_000).unwrap()
    };
    assert!(!reached(2_000_000.0));
    assert!(reached(600_000.0));
}

/// Through the command, a filled zone whose narrow finger covers the only pad it serves leaves
/// the net `zones_unchecked` with no finding, never `ok`.
#[test]
fn filled_narrow_finger_over_a_pad_leaves_the_net_unchecked() {
    let mut session = routed_fixture();
    set_thickness(&mut session);
    add_outline(&mut session);
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    let pad = routed_pad(&session);
    let net = net_of(&session, pad.net_membership.unwrap());
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("2", "10"));
    let land = super::pad_region(&pad.copper_land_on(layer).unwrap()).unwrap();
    let [x0, y0, x1, y1] = land.bounds_nm().unwrap().map(|v| v.round() as i64);
    let (left, right, top) = (x0 - 10_000, x1 + 10_000, y1 + 10_000);
    assert!(right - left < required(&session, layer, "2"), "the finger must be narrower than required");
    let (cx, mouth, bottom) = (x0.midpoint(x1), y0 - 2_000_000, y0 - 6_000_000);
    let points = [
        [cx - 2_000_000, bottom],
        [cx + 2_000_000, bottom],
        [cx + 2_000_000, mouth],
        [right, mouth],
        [right, top],
        [left, top],
        [left, mouth],
        [cx - 2_000_000, mouth],
    ]
    .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let options = crate::board::zones::Options { connection: crate::board::zones::Connection::Solid, min_width_nm: 0, ..Default::default() };
    session
        .apply(
            crate::board::zones::ADD_ZONE,
            &json!({"layer":layer,"net":net,"points":points,"options":options,"expected_revision":session.revision()}),
        )
        .unwrap();
    let refilled = session.execute(crate::board::fill::REFILL_ZONES, &json!({"board":board})).unwrap();
    assert_eq!(refilled["zone_fill"]["result"]["state"], "ready");
    let report = necks(&mut session);
    let row = row(&report, net);
    assert_eq!(row["status"], "zones_unchecked");
    assert_eq!(row["zones_unchecked"], 1);
    assert_eq!(row["zones_checked"], 0);
    assert_eq!(report["findings"], json!([]));
}
