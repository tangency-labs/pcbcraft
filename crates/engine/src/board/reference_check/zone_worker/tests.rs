use super::*;
use crate::board::reference_check::tests::{add_stock, add_zone, edit, fixture, manual, request};
use crate::board::{fill::UNFILL_ZONES, track::tests::view};

/// Test the real continuation; no worker path loops on the UI by itself.
fn pack(job: Job, session: &Session) -> (ZoneWorkerHost, Option<Vec<u8>>, Vec<Vec<u8>>) {
    let mut preparing = job.into_zone_worker().unwrap();
    let mut chunks = Vec::new();
    loop {
        match preparing.advance(session).unwrap() {
            ZoneWorkerDispatch::Pending => {}
            ZoneWorkerDispatch::Island(chunk) => chunks.push(chunk),
            ZoneWorkerDispatch::Complete { manifest } => return (preparing.into_host().unwrap(), manifest, chunks),
        }
    }
}

/// Round-trip the same bytes and use the authentic host to produce the native command shape.
fn parity(s: &mut Session, params: &Value) -> (Value, usize, usize) {
    let native = s.execute(CHECK, params).unwrap();
    let snapshot = s.snapshot().unwrap();
    let target = view(s).target;
    let fill = s.zone_fill_status(target).unwrap();
    let (host, manifest, chunks) = pack(s.reference_check_job(params).unwrap(), s);
    let reply = manifest.as_ref().map(|manifest| {
        let reply = evaluate_zone_worker(manifest, &chunks, &AtomicBool::new(false)).unwrap();
        ZoneWorkerReport::decode(&reply.encode().unwrap()).unwrap()
    });
    let (source, report) = host.accept(s, reply).unwrap();
    let report = report.reply(&source);
    assert_eq!(report, native);
    assert_eq!(s.zone_fill_status(target).unwrap(), fill);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
    (report, manifest.as_ref().map_or(0, Vec::len), chunks.iter().map(Vec::len).sum())
}

