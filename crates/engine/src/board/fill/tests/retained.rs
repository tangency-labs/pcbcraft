//! End-to-end retained-island observations from real accepted copper.
use super::*;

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

/// Neither a plausible but substituted component nor malformed source addresses may publish.
#[test]
fn retained_connectivity_rejects_damaged_worker_partition_before_publication() {
    let s = two_islands(false);
    let v = view(&s);
    let mut job = s.prepare_zone_fill(v.target, true).unwrap();
    let response = worker::execute(&job.worker_request().unwrap());
    let valid: serde_json::Value = serde_json::from_str(&response).unwrap();
    for case in 0..7 {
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
            _ => fill["zones"][0]["islands"].as_array_mut().unwrap().reverse(),
        }
        assert!(job.accept_worker_response(&bad.to_string()).is_err(), "case {case}");
        assert!(v.completed_zone_fill().is_none());
    }
    assert_eq!(job.accept_worker_response(&response).unwrap().unwrap().connectivity, compute(v).unwrap().connectivity);
}
