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
    let points = [(from_mm, 8), (to_mm, 8), (to_mm, 12), (from_mm, 12)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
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