/// The pending/failure evidence and exact historical fill generation are never reconstructed
/// by the worker. The only retained region transmitted is on the selected Ready layer.
#[test]
fn profile_round_trip_observations_and_real_fill() {
    let (mut s, layers, nets) = fixture();
    add_stock(&mut s);
    add_zone(&mut s, layers[3], nets[0]);
    add_zone(&mut s, layers[2], nets[1]); // unselected; never transmit its region
    let refs = json!({"signal_layer":layers[1],"above":{"layer":layers[0],"net":nets[1]},"below":{"layer":layers[3],"net":nets[0]}});
    let profile = Uuid::from_u128(0x2301);
    let setup = view(&s).setup().unwrap().clone();
    edit(&mut s, crate::SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":{"profiles":[{"id":profile,"name":"Two sides","signals":[refs]}]}}));
    let target = view(&s).target;
    let mut params = request(&s);
    params["profile"] = json!(profile);
    let mut pour = s.prepare_zone_fill(target, false).unwrap();
    let native = s.execute(CHECK, &params).unwrap();
    let (host, manifest, chunks) = pack(s.reference_check_job(&params).unwrap(), &s);
    assert!(manifest.is_some() && chunks.is_empty());
    assert!(pour.step(1));
    assert!(pour.take_result().unwrap().is_some());
    let result = evaluate_zone_worker(&manifest.unwrap(), &chunks, &AtomicBool::new(false)).unwrap();
    let (source, report) = host.accept(&s, Some(result)).unwrap();
    assert_eq!(report.reply(&source), native);

    let (ready, manifest_len, island_bytes) = parity(&mut s, &params);
    let rows = &ready["reference_copper"]["references"];
    assert_eq!(rows[0]["geometry"]["method"], "projected_track_capsule_no_authored_zones");
    assert_eq!(rows[1]["geometry"]["state"], "covered");
    assert!(!rows[1]["geometry"]["matching"].as_array().unwrap().is_empty());
    assert!(manifest_len < 512 && (1..4_096).contains(&island_bytes));
    println!("Ready fixture: {manifest_len} manifest bytes, {island_bytes} selected island bytes");
    let selected = view(&s).zones().iter().find(|zone| zone.layer == layers[3]).unwrap().id;
    let (host, _, chunks) = pack(s.reference_check_job(&params).unwrap(), &s);
    assert_eq!(chunks.len(), 1);
    assert_eq!(decode_island(&chunks[0], host.nonce, 0, track_envelope(&host.job.track)).unwrap().zone, selected);
    let (host, manifest, chunks) = pack(s.reference_check_job(&params).unwrap(), &s);
    let mut result = evaluate_zone_worker(&manifest.unwrap(), &chunks, &AtomicBool::new(false)).unwrap();
    result.rows[1].result.as_mut().unwrap().matching[0].zone = Uuid::from_u128(1);
    assert_eq!(host.accept(&s, Some(result)).unwrap_err(), ZoneWorkerError::Invalid);

    let manual = manual(&s, json!({"below":{"layer":layers[3],"net":nets[2]}}));
    let (wrong, _, _) = parity(&mut s, &manual);
    assert!(
        wrong["reference_copper"]["references"][0]["geometry"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding["kind"] == "wrong_net" && finding["zone"] == json!(selected))
    );
    let (host, manifest, chunks) = pack(s.reference_check_job(&manual).unwrap(), &s);
    let mut impossible = evaluate_zone_worker(&manifest.unwrap(), &chunks, &AtomicBool::new(false)).unwrap();
    let geometry = impossible.rows[0].result.as_mut().unwrap();
    geometry.state = coverage::State::Covered;
    geometry.findings.clear();
    geometry.matching.clear();
    assert_eq!(host.accept(&s, Some(impossible)).err(), Some(ZoneWorkerError::Invalid));

    let (host, manifest, chunks) = pack(s.reference_check_job(&params).unwrap(), &s);
    let ready = evaluate_zone_worker(&manifest.unwrap(), &chunks, &AtomicBool::new(false)).unwrap();
    s.execute(UNFILL_ZONES, &json!({"board":target.board})).unwrap();
    assert_eq!(host.accept(&s, Some(ready)).unwrap_err(), ZoneWorkerError::Stale);
    parity(&mut s, &params);
    let (observation, manifest, bytes) = parity(&mut s, &manual);
    assert_eq!((manifest, bytes), (0, 0));
    assert_eq!(observation["reference_copper"]["references"][0]["status"], "unavailable");
}

/// Wrong nonce/row slot/shape fail closed; cancel or any source change revokes a late result.
#[test]
fn response_is_one_shot_and_bound_to_source() {
    let (mut s, layers, nets) = fixture();
    let params = manual(&s, json!({"above":{"layer":layers[0],"net":nets[0]},"below":{"layer":layers[3],"net":nets[1]}}));
    let target = view(&s).target;
    let prepare = |s: &Session| {
        let (host, manifest, chunks) = pack(s.reference_check_job(&params).unwrap(), s);
        let report = evaluate_zone_worker(&manifest.unwrap(), &chunks, &AtomicBool::new(false)).unwrap();
        (host, report)
    };
    let (host, _) = prepare(&s);
    let (_, report) = prepare(&s);
    assert_eq!(host.accept(&s, Some(report)).unwrap_err(), ZoneWorkerError::Invalid);
    let (host, mut report) = prepare(&s);
    report.rows.swap(0, 1);
    assert_eq!(host.accept(&s, Some(report)).unwrap_err(), ZoneWorkerError::Invalid);
    let (host, mut report) = prepare(&s);
    report.rows[0].result.as_mut().unwrap().projected_bounds_nm[0] = f64::INFINITY;
    assert_eq!(host.accept(&s, Some(report)).unwrap_err(), ZoneWorkerError::Invalid);
    let (host, report) = prepare(&s);
    host.cancellation().store(true, Ordering::Release);
    assert_eq!(host.accept(&s, Some(report)).unwrap_err(), ZoneWorkerError::Canceled);
    let (host, report) = prepare(&s);
    s.execute(UNFILL_ZONES, &json!({"board":target.board})).unwrap();
    assert_eq!(host.accept(&s, Some(report)).unwrap_err(), ZoneWorkerError::Stale);
    let (host, report) = prepare(&s);
    edit(&mut s, crate::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":25_400_000}));
    assert_eq!(host.accept(&s, Some(report)).unwrap_err(), ZoneWorkerError::Stale);
}

/// Preparation refuses an unsupported method and stops if canceled between chunks.
#[test]
fn cancellation_and_finished_material_are_distinct() {
    let (mut s, layers, nets) = fixture();
    let mut params = manual(&s, json!({"above":{"layer":layers[0],"net":nets[0]}}));
    params["method"] = json!("finished_material");
    assert!(matches!(s.reference_check_job(&params).unwrap().into_zone_worker(), Err(ZoneWorkerError::UnsupportedMethod)));
    params.as_object_mut().unwrap().remove("method");
    add_stock(&mut s);
    add_zone(&mut s, layers[0], nets[0]);
    params["expected_revision"] = json!(s.revision());
    let mut pour = s.prepare_zone_fill(view(&s).target, false).unwrap();
    assert!(pour.step(1) && pour.take_result().unwrap().is_some());
    let mut preparing = s.reference_check_job(&params).unwrap().into_zone_worker().unwrap();
    while !matches!(preparing.advance(&s).unwrap(), ZoneWorkerDispatch::Island(_)) {}
    preparing.cancellation().store(true, Ordering::Release);
    assert!(matches!(preparing.advance(&s), Err(ZoneWorkerError::Canceled)));
    assert!(preparing.into_host().is_err());
    let (_, manifest, chunks) = pack(s.reference_check_job(&params).unwrap(), &s);
    assert_eq!(evaluate_zone_worker(&manifest.unwrap(), &chunks, &AtomicBool::new(true)).unwrap_err(), ZoneWorkerError::Canceled);
}

/// Both budget edges are exact. Malformed request records are rejected before any proof.
#[test]
fn checked_wire_limits_and_structural_decode() {
    let (mut s, layers, nets) = fixture();
    add_stock(&mut s);
    add_zone(&mut s, layers[0], nets[0]);
    let mut pour = s.prepare_zone_fill(view(&s).target, false).unwrap();
    assert!(pour.step(1) && pour.take_result().unwrap().is_some());
    let params = manual(&s, json!({"above":{"layer":layers[0],"net":nets[0]}}));
    let (_, manifest, chunks) = pack(s.reference_check_job(&params).unwrap(), &s);
    let manifest = manifest.unwrap();
    let canceled = AtomicBool::new(false);
    let evaluate = |manifest: &[u8], chunks: &[Vec<u8>]| evaluate_zone_worker(manifest, chunks, &canceled);
    assert_eq!(chunks.len(), 1);
    assert!(evaluate(&manifest, &chunks).is_ok());
    let (_, _, foreign_chunks) = pack(s.reference_check_job(&params).unwrap(), &s);
    assert_eq!(evaluate(&manifest, &foreign_chunks).unwrap_err(), ZoneWorkerError::Invalid);
    for offset in [0, 16, 50, ISLAND_HEADER] {
        let mut bad = chunks.clone();
        bad[0][offset] = 255;
        assert_eq!(evaluate(&manifest, &bad).unwrap_err(), ZoneWorkerError::Invalid);
    }
    assert_eq!(evaluate(&manifest, &[]).unwrap_err(), ZoneWorkerError::Invalid);
    let mut padded = manifest.clone();
    padded.resize(MAX_MANIFEST_BYTES, b' ');
    assert!(evaluate(&padded, &chunks).is_ok());
    padded.push(b' ');
    assert_eq!(evaluate(&padded, &chunks).unwrap_err(), ZoneWorkerError::Limit);
    let mut padded = chunks.clone();
    padded[0].resize(MAX_CHUNK_BYTES, b' ');
    assert!(evaluate(&manifest, &padded).is_ok());
    padded[0].push(b' ');
    assert_eq!(evaluate(&manifest, &padded).unwrap_err(), ZoneWorkerError::Limit);
    assert_eq!(evaluate(&manifest, &vec![Vec::new(); MAX_ISLANDS + 1]).unwrap_err(), ZoneWorkerError::Limit);
    let mut response = evaluate(&manifest, &chunks).unwrap().encode().unwrap();
    response.resize(MAX_REPORT_BYTES, b' ');
    assert!(ZoneWorkerReport::decode(&response).is_ok());
    response.push(b' ');
    assert_eq!(ZoneWorkerReport::decode(&response).unwrap_err(), ZoneWorkerError::Limit);
    let mut budget = SizeBudget::default();
    for _ in 0..MAX_ISLAND_BYTES / MAX_CHUNK_BYTES {
        budget.charge(MAX_CHUNK_BYTES).unwrap();
    }
    assert_eq!(budget.bytes, MAX_ISLAND_BYTES);
    assert_eq!(budget.charge(1), Err(ZoneWorkerError::Limit));
    let mut budget = SizeBudget::default();
    for _ in 0..MAX_ISLANDS {
        budget.charge(ISLAND_HEADER).unwrap();
    }
    assert_eq!(budget.charge(ISLAND_HEADER), Err(ZoneWorkerError::Limit));

    // The producer refuses before buffering more than the exact cap.
    let mut writer = BoundedWriter::new(MAX_CHUNK_BYTES);
    writer.write_all(&vec![0; MAX_CHUNK_BYTES]).unwrap();
    assert!(writer.write_all(&[0]).is_err());
    assert_eq!(writer.error(), ZoneWorkerError::Limit);
    assert_eq!(writer.bytes.len(), MAX_CHUNK_BYTES);
}

/// Far candidates count against the same scan bound; preserve original component IDs without
/// renumbering after filtering the other layer. Deliberately no project or fill graph is decoded.
#[test]
fn scan_order_and_provenance_survive_wire() {
    let (s, layers, nets) = fixture();
    let track = view(&s).tracks()[0].clone();
    let zone = Uuid::from_u128(17);
    let near = Regions::polygon(&[[-1_000_000, -1_000_000], [5_000_000, -1_000_000], [5_000_000, 1_000_000], [-1_000_000, 1_000_000]]).unwrap();
    let far = Regions::circle([9_000_000, 0], 1_000_000).unwrap();
    let make = |region| coverage::ZoneIsland {
        zone,
        net: nets[0],
        component: Some(IslandComponent::Floating(247)),
        material: coverage::IslandMaterial::Profile(region),
    };
    let inspect = |islands: Vec<coverage::ZoneIsland<'_>>| {
        let manifest = Manifest {
            version: VERSION,
            nonce: layers[1],
            track: track.clone(),
            rows: vec![RowSpec::Retained { net: nets[0], islands: islands.len() }],
        };
        let chunks: Vec<_> = islands
            .iter()
            .enumerate()
            .map(|(i, island)| {
                let mut record = *island;
                if let coverage::IslandMaterial::Profile(region) = record.material
                    && let Some(bounds) = region.bounded_outer_bounds_nm(OUTER_SCAN_LIMIT).filter(|b| wire_outside(*b, track_envelope(&track)))
                {
                    record.material = coverage::IslandMaterial::OutsideProjection(bounds);
                    record.component = None;
                }
                encode_island(record, manifest.nonce, i, MAX_CHUNK_BYTES).unwrap()
            })
            .collect();
        let calculated = evaluate_zone_worker(&encode_bounded(&manifest, MAX_MANIFEST_BYTES).unwrap(), &chunks, &AtomicBool::new(false)).unwrap();
        let native = coverage::analyze_islands(islands.into_iter(), &track, nets[0], None).unwrap();
        assert_eq!(calculated.rows[0].result.as_ref().unwrap(), &native);
        native
    };
    let covered = inspect(std::iter::once(make(&near)).chain(std::iter::repeat_n(make(&far), 4_096)).collect());
    assert_eq!(covered.state, coverage::State::Covered);
    assert!(covered.evidence_truncated);
    assert_eq!(covered.matching[0].component, IslandComponent::Floating(247));
    let incomplete = inspect(std::iter::repeat_n(make(&far), 4_096).chain(std::iter::once(make(&near))).collect());
    assert_eq!(incomplete.state, coverage::State::Incomplete);
    let foreign = coverage::ZoneIsland { net: nets[1], ..make(&far) };
    let no_fill = inspect(vec![foreign; 4_096]);
    assert_eq!(no_fill.state, coverage::State::Uncovered);
    assert!(!no_fill.evidence_truncated);
    assert_eq!(no_fill.findings[1].kind, coverage::FindingKind::NoZoneFill);
    let limited = inspect(vec![foreign; 4_097]);
    assert_eq!(limited.state, coverage::State::Uncovered);
    assert!(limited.evidence_truncated);
    assert_eq!(limited.findings.len(), 1);
}

/// A compact record is ordered but cannot stand in for candidate geometry or witness provenance.
#[test]
fn compact_island_requires_checked_separation_and_exact_wire_shape() {
    let (s, layers, nets) = fixture();
    let track = view(&s).tracks()[0].clone();
    let projected = track_envelope(&track);
    let marker = |distance| coverage::ZoneIsland {
        zone: layers[0],
        net: nets[0],
        component: None,
        material: coverage::IslandMaterial::OutsideProjection([projected[2] + distance, 0., projected[2] + 100., 1.]),
    };
    let nonce = layers[1];
    let encode = |record| encode_island(record, nonce, 0, MAX_CHUNK_BYTES).unwrap();
    let valid = encode(marker(80.));
    let decode = |bytes: &[u8]| decode_island(bytes, nonce, 0, projected);
    assert_eq!(valid.len(), ISLAND_HEADER + 32);
    assert!(decode(&valid).is_ok());
    for bad in [encode(marker(50.)), encode(marker(f64::NAN)), valid[..valid.len() - 1].to_vec(), [valid.clone(), vec![0]].concat()] {
        assert!(matches!(decode(&bad), Err(ZoneWorkerError::Invalid)));
    }
    assert!(matches!(decode_island(&valid, nonce, 1, projected), Err(ZoneWorkerError::Invalid)));
    assert!(matches!(decode_island(&valid, layers[2], 0, projected), Err(ZoneWorkerError::Invalid)));
    let manifest = Manifest { version: VERSION - 1, nonce, track, rows: vec![RowSpec::Retained { net: nets[0], islands: 1 }] };
    let bytes = encode_bounded(&manifest, MAX_MANIFEST_BYTES).unwrap();
    assert_eq!(evaluate_zone_worker(&bytes, &[valid], &AtomicBool::new(false)).unwrap_err(), ZoneWorkerError::Invalid);
}
