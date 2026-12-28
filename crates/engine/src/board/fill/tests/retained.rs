//! End-to-end retained-island observations from real accepted copper.
use super::*;

/// Resumable planners must see the same island classifications as a normal refill, even without meshes.
#[test]
fn retained_connectivity_matches_incremental_fill_without_meshes() {
    use std::task::{Context, Poll, Waker};
    let s = two_islands(false);
    let board = view(&s);
    let canceled = std::sync::atomic::AtomicBool::new(false);
    let mut work = std::pin::pin!(compute_incremental(board, &canceled, false));
    let mut cx = Context::from_waker(Waker::noop());
    let actual = loop {
        if let Poll::Ready(result) = std::future::Future::poll(work.as_mut(), &mut cx) {
            break result.unwrap();
        }
    };
    assert!(!actual.connectivity.is_empty());
    assert_eq!(actual.connectivity, compute(board).unwrap().connectivity);
}

/// A single back pour reaches two front pads on the left, one on the right and nothing
/// beyond the second cut. An overlapping pour has no contacts itself but joins both groups.
#[test]
fn retained_connectivity_follows_a_real_bridge_across_zones_and_layers() {
    let strip = |x| [[x, -8_000_000], [x + 1_000_000, -8_000_000], [x + 1_000_000, 38_000_000], [x, 38_000_000]];
    let (mut s, vias) = assigned_vias_under_a_zone(&[strip(12_000_000), strip(19_000_000)], 0);
    let v = view(&s);
    let zone = v.zones()[0].clone();
    let initial = v.fill_for_check().unwrap();
    assert_eq!(initial.connectivity[0].len(), 3);
    for (via, status) in vias.iter().zip([IslandStatus::Connected, IslandStatus::Connected, IslandStatus::Split]) {
        let info = initial.connectivity[0].iter().find(|info| info.component == IslandComponent::Copper(initial.copper.vias[via])).unwrap();
        assert_eq!(info.status, status);
        assert!(!info.direct_pad && info.direct_via);
    }
    assert!(initial.connectivity[0].iter().any(|info| info.status == IslandStatus::Floating && info.no_direct_pad_or_via()));
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let pad = obstacles(v, &BoardGeometry::new(v)).unwrap().into_iter().find(|o| o.pad && o.net == Some(zone.net)).unwrap();
    let target = v.net_class_target_for_copper(&pad.object.name).unwrap().unwrap();
    let points = [[9_000_000, 12_000_000], [18_000_000, 12_000_000], [18_000_000, 16_000_000], [9_000_000, 16_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_ZONE, &json!({"layer":zone.layers[0],"target":target,"points":points,"expected_revision":s.revision()})).unwrap();
    let v = view(&s);
    assert!(v.completed_zone_fill().is_none());
    let joined = v.fill_for_check().unwrap();
    assert_eq!(joined.copper.vias[&vias[0]], joined.copper.vias[&vias[2]]);
    let bridge = joined.zones.iter().position(|z| z.id != zone.id).unwrap();
    assert!(joined.zones[bridge].islands[0].contacts.is_empty());
    let info = joined.island_connectivity(bridge, 0).unwrap();
    assert!(info.no_direct_pad_or_via());
    assert_eq!(info.status, IslandStatus::Connected);
    assert_eq!(joined.connectivity.iter().flatten().filter(|info| info.status == IslandStatus::Connected).count(), 3);
    let drc = serde_json::to_value(v.check_design(v.effective_rules().values)).unwrap();
    let ratsnest = v.ratsnest().unwrap();
    let mut job = s.prepare_zone_fill(v.target, true).unwrap();
    let response = worker::execute(&job.worker_request().unwrap());
    let browser = job.accept_worker_response(&response).unwrap().unwrap();
    assert_eq!(browser.connectivity, joined.connectivity);
    assert_eq!(v.ratsnest().unwrap(), ratsnest);
    assert_eq!(serde_json::to_value(v.check_design(v.effective_rules().values)).unwrap(), drc);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
    assert_eq!(view(&s).fill_for_check().unwrap().connectivity, initial.connectivity);
}

/// Three single-pad groups tied across the whole board. Each pour touches only a track;
/// the reference pad is outside the pours. A fourth group reaches a via but no terminal.
#[test]
fn retained_connectivity_counts_off_fill_terminals_and_not_track_contacts() {
    let mut s = fixture(Connection::Solid, 0);
    let v = view(&s);
    let zone = v.zones()[0].clone();
    let layer = zone.layers[0];
    let geometry = BoardGeometry::new(v);
    let mut pads: Vec<_> =
        obstacles(v, &geometry).unwrap().into_iter().filter(|o| o.pad && o.net == Some(zone.net)).map(|o| (o.object.name, o.object.at)).collect();
    pads.sort_by_key(|(name, _)| name.clone());
    assert_eq!(pads.len(), 3);
    let target = v.net_class_target_for_copper(&pads[0].0).unwrap().unwrap();
    for (_, pad) in &pads {
        crate::board::track::tests::route(&mut s, layer, &[*pad, Point { x_nm: pad.x_nm, y_nm: 12_000_000 }]).unwrap();
    }
    s.apply(crate::ADD_VIA, &json!({"at":{"x_nm":21_000_000,"y_nm":20_000_000},"target":target,"expected_revision":s.revision()})).unwrap();
    let rect = |left, right, top, bottom| {
        [[left, top], [right, top], [right, bottom], [left, bottom]].map(|[x, y]: [i64; 2]| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 })
    };
    // Extend the slots beyond both board edges. None cuts a gap at each pad, but
    // its long track still reaches the pour.
    let points = rect(-10, 30, -10, 40);
    let holes = [rect(3, 4, -8, 38), rect(12, 13, -8, 38), rect(19, 20, -8, 38)];
    let options = Options { connection: Connection::None, ..Options::default() };
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zone.id,"points":points,"holes":holes,"options":options,"expected_revision":s.revision()}))
        .unwrap();
    let v = view(&s);
    let fill = compute(v).unwrap();
    for (i, (name, _)) in pads.iter().enumerate() {
        let (id, number) = name.split_once(':').unwrap();
        let root = fill.copper.pads[&(id.to_owned(), number.to_owned())];
        let info = fill.connectivity[0].iter().find(|info| info.component == IslandComponent::Copper(root)).unwrap();
        assert!(info.no_direct_pad_or_via());
        assert_eq!(info.status, if i == 0 { IslandStatus::Connected } else { IslandStatus::Split });
    }
    let isolated = fill.connectivity[0].iter().find(|info| info.direct_via).unwrap();
    assert_eq!(isolated.status, IslandStatus::Split);
    assert!(!isolated.direct_pad);
}

