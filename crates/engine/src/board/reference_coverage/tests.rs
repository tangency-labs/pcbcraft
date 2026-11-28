use super::*;
use crate::{
    INITIALIZE_BOARD_SETUP, REFILL_ZONES, UNFILL_ZONES,
    board::{
        drc::tests::outline,
        impedance,
        track::tests::{copper_layers, route, view},
        zones::{ADD_ZONE, DELETE_ZONES},
    },
    persistence::encode_documents,
};

const PROFILE: Uuid = Uuid::from_u128(5);

/// Create a standalone named schematic net and return its newly allocated persistent ID.
fn named_net(s: &mut Session, name: &str, x_nm: i64) -> Uuid {
    let old: std::collections::BTreeSet<_> = s.project().unwrap().net_registry.records.iter().map(|record| record.id).collect();
    s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    s.project().unwrap().net_registry.records.iter().map(|record| record.id).find(|id| !old.contains(id)).unwrap()
}

/// Draw a layer/net rectangle through the normal zone command, not a fabricated fill cache.
fn zone(s: &mut Session, net: Uuid, layer: Uuid, from_mm: i64, to_mm: i64) {
    zone_rect(s, net, layer, [from_mm * 1_000_000, 8_000_000, to_mm * 1_000_000, 12_000_000]);
}

/// Author a rectangle in exact nanometres for margins that are fractions of a millimetre.
fn zone_rect(s: &mut Session, net: Uuid, layer: Uuid, [x0, y0, x1, y1]: [i64; 4]) {
    let points = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    s.apply(ADD_ZONE, &json!({"net":net,"layer":layer,"points":points,"expected_revision":s.revision()})).unwrap();
}

/// Build a straight 10 mm conductor and explicit two-layer profile entirely through commands.
fn fixture() -> (Session, Value, Uuid, Uuid, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    outline(&mut s);
    let copper = copper_layers(&s);
    let gnd = named_net(&mut s, "GND", 0);
    let other = named_net(&mut s, "VCC", 25_400_000);
    route(&mut s, copper[0], &[Point { x_nm: 5_000_000, y_nm: 10_000_000 }, Point { x_nm: 15_000_000, y_nm: 10_000_000 }]).unwrap();
    let profile = json!({"id":PROFILE,"name":"Reference test","target":{"mode":"single_ended","nominal_milliohm":50000,"tolerance_milliohm":2500},
                         "layers":[{"signal":copper[0],"reference_below":copper[1],"reference_below_net":gnd}]});
    s.apply(impedance::SET, &json!({"profiles":[profile],"expected_revision":s.revision()})).unwrap();
    let v = view(&s);
    let params = json!({"board":v.target.board,"profile":PROFILE,"track":v.tracks()[0].id});
    (s, params, copper[1], gnd, other)
}

/// Read just the geometric outcome through the public command API.
fn inspect(s: &mut Session, params: &Value) -> Value {
    s.execute(INSPECT, params).unwrap()["reference_coverage"]["result"].clone()
}

/// A split fill gives one two-millimetre gap and the corresponding board coordinates.
#[test]
fn filled_plane_slot_reports_its_location_and_length_without_an_edit() {
    let (mut s, params, layer, gnd, _) = fixture();
    zone(&mut s, gnd, layer, 0, 9);
    zone(&mut s, gnd, layer, 11, 22);
    s.execute(REFILL_ZONES, &json!({"board":params["board"]})).unwrap();
    let state = s.inspect();
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let result = inspect(&mut s, &params);
    assert_eq!(result["state"], "evaluated");
    assert_eq!(result["track_length_nm"], 10_000_000);
    let reference = &result["references"][0];
    assert_eq!(reference["expected_net"], json!(gnd));
    assert_eq!(
        reference["result"],
        json!({"state":"measured","gaps":[{
            "start_offset_nm":4_000_000,"length_nm":2_000_000,
            "start":{"x_nm":9_000_000,"y_nm":10_000_000},"end":{"x_nm":11_000_000,"y_nm":10_000_000},
        }]})
    );
    assert_eq!(s.inspect(), state);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), docs);
}

