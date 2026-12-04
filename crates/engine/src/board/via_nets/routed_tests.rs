//! Resolved nets on inspected straight tracks (#925); arc rows are covered with arc contact.
use super::*;
use crate::{
    Session,
    board::track::{
        DEFAULT_WIDTH_NM, Track,
        tests::{copper_layers, route, routed_fixture, view},
    },
    schematic::Point,
};
use std::sync::Arc;

/// Index the first board's inspected track rows by ID, read through the project inspection.
fn track_rows(s: &Session) -> BTreeMap<Uuid, Value> {
    let inspected = s.inspect();
    inspected["project"]["boards"][0]["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (serde_json::from_value(row["id"].clone()).unwrap(), row.clone()))
        .collect()
}

/// Net, persistent ID, status and pad contact of one inspected row, for compact comparison.
fn resolution(row: &Value) -> (Value, Value, Value, Value) {
    (row["net"].clone(), row["net_id"].clone(), row["net_status"].clone(), row["connected_to_pad"].clone())
}

/// A routed connection between two pads of one net names that net on every segment, while
/// copper touching nothing reports no net, and neither carries a geometry error.
#[test]
fn routed_track_reports_its_net_and_floating_track_reports_none() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let line = view(&s).ratsnest().unwrap().lines[0].clone();
    let net = view(&s)
        .footprints()
        .find(|f| f.id == line.from.footprint)
        .and_then(|f| f.pads.into_iter().find(|p| p.number == line.from.pad.number.as_str()))
        .and_then(|p| p.net)
        .unwrap();
    let (from, to) = (line.from.position, line.to.position);
    let y = from.y_nm.max(to.y_nm) + 2_000_000;
    route(&mut s, front, &[from, Point { x_nm: from.x_nm, y_nm: y }, Point { x_nm: to.x_nm, y_nm: y }, to]).unwrap();
    let routed: BTreeSet<Uuid> = view(&s).tracks().iter().map(|t| t.id).collect();
    route(&mut s, front, &[Point { x_nm: -30_000_000, y_nm: -30_000_000 }, Point { x_nm: -25_000_000, y_nm: -30_000_000 }]).unwrap();

    // The fixture's accepted net already has an active persistent identity in the registry.
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let net_id = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == json!(net)).unwrap()["id"].clone();
    assert!(net_id.is_string(), "{registry}");
    let rows = track_rows(&s);
    assert_eq!(rows.len(), routed.len() + 1);
    for (id, row) in &rows {
        assert!(row.get("geometry_error").is_none(), "{row}");
        if routed.contains(id) {
            assert_eq!(resolution(row), (json!(net), net_id.clone(), json!("resolved"), json!(true)), "{row}");
        } else {
            assert_eq!(resolution(row), (Value::Null, Value::Null, json!("none"), json!(false)), "{row}");
        }
    }
    // The shared pass gives the board view the same rows the project inspection reports.
    assert_eq!(view(&s).inspect_routed().tracks, rows.into_values().collect::<Vec<_>>());
}

/// Existing copper joining pads of two nets reports a conflict and no guessed net.
#[test]
fn track_bridging_two_nets_reports_conflict() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let footprint = view(&s)
        .footprints()
        .find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net)
        .expect("a footprint whose pads are on two accepted nets");
    let (a, b) = (footprint.pads[0].center, footprint.pads[1].center);
    // Commands refuse a short, so open a snapshot that already carries one, as a file could.
    let mut shorted = s.snapshot().unwrap().as_ref().clone();
    let id = Uuid::from_u128(0x925);
    Arc::make_mut(&mut shorted.board).tracks.push(Track { id, locked: false, layer: front, width_nm: DEFAULT_WIDTH_NM, start: a, end: b });
    s.open_snapshot(Arc::new(shorted));

    let rows = track_rows(&s);
    assert_eq!(resolution(&rows[&id]), (Value::Null, Value::Null, json!("conflict"), json!(true)));
}
