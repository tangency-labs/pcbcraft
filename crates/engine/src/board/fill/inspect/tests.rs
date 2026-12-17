use super::super::tests::{fixture, two_islands};
use super::super::{INSPECT_FILL, REFILL_ZONES};
use super::*;
use crate::{
    board::{
        track::tests::{copper_layers, routed_fixture, view},
        zones::{ADD_ZONE, Connection, Options},
    },
    schematic::Point,
};

/// Refill headlessly so the inspection has a ready fill to read.
fn poured(mut s: Session) -> Session {
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    s
}

/// The same net poured on the front and back copper layers, as two zones.
fn two_zones() -> Session {
    let mut s = routed_fixture();
    crate::board::drc::tests::outline(&mut s);
    let pad = {
        let line = view(&s).ratsnest().unwrap().lines[0].clone();
        format!("{}:{}", line.from.footprint, line.from.pad.number.as_str())
    };
    let target = view(&s).net_class_target_for_copper(&pad).unwrap().unwrap();
    let points = [[-5_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 35_000_000], [-5_000_000, 35_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    for layer in copper_layers(&s) {
        let options = Options { connection: Connection::Solid, ..Options::default() };
        s.apply(ADD_ZONE, &json!({"layer":layer,"target":target,"points":points,"options":options,"expected_revision":s.revision()})).unwrap();
    }
    s
}

/// The refusal message of a request that must fail parameter checks.
fn invalid(result: Result<Value, CommandError>) -> String {
    match result {
        Err(CommandError::InvalidParams(message)) => message,
        other => panic!("expected invalid parameters, got {other:?}"),
    }
}

/// Without `geometry` the reply is byte-for-byte the existing status report, in every state.
#[test]
fn default_output_is_the_unchanged_status_report() {
    let mut s = fixture(Connection::Solid, 0);
    let target = view(&s).target;
    let status = |s: &Session| serde_json::to_string(&s.zone_fill_status(target).unwrap()).unwrap();
    let pending = status(&s);
    assert_eq!(serde_json::to_string(&s.execute(INSPECT_FILL, &json!({})).unwrap()).unwrap(), pending);
    let pending_geometry = s.execute(INSPECT_FILL, &json!({"geometry":true})).unwrap();
    assert_eq!(serde_json::to_string(&pending_geometry).unwrap(), pending, "a pending fill has no geometry");

    let mut s = poured(s);
    let ready = status(&s);
    for params in [json!({}), json!({"board":target.board}), json!({"geometry":false})] {
        assert_eq!(serde_json::to_string(&s.execute(INSPECT_FILL, &params).unwrap()).unwrap(), ready, "{params}");
    }
    let ready: Value = serde_json::from_str(&ready).unwrap();
    let result = ready["zone_fill"]["result"].as_object().unwrap();
    assert_eq!(result.keys().collect::<Vec<_>>(), ["problems", "state", "zones"]);
    let zone = result["zones"][0].as_object().unwrap();
    assert_eq!(zone.keys().collect::<Vec<_>>(), ["dropped", "id", "islands", "layer", "net", "removed"]);
}

/// Every returned piece is the fill model's own boundary: lines by start vertex and arcs kept
/// exact with centre, radius and sweep. Inspection leaves revision, files and history alone.
#[test]
fn geometry_matches_the_fill_model_and_is_read_only() {
    let mut s = poured(fixture(Connection::Solid, 0));
    let revision = s.revision();
    let native = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let report = s.execute(INSPECT_FILL, &json!({"geometry":true})).unwrap();
    assert_eq!(report["revision"], revision);
    assert_eq!(s.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), native);

    let fill = view(&s).filled_zones().unwrap().unwrap();
    let geometry = &report["zone_fill"]["result"]["geometry"];
    assert_eq!((&geometry["truncated"], &geometry["omitted_islands"], &geometry["max_points"]), (&json!(false), &json!(0), &json!(DEFAULT_POINTS)));
    let zones = geometry["zones"].as_array().unwrap();
    assert_eq!(zones.len(), fill.zones.len());
    let mut total = 0;
    for (zone, reported) in fill.zones.iter().zip(zones) {
        assert_eq!((&reported["id"], &reported["net"], &reported["layer"]), (&json!(zone.id), &json!(zone.net), &json!(zone.layer)));
        let islands = reported["islands"].as_array().unwrap();
        assert_eq!(islands.len(), zone.islands.len());
        for (index, (island, reported)) in zone.islands.iter().zip(islands).enumerate() {
            let [boundary] = island.region.boundaries().unwrap().try_into().unwrap();
            assert_eq!(reported["index"], index);
            assert_eq!(reported["bounds_nm"], json!(island.region.bounds_nm().unwrap()));
            let expected = |edges: &[Edge]| -> Vec<Value> {
                edges
                    .iter()
                    .map(|edge| match *edge {
                        Edge::Line { start_nm } => json!({"start_nm":start_nm}),
                        Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                            json!({"start_nm":start_nm,"center_nm":center_nm,"radius_nm":radius_nm,"sweep_rad":sweep_rad})
                        }
                    })
                    .collect()
            };
            assert_eq!(reported["outer"], json!(expected(&boundary.outer)));
            assert_eq!(reported["holes"], json!(boundary.holes.iter().map(|hole| expected(hole)).collect::<Vec<_>>()));
            total += vertices(&boundary);
        }
    }
    assert!(total > 0);
    assert_eq!(geometry["points"], total);
}

