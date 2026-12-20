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

/// On a board whose intent uses the accepted memberships (a board-local net and an explicit via
/// assignment), every reported `net_id` belongs to the row's own net: the schematic net keeps its
/// registry identity, the explicitly assigned via reports its target, and the board-local net,
/// which has no persistent identity, reports null rather than borrowing another net's.
#[test]
fn net_ids_follow_the_naming_membership_with_local_nets_and_via_assignments() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let line = view(&s).ratsnest().unwrap().lines[0].clone();
    let (from, to) = (line.from.position, line.to.position);
    let y = from.y_nm.max(to.y_nm) + 2_000_000;
    route(&mut s, front, &[from, Point { x_nm: from.x_nm, y_nm: y }, Point { x_nm: to.x_nm, y_nm: y }, to]).unwrap();
    let routed: BTreeSet<Uuid> = view(&s).tracks().iter().map(|t| t.id).collect();
    route(&mut s, front, &[Point { x_nm: -30_000_000, y_nm: -20_000_000 }, Point { x_nm: -25_000_000, y_nm: -20_000_000 }]).unwrap();
    let local = view(&s).tracks().iter().find(|t| !routed.contains(&t.id)).unwrap().id;
    let registry = |s: &Session| s.project().unwrap().inspect_net_registry().unwrap()["nets"].as_array().unwrap().clone();
    let routed_name = track_rows(&s)[routed.first().unwrap()]["net"].clone();
    // Assign an isolated via to a different net than the routed one.
    let other = registry(&s).into_iter().find(|row| row["name"] != routed_name && row["anchor"].is_object()).unwrap();
    s.apply(
        crate::ADD_VIA,
        &json!({"at":{"x_nm":-30_000_000,"y_nm":-30_000_000},"target":{"kind":"derived","anchor":other["anchor"]},"expected_revision":s.revision()}),
    )
    .unwrap();
    let assigned = view(&s).vias()[0].net_assignment.unwrap().net;
    // A board-local net on the floating track, as KiCad import authors one.
    let mut local_board = s.snapshot().unwrap().as_ref().clone();
    let rows =
        vec![crate::board::local_nets::Row::Net { id: 1, name: "LOCAL".into() }, crate::board::local_nets::Row::Copper { object: local, net: 1 }];
    let table = crate::board::local_nets::LocalNets::from_rows(rows, &local_board.board).unwrap();
    Arc::make_mut(&mut local_board.board).local_nets = Arc::new(table);
    s.open_snapshot(Arc::new(local_board));
    assert!(s.project().unwrap().board_intent_is_accepted());

    let names: BTreeMap<String, Value> = registry(&s)
        .into_iter()
        .filter(|row| row["id"].is_string())
        .map(|row| (row["id"].as_str().unwrap().to_owned(), row["name"].clone()))
        .collect();
    let rows = track_rows(&s);
    let routed_id = rows[routed.first().unwrap()]["net_id"].clone();
    assert!(routed_id.is_string(), "the schematic net keeps its identity: {}", rows[routed.first().unwrap()]);
    for id in &routed {
        assert_eq!(resolution(&rows[id]), (routed_name.clone(), routed_id.clone(), json!("resolved"), json!(true)));
    }
    assert_eq!(resolution(&rows[&local]), (json!("LOCAL"), Value::Null, json!("resolved"), json!(false)));
    let member = view(&s).copper_presentation_with_fill(true, None).unwrap().routed_members[&local];
    assert_eq!(view(&s).net_intent_names().get(&member).map(String::as_str), Some("LOCAL"));
    let via = &view(&s).inspect_routed().vias[0];
    assert_eq!((&via["net_id"], &via["net_status"]), (&json!(assigned), &json!("resolved")), "{via}");
    // No row's ID may point at a net whose registry name differs from the row's own name.
    let inspected = s.inspect();
    let board = &inspected["project"]["boards"][0];
    for row in ["tracks", "arcs", "vias"].iter().flat_map(|key| board[*key].as_array().unwrap()) {
        if let Some(id) = row["net_id"].as_str() {
            assert_eq!(names.get(id), Some(&row["net"]), "{row}");
        }
    }
}