/// A same-layer pour on the wrong net counts as no coverage. Authoring, removing, or editing
/// a pour isn't a substitute for a ready current fill, and inspection starts no fill itself.
#[test]
fn coverage_refuses_pending_and_removed_fill_and_excludes_a_wrong_net() {
    let (mut s, params, layer, gnd, other) = fixture();
    zone(&mut s, other, layer, 0, 22);
    assert_eq!(inspect(&mut s, &params)["state"], "unavailable");
    assert!(view(&s).filled_zones().is_none());
    s.execute(REFILL_ZONES, &json!({"board":params["board"]})).unwrap();
    let result = inspect(&mut s, &params);
    assert_eq!(result["references"][0]["result"]["gaps"][0]["length_nm"], 10_000_000);
    s.execute(UNFILL_ZONES, &json!({"board":params["board"]})).unwrap();
    assert_eq!(inspect(&mut s, &params)["state"], "unavailable");
    let foreign = view(&s).zones()[0].id;
    s.apply(DELETE_ZONES, &json!({"zones":[foreign],"expected_revision":s.revision()})).unwrap();
    zone(&mut s, gnd, layer, 0, 22);
    s.execute(REFILL_ZONES, &json!({"board":params["board"]})).unwrap();
    assert_eq!(inspect(&mut s, &params)["references"][0]["result"]["gaps"], json!([]));
    zone(&mut s, gnd, layer, 22, 23);
    assert_eq!(inspect(&mut s, &params)["state"], "unavailable");
    assert!(view(&s).filled_zones().is_none());
}

/// A 0.1 mm measured conductor-to-plane edge fails a 0.2 mm rule but passes
/// exactly 0.1 mm. The threshold is request-local and leaves authored bytes intact.
#[test]
fn edge_margin_reports_100_um_below_200_um_without_an_edit() {
    let (mut s, mut params, layer, gnd, _) = fixture();
    let track = &view(&s).tracks()[0];
    let edge_y = track.start.y_nm + track.width_nm / 2 + 100_000;
    zone_rect(&mut s, gnd, layer, [2_000_000, 8_000_000, 22_000_000, edge_y]);
    params["minimum_edge_margin_nm"] = json!(200_000);
    assert_eq!(inspect(&mut s, &params)["state"], "unavailable");
    s.execute(REFILL_ZONES, &json!({"board":params["board"]})).unwrap();
    let state = s.inspect();
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let report = inspect(&mut s, &params);
    let result = &report["references"][0]["result"];
    assert_eq!(result["gaps"], json!([]));
    assert_eq!(result["edge_margin"]["minimum_nm"], 200_000);
    assert_eq!(result["edge_margin"]["finding"]["measured_nm"], 100_000);
    assert_eq!(result["edge_margin"]["finding"]["centerline_point"]["y_nm"], 10_000_000);
    params["minimum_edge_margin_nm"] = json!(100_000);
    assert_eq!(inspect(&mut s, &params)["references"][0]["result"]["edge_margin"], json!({"state":"measured","minimum_nm":100_000,"finding":null}));
    params["minimum_edge_margin_nm"] = json!(-1);
    assert!(matches!(s.execute(INSPECT, &params), Err(CommandError::InvalidParams(_))));
    assert_eq!(s.inspect(), state);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), docs);
}