/// A zone filter returns only the named zones, and a UUID that is not a zone on the board is refused.
#[test]
fn zone_filter_selects_named_zones_and_refuses_unknown_ones() {
    let mut s = poured(two_zones());
    let [front, back] = copper_layers(&s).try_into().unwrap();
    let id_on = |layer| view(&s).zones().iter().find(|zone| zone.on_layer(layer)).unwrap().id;
    let (front_zone, back_zone) = (id_on(front), id_on(back));
    let all = s.execute(INSPECT_FILL, &json!({"geometry":true})).unwrap();
    assert_eq!(all["zone_fill"]["result"]["geometry"]["zones"].as_array().unwrap().len(), 2);

    let only = s.execute(INSPECT_FILL, &json!({"geometry":true,"zones":[back_zone]})).unwrap();
    let zones = only["zone_fill"]["result"]["geometry"]["zones"].as_array().unwrap();
    assert_eq!(zones.len(), 1);
    assert_eq!((&zones[0]["id"], &zones[0]["layer"]), (&json!(back_zone), &json!(back)));
    assert_eq!(only["zone_fill"]["result"]["zones"], all["zone_fill"]["result"]["zones"], "counts still cover every zone");
    assert_ne!(front_zone, back_zone);

    let unknown = Uuid::from_u128(7);
    assert!(invalid(s.execute(INSPECT_FILL, &json!({"geometry":true,"zones":[unknown]}))).contains(&unknown.to_string()));
    assert!(invalid(s.execute(INSPECT_FILL, &json!({"zones":[back_zone]}))).contains("geometry"));
}

/// A region selects whole islands whose bounds touch it; nothing is clipped.
#[test]
fn region_filter_returns_whole_islands_touching_the_box() {
    let mut s = poured(two_islands(false));
    let fill = view(&s).filled_zones().unwrap().unwrap();
    let right = fill.zones[0].islands.iter().position(|island| island.region.bounds_nm().unwrap()[0] > 30_000_000.0).unwrap();
    let region = json!({"min_x_nm":40_000_000,"min_y_nm":0,"max_x_nm":41_000_000,"max_y_nm":1_000_000});
    let report = s.execute(INSPECT_FILL, &json!({"geometry":true,"region":region})).unwrap();
    let islands = report["zone_fill"]["result"]["geometry"]["zones"][0]["islands"].as_array().unwrap().clone();
    assert_eq!(islands.len(), 1);
    assert_eq!(islands[0]["index"], right);
    assert_eq!(islands[0]["bounds_nm"], json!(fill.zones[0].islands[right].region.bounds_nm().unwrap()));
    assert!(islands[0]["bounds_nm"][0].as_f64().unwrap() < 40_000_000.0, "the island is returned whole");

    let far = json!({"min_x_nm":500_000_000,"min_y_nm":500_000_000,"max_x_nm":500_000_000,"max_y_nm":500_000_000});
    let empty = s.execute(INSPECT_FILL, &json!({"geometry":true,"region":far})).unwrap();
    assert_eq!(
        empty["zone_fill"]["result"]["geometry"],
        json!({"max_points":DEFAULT_POINTS,"points":0,"truncated":false,"omitted_islands":0,"zones":[]})
    );

    let inverted = json!({"min_x_nm":1,"min_y_nm":0,"max_x_nm":0,"max_y_nm":0});
    invalid(s.execute(INSPECT_FILL, &json!({"geometry":true,"region":inverted})));
    invalid(s.execute(INSPECT_FILL, &json!({"geometry":true,"region":{"min_x_nm":0,"min_y_nm":0,"max_x_nm":1}})));
}

/// The vertex limit keeps a deterministic prefix of whole islands and reports what it left out.
#[test]
fn point_limit_truncates_to_whole_islands_in_order() {
    let mut s = poured(two_islands(false));
    let fill = view(&s).filled_zones().unwrap().unwrap();
    let islands = &fill.zones[0].islands;
    assert_eq!(islands.len(), 2);
    let first: usize = islands[0].region.boundaries().unwrap().iter().map(vertices).sum();

    let geometry = |s: &mut Session, max_points: usize| {
        s.execute(INSPECT_FILL, &json!({"geometry":true,"max_points":max_points})).unwrap()["zone_fill"]["result"]["geometry"].clone()
    };
    let one = geometry(&mut s, first);
    assert_eq!((&one["points"], &one["truncated"], &one["omitted_islands"]), (&json!(first), &json!(true), &json!(1)));
    assert_eq!(one["zones"][0]["islands"].as_array().unwrap().len(), 1);
    assert_eq!(one["zones"][0]["islands"][0]["index"], 0);
    assert_eq!(geometry(&mut s, first), one, "truncation is deterministic");

    let none = geometry(&mut s, first - 1);
    assert_eq!(none, json!({"max_points":first - 1,"points":0,"truncated":true,"omitted_islands":2,"zones":[]}));

    let all = geometry(&mut s, MAX_POINTS);
    assert_eq!((&all["truncated"], &all["omitted_islands"]), (&json!(false), &json!(0)));
    assert_eq!(all["zones"][0]["islands"].as_array().unwrap().len(), 2);

    for max_points in [json!(0), json!(MAX_POINTS + 1), json!(1.5)] {
        invalid(s.execute(INSPECT_FILL, &json!({"geometry":true,"max_points":max_points})));
    }
    assert!(invalid(s.execute(INSPECT_FILL, &json!({"max_points":10}))).contains("geometry"));
}