/// A real, unassigned track stub cut out of the orphan cannot supply any terminal path.
#[test]
fn retained_connectivity_does_not_promote_a_stub_inside_an_orphan() {
    let mut s = two_islands(false);
    let layer = view(&s).zones()[0].layers[0];
    let points = [42_000_000, 48_000_000].map(|x_nm| Point { x_nm, y_nm: 10_000_000 });
    crate::board::track::tests::route(&mut s, layer, &points).unwrap();
    let fill = view(&s).fill_for_check().unwrap();
    let index = fill.zones[0].islands.iter().position(|island| island.region.bounds_nm().unwrap()[0] > 30_000_000.).unwrap();
    let island = &fill.zones[0].islands[index];
    assert_eq!(island.region.contains([45_000_000, 10_000_000]).unwrap(), Some(false));
    let info = fill.island_connectivity(0, index).unwrap();
    assert_eq!(info.status, IslandStatus::Floating);
    assert!(info.no_direct_pad_or_via());
}

/// Neither a plausible but substituted component, a swapped display mesh, nor malformed source
/// addresses may publish. Valid curved-coordinate meshes still round-trip cleanly.
#[test]
fn retained_connectivity_rejects_damaged_worker_partition_before_publication() {
    let s = two_islands(false);
    let v = view(&s);
    let mut job = s.prepare_zone_fill(v.target, true).unwrap();
    let response = worker::execute(&job.worker_request().unwrap());
    let valid: serde_json::Value = serde_json::from_str(&response).unwrap();
    for case in 0..9 {
        let mut bad = valid.clone();
        let fill = &mut bad["result"]["Ok"];
        match case {
            0 => fill["zones"][0]["islands"][0]["component"] = json!({"copper":usize::MAX}),
            1 => fill["zones"][0]["islands"][1]["component"] = json!({"floating":usize::MAX}),
            2 => fill["members"][0][0] = json!(usize::MAX),
            3 => fill["pads"][0][0][0] = json!("foreign"),
            4 => fill["zones"][0]["islands"][0]["contacts"] = json!([0, 0]),
            5 => {
                fill["zones"][0]["islands"][0].as_object_mut().unwrap().remove("component");
            }
            6 => fill["zones"][0]["islands"].as_array_mut().unwrap().reverse(),
            // Swap only the display meshes between the connected and floating islands in the same zone.
            7 => {
                let islands = fill["zones"][0]["islands"].as_array_mut().unwrap();
                let a = islands[0]["mesh"].clone();
                let b = islands[1]["mesh"].clone();
                islands[0]["mesh"] = b;
                islands[1]["mesh"] = a;
            }
            // Shift a single structurally valid vertex coordinate in one island's display mesh.
            _ => {
                let x = fill["zones"][0]["islands"][0]["mesh"]["vertices_nm"][0][0].as_f64().unwrap();
                fill["zones"][0]["islands"][0]["mesh"]["vertices_nm"][0][0] = json!(x + 1_000.0);
            }
        }
        assert!(job.accept_worker_response(&bad.to_string()).is_err(), "case {case}");
        assert!(v.completed_zone_fill().is_none());
    }
    assert_eq!(job.accept_worker_response(&response).unwrap().unwrap().connectivity, compute(v).unwrap().connectivity);

    // Valid curved-coordinate fills round-trip through the digest without floating-point drift,
    // and still reject a display-mesh swap or perturbation.
    let mut curved = two_islands(false);
    round_outline_corners(&mut curved);
    let cv = view(&curved);
    let mut cjob = curved.prepare_zone_fill(cv.target, true).unwrap();
    let cresponse = worker::execute(&cjob.worker_request().unwrap());
    let mut cbad: serde_json::Value = serde_json::from_str(&cresponse).unwrap();
    let cislands = cbad["result"]["Ok"]["zones"][0]["islands"].as_array_mut().unwrap();
    assert!(cislands.len() >= 2);
    let m0 = cislands[0]["mesh"].clone();
    let m1 = cislands[1]["mesh"].clone();
    cislands[0]["mesh"] = m1;
    cislands[1]["mesh"] = m0;
    assert!(cjob.accept_worker_response(&cbad.to_string()).is_err());
    assert!(cv.completed_zone_fill().is_none());
    assert_eq!(cjob.accept_worker_response(&cresponse).unwrap().unwrap().connectivity, compute(cv).unwrap().connectivity);
}