/// Joining same-net material removes its internal seam. A true coverage gap is
/// still returned and explicitly prevents a misleading clean margin verdict.
#[test]
fn edge_margin_ignores_same_net_seams_and_does_not_mask_gaps() {
    let (mut s, mut params, layer, gnd, _) = fixture();
    zone(&mut s, gnd, layer, 2, 10);
    zone(&mut s, gnd, layer, 10, 22);
    s.execute(REFILL_ZONES, &json!({"board":params["board"]})).unwrap();
    params["minimum_edge_margin_nm"] = json!(200_000);
    assert_eq!(inspect(&mut s, &params)["references"][0]["result"]["edge_margin"], json!({"state":"measured","minimum_nm":200_000,"finding":null}));
    let zones: Vec<_> = view(&s).zones().iter().map(|zone| zone.id).collect();
    s.apply(DELETE_ZONES, &json!({"zones":zones,"expected_revision":s.revision()})).unwrap();
    zone(&mut s, gnd, layer, 2, 9);
    zone(&mut s, gnd, layer, 11, 22);
    s.execute(REFILL_ZONES, &json!({"board":params["board"]})).unwrap();
    let result = inspect(&mut s, &params);
    let reference = &result["references"][0]["result"];
    assert_eq!(reference["gaps"][0]["length_nm"], 2_000_000);
    assert_eq!(reference["edge_margin"], json!({"state":"coverage_gap","minimum_nm":200_000}));
}

/// Author both sides of a straight through-via transition on a four-layer board.
fn transition_fixture(same_net: bool) -> (Session, Value, [Uuid; 4], Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":s.revision()})).unwrap();
    outline(&mut s);
    let copper: [Uuid; 4] = copper_layers(&s).try_into().unwrap();
    let gnd = named_net(&mut s, "GND", 0);
    let other = named_net(&mut s, "VCC", 25_400_000);
    let points = [5_000_000, 10_000_000, 15_000_000].map(|x_nm| Point { x_nm, y_nm: 10_000_000 });
    s.apply(
        crate::ADD_TRACKS,
        &json!({"layer":copper[0],"points":points,"layer_changes":[{"at":1,"layer":copper[3]}],
        "width_nm":200_000,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    let other_net = if same_net { gnd } else { other };
    let profile = json!({"id":PROFILE,"name":"Transition test","target":{"mode":"single_ended","nominal_milliohm":50000,"tolerance_milliohm":2500},
        "layers":[{"signal":copper[0],"reference_below":copper[1],"reference_below_net":gnd},
                  {"signal":copper[3],"reference_above":copper[2],"reference_above_net":other_net}]});
    s.apply(impedance::SET, &json!({"profiles":[profile],"expected_revision":s.revision()})).unwrap();
    zone_rect(&mut s, gnd, copper[1], [2_000_000, 8_000_000, 22_000_000, 15_000_000]);
    let v = view(&s);
    let track = v.tracks().iter().find(|track| track.layer == copper[0]).unwrap().id;
    let params = json!({"board":v.target.board,"profile":PROFILE,"track":track,"maximum_return_via_distance_nm":1_500_000});
    (s, params, copper, gnd)
}

/// Place a via using the schematic net's identity anchor, then locate it by its distinct center.
fn stitch(s: &mut Session, y_nm: i64, name: &str) -> Uuid {
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let net = registry["nets"].as_array().unwrap().iter().find(|net| net["name"] == name).unwrap();
    let at = Point { x_nm: 10_000_000, y_nm };
    s.apply(
        crate::ADD_VIA,
        &json!({"at":at,"target":{"kind":"derived","anchor":net["anchor"]},
        "via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    view(s).vias().iter().find(|via| via.at == at).unwrap().id
}

/// The 1.5 mm limit flags a 2 mm stitch, accepts a closer 1 mm stitch,
/// rejects a closer foreign via and is inclusive at exactly 1 mm.
#[test]
fn return_via_uses_nearest_same_net_stitch_and_inclusive_limit() {
    let (mut s, mut params, copper, gnd) = transition_fixture(true);
    zone_rect(&mut s, gnd, copper[2], [2_000_000, 8_000_000, 22_000_000, 15_000_000]);
    let far = stitch(&mut s, 12_000_000, "GND");
    stitch(&mut s, 9_000_000, "VCC");
    let refill = json!({"board":params["board"]});
    s.execute(REFILL_ZONES, &refill).unwrap();
    let report = inspect(&mut s, &params);
    let transition = &report["return_via_distance"]["transitions"][0];
    assert_eq!(transition["signal_via"], json!(view(&s).vias().iter().find(|via| via.at.y_nm == 10_000_000).unwrap().id));
    assert_eq!(transition["to_signal_layer"], json!(copper[3]));
    let check = &transition["result"]["checks"][0];
    assert_eq!(check["expected_net"], json!(gnd));
    assert_eq!(check["nearest_via"]["id"], json!(far));
    assert_eq!(check["nearest_via"]["distance_nm"], 2_000_000);
    assert_eq!(check["finding"], "beyond_limit");
    let near = stitch(&mut s, 11_000_000, "GND");
    s.execute(REFILL_ZONES, &refill).unwrap();
    let before = s.inspect();
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let report = inspect(&mut s, &params);
    let check = &report["return_via_distance"]["transitions"][0]["result"]["checks"][0];
    assert_eq!(check["nearest_via"]["id"], json!(near));
    assert_eq!(check["nearest_via"]["distance_nm"], 1_000_000);
    assert_eq!(check["finding"], Value::Null);
    params["maximum_return_via_distance_nm"] = json!(1_000_000);
    assert_eq!(inspect(&mut s, &params)["return_via_distance"]["transitions"][0]["result"]["checks"][0]["finding"], Value::Null);
    params["maximum_return_via_distance_nm"] = json!(-1);
    assert!(matches!(s.execute(INSPECT, &params), Err(CommandError::InvalidParams(_))));
    assert_eq!(s.inspect(), before);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), docs);
}

/// A stitch touching only one plane cannot connect both; changing the reference net requires an unsupported model.
#[test]
fn return_via_requires_both_filled_planes_and_never_passes_stale_fill() {
    let (mut s, params, copper, gnd) = transition_fixture(true);
    stitch(&mut s, 11_000_000, "GND");
    s.execute(REFILL_ZONES, &json!({"board":params["board"]})).unwrap();
    let report = inspect(&mut s, &params);
    let check = &report["return_via_distance"]["transitions"][0]["result"]["checks"][0];
    assert_eq!(check["nearest_via"], Value::Null);
    assert_eq!(check["finding"], "no_return_via");
    let mut unchanged = params.clone();
    unchanged.as_object_mut().unwrap().remove("maximum_return_via_distance_nm");
    assert!(inspect(&mut s, &unchanged).get("return_via_distance").is_none());
    zone_rect(&mut s, gnd, copper[2], [2_000_000, 8_000_000, 22_000_000, 15_000_000]);
    assert_eq!(inspect(&mut s, &params)["state"], "unavailable");

    let (mut s, params, _, _) = transition_fixture(false);
    s.execute(REFILL_ZONES, &json!({"board":params["board"]})).unwrap();
    assert_eq!(inspect(&mut s, &params)["return_via_distance"]["transitions"][0]["result"]["state"], "unsupported_model");
}

/// An off-center opening on a diagonal still removes some width. Its longitudinal span is
/// projected from the contour, not the contour's axis-aligned bounding box.
#[test]
fn diagonal_partial_width_gap_uses_the_actual_projection() {
    let track = Track {
        id: Uuid::from_u128(7),
        locked: false,
        layer: Uuid::from_u128(8),
        width_nm: 400_000,
        start: Point { x_nm: 0, y_nm: 0 },
        end: Point { x_nm: 1_000_000, y_nm: 1_000_000 },
    };
    let shaft = Shaft::new(&track).unwrap();
    let notch = Regions::polygon(&[[300_000, 400_000], [500_000, 600_000], [450_000, 650_000], [250_000, 450_000]]).unwrap();
    let uncovered = shaft.material.boolean(&notch, Operation::Intersection).unwrap();
    let gaps = shaft.gaps(&uncovered).unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(
        gaps[0],
        Gap {
            start_offset_nm: 494_975,
            length_nm: 282_842,
            start: Point { x_nm: 350_000, y_nm: 350_000 },
            end: Point { x_nm: 550_000, y_nm: 550_000 },
        }
    );
}
