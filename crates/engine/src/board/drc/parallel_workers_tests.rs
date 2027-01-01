#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL,
    board::{
        setup::{LayerPurpose, Side},
        update::INITIALIZE_BASELINE,
    },
    persistence::encode_documents,
};
use serde_json::json;
use std::sync::Arc;

const MM: i64 = 1_000_000;

/// Applies a fixture command, adding the current revision to object parameters for the guarded edit.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    if let Some(object) = params.as_object_mut() {
        object.insert("expected_revision".into(), json!(session.revision()));
    }
    session.apply(command, &params).unwrap();
}

/// Build a synthetic multi-feature board through shared engine commands that exceeds every
/// parallel phase threshold (islands, clearance, ratsnest, outline, courtyards) and includes
/// real violations across multiple kinds.
fn parallel_fixture() -> Session {
    parallel_fixture_with_pins(&["1", "2"])
}

/// Connecting only pin 2 leaves pin 1 available as an auxiliary jumper land.
fn parallel_fixture_with_pins(pins: &[&str]) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "parallel-drc-fixture", "create_board": true})).unwrap();
    let sheet = session.project().unwrap().sheet_target();

    let mut symbols = Vec::with_capacity(130);
    for i in 0..130_i64 {
        apply(
            &mut session,
            PLACE_SYMBOL,
            json!({
                "sheet": sheet.id(),
                "definition": "resistor",
                "x_nm": (i % 26) * 12_700_000,
                "y_nm": (i / 26) * 12_700_000,
            }),
        );
        let symbol = session.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().id();
        // Deliberately overlap footprints 0 and 1 so courtyard overlap is exercised.
        let (fx, fy) = if i == 1 { (0, 0) } else { ((i % 26) * 3 * MM, (i / 26) * 3 * MM) };
        apply(
            &mut session,
            PLACE_FOOTPRINT,
            json!({
                "sheet": sheet.id(),
                "symbol": symbol,
                "definition": "resistor-0402",
                "mapping": {"1": "1", "2": "2"},
                "x_nm": fx,
                "y_nm": fy,
            }),
        );
        symbols.push(symbol);
    }

    // 65 pairs per connected pin, enough for parallel ratsnest even with one pin.
    for [a, b] in symbols.as_chunks::<2>().0 {
        for &terminal in pins {
            apply(
                &mut session,
                CONNECT_PINS,
                json!({
                    "sheet": sheet.id(),
                    "from": {"symbol": a, "terminal": terminal},
                    "to": {"symbol": b, "terminal": terminal},
                }),
            );
        }
    }

    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2, "resolve_existing_footprints": true}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));

    let board = session.project().unwrap().board_target().unwrap();
    let layers = session.project().unwrap().board_view(board).unwrap().layers();
    let outline_layer = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let front = layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
    let back = layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Back)).unwrap().id;

    // Outline encloses most copper; tracks placed past x = 160 mm trigger OutsideBoard/EdgeClearance.
    apply(
        &mut session,
        ADD_DRAWING,
        json!({
            "board": board.board,
            "layer": outline_layer,
            "points": [
                Point { x_nm: -5 * MM, y_nm: -5 * MM },
                Point { x_nm: 160 * MM, y_nm: -5 * MM },
                Point { x_nm: 160 * MM, y_nm: 90 * MM },
                Point { x_nm: -5 * MM, y_nm: 90 * MM },
            ],
            "closed": true,
        }),
    );

    // 24 columns x 48 segments = 1,152 tracks, plus 264 vias across the 22 other columns.
    // Via-free columns 0 and 1 are both on front copper: 300 um pitch, 100 um gap,
    // no physical contact or same-island exemption. Column 23 lies outside the outline.
    for column in 0..24_i64 {
        let x = match column {
            0 => 90 * MM,
            1 => 90 * MM + 300_000,
            23 => 165 * MM,
            _ => 90 * MM + column * 2 * MM,
        };
        let width_nm = if column == 2 { 100_000 } else { 200_000 };
        let points: Vec<_> = (0..49_i64).map(|v| Point { x_nm: x, y_nm: v * MM }).collect();
        let changes: Vec<_> = if column < 2 {
            Vec::new()
        } else {
            (1..=12_usize).map(|step| json!({"at": step * 4, "layer": if step.is_multiple_of(2) { front } else { back }})).collect()
        };
        apply(
            &mut session,
            ADD_TRACKS,
            json!({
                "board": board.board,
                "layer": front,
                "width_nm": width_nm,
                "points": points,
                "layer_changes": changes,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
            }),
        );
    }

    session
}

/// Parallel DRC, copper island construction and ratsnest must match single-threaded execution
/// byte-for-byte across worker counts while leaving the session snapshot and undo untouched.
#[test]
fn parallel_drc_and_connectivity_match_single_thread_byte_for_byte() {
    let session = parallel_fixture();
    let before = session.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let before_revision = session.revision();
    let board = before.board_target().unwrap();
    let view = before.board_view(board).unwrap();
    let params = json!({"board": board.board});

    let report_1 = session.check_design_with_workers(&params, 1).unwrap();
    let json_1 = serde_json::to_string(&report_1).unwrap();
    let copper_1 = view.copper_with_workers(1).unwrap();
    let ratsnest_1 = view.ratsnest_with_workers(1).unwrap();

    // Verify multiple violation kinds are actually present so the comparison is non-trivial.
    let counts = report_1["counts"].as_object().unwrap();
    assert!(counts.get("clearance").and_then(Value::as_u64).unwrap_or(0) > 0);
    let facing = [90 * MM, 90 * MM + 300_000].map(|x| view.tracks().iter().find(|track| track.start.x_nm == x && track.start.y_nm == 0).unwrap().id);
    assert_ne!(copper_1.tracks[&facing[0]], copper_1.tracks[&facing[1]]);
    let expected = facing.map(|id| Value::String(id.to_string()));
    assert!(
        report_1["violations"].as_array().unwrap().iter().any(|violation| {
            violation["kind"] == "clearance"
                && violation["items"].as_array().is_some_and(|items| items.len() == 2 && expected.iter().all(|item| items.contains(item)))
        }),
        "missing clearance finding between the intentionally separated front tracks"
    );
    assert!(counts.get("track_width").and_then(Value::as_u64).unwrap_or(0) > 0);
    assert!(counts.get("unconnected").and_then(Value::as_u64).unwrap_or(0) > 0);
    assert!(counts.get("outside_board").and_then(Value::as_u64).unwrap_or(0) > 0);
    assert!(counts.get("courtyard_overlap").and_then(Value::as_u64).unwrap_or(0) > 0);

    for workers in [2, 4, 8] {
        let report_n = session.check_design_with_workers(&params, workers).unwrap();
        let json_n = serde_json::to_string(&report_n).unwrap();
        assert_eq!(json_n, json_1, "DRC JSON diverged for workers={workers}");
        assert_eq!(view.copper_with_workers(workers).unwrap(), copper_1, "copper islands diverged for workers={workers}");
        assert_eq!(view.ratsnest_with_workers(workers).unwrap(), ratsnest_1, "ratsnest diverged for workers={workers}");
    }

    // Read-only invariant: snapshot identity, archive bytes and undo revision stay untouched.
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(before_revision, session.revision());
    assert_eq!(before_bytes, encode_documents(session.snapshot().unwrap()).unwrap());
}

/// Both chunks must resolve accepted jumper groups against the complete baseline.
#[test]
fn parallel_ratsnest_matches_serial_with_accepted_jumpers() {
    let session = parallel_fixture_with_pins(&["2"]);
    let mut project = session.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let key = board.footprints[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.jumper_groups = vec![crate::board::pad_groups::Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let groups = crate::board::pad_groups::accepted_jumpers(view);
    assert_eq!(groups.values().map(Vec::len).sum::<usize>(), 130);
    let serial = view.ratsnest_with_workers(1).unwrap();
    assert_eq!(serial.net_count, 65);
    assert_eq!(view.ratsnest_with_workers(usize::MAX).unwrap(), serial);
}

/// When total findings exceed `MAX_LISTED`, worker-local bounded retention and merging must
/// preserve exact totals, per-kind counts and the canonical first page byte-for-byte.
#[test]
fn parallel_drc_high_violation_count_preserves_canonical_cap() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "parallel-cap-fixture", "create_board": true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2}));
    let board = session.project().unwrap().board_target().unwrap();
    let layers = session.project().unwrap().board_view(board).unwrap().layers();
    let outline_layer = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let front = layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;

    apply(
        &mut session,
        ADD_DRAWING,
        json!({
            "board": board.board,
            "layer": outline_layer,
            "points": [
                Point { x_nm: -5 * MM, y_nm: -5 * MM },
                Point { x_nm: 100 * MM, y_nm: -5 * MM },
                Point { x_nm: 100 * MM, y_nm: 100 * MM },
                Point { x_nm: -5 * MM, y_nm: 100 * MM },
            ],
            "closed": true,
        }),
    );

    // 16 columns of 64 segments (1,024 tracks), spaced 250 um apart (50 um gap < 200 um clearance).
    // Adjacent pairs across 15 column gaps exceed MAX_LISTED (1,000) clearance violations.
    for column in 0..16_i64 {
        let x = MM + column * 250_000;
        let points: Vec<_> = (0..65_i64).map(|v| Point { x_nm: x, y_nm: MM + v * 500_000 }).collect();
        apply(
            &mut session,
            ADD_TRACKS,
            json!({
                "board": board.board,
                "layer": front,
                "width_nm": 200_000,
                "points": points,
            }),
        );
    }

    let params = json!({"board": board.board});
    let report_1 = session.check_design_with_workers(&params, 1).unwrap();
    let report_8 = session.check_design_with_workers(&params, 8).unwrap();
    assert!(report_1["total"].as_u64().unwrap() as usize > MAX_LISTED);
    assert_eq!(report_1["violations"].as_array().unwrap().len(), MAX_LISTED);
    assert_eq!(serde_json::to_string(&report_8).unwrap(), serde_json::to_string(&report_1).unwrap());

    // A small page discards most worker-local keys. Its cursor still needs the original
    // discovery ordinal, not the position within a worker's sorted retained findings.
    let small = json!({"board": board.board, "limit": 7});
    let serial = session.check_design_with_workers(&small, 1).unwrap();
    let parallel = session.check_design_with_workers(&small, 8).unwrap();
    assert!(serial["next"].is_string());
    assert_eq!(parallel["next"], serial["next"]);
}

/// Parallel synchronous DRC must agree byte-for-byte with the resumable `CheckJob`.
#[test]
fn parallel_drc_agrees_with_resumable_job() {
    let session = parallel_fixture();
    let board = session.project().unwrap().board_target().unwrap();
    let params = json!({"board": board.board});
    let parallel = session.check_design_with_workers(&params, 8).unwrap();
    let mut job = session.design_check_job(&params).unwrap();
    while !job.step(1024) {}
    let resumable = json!(job.take_report().unwrap());
    assert_eq!(serde_json::to_string(&parallel).unwrap(), serde_json::to_string(&resumable).unwrap());
}

/// Parallel synchronous DRC must honor board waivers identically to single-thread DRC.
#[test]
fn parallel_drc_respects_board_waivers() {
    let mut session = parallel_fixture();
    let board = session.project().unwrap().board_target().unwrap();
    let params = json!({"board": board.board});
    let before = session.check_design_with_workers(&params, 1).unwrap();
    let finding = before["violations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["kind"] == "clearance")
        .expect("parallel fixture has at least one clearance finding")
        .clone();
    apply(&mut session, super::waivers::WAIVE_FINDING, json!({"board": board.board, "finding": finding, "reason": "reviewed"}));
    let serial = session.check_design_with_workers(&params, 1).unwrap();
    let parallel = session.check_design_with_workers(&params, 8).unwrap();
    assert_eq!(serial["waived"].as_array().unwrap().len(), 1);
    assert_eq!(serde_json::to_string(&parallel).unwrap(), serde_json::to_string(&serial).unwrap());
}

/// Matching-group preparation during synchronous DRC must honor the caller's worker ceiling,
/// including the secondary `BoardCopper` geometry build, and match multi-worker output.
#[test]
fn parallel_drc_matching_groups_respect_worker_ceiling() {
    let mut session = crate::board::matching_groups::report::tests::report_board();
    let board = session.project().unwrap().board_target().unwrap();
    let front = session
        .project()
        .unwrap()
        .board_view(board)
        .unwrap()
        .layers()
        .iter()
        .find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front))
        .unwrap()
        .id;

    // Add 576 straight tracks (16 columns x 36 segments) away from the matching-group nets
    // so both geometry builds exceed the 512-item parallel island threshold.
    for column in 0..16_i64 {
        let x = 100 * MM + column * 2 * MM;
        let points: Vec<_> = (0..37_i64).map(|step| Point { x_nm: x, y_nm: step * MM }).collect();
        apply(
            &mut session,
            ADD_TRACKS,
            json!({
                "board": board.board,
                "layer": front,
                "width_nm": 200_000,
                "points": points,
            }),
        );
    }

    assert!(session.project().unwrap().board_view(board).unwrap().tracks().len() >= 512);
    let params = json!({"board": board.board});

    let (report_1, requests_1) = crate::board::clearance::capture_geometry_worker_requests(|| session.check_design_with_workers(&params, 1).unwrap());
    assert_eq!(requests_1, vec![1, 1], "1-worker DRC must pass workers=1 to both geometry builds");
    let counts = report_1["counts"].as_object().unwrap();
    assert!(counts.get("matching_group_length").and_then(Value::as_u64).unwrap_or(0) > 0);
    assert!(counts.get("matching_group_pair_skew").and_then(Value::as_u64).unwrap_or(0) > 0);
    assert!(counts.get("matching_group_unchecked").and_then(Value::as_u64).unwrap_or(0) > 0);

    let (report_4, requests_4) = crate::board::clearance::capture_geometry_worker_requests(|| session.check_design_with_workers(&params, 4).unwrap());
    assert_eq!(requests_4, vec![4, 4], "4-worker DRC must pass workers=4 to both geometry builds");
    assert_eq!(serde_json::to_string(&report_4).unwrap(), serde_json::to_string(&report_1).unwrap());
}

/// Review filters must select the same findings, page and board-wide outcome for every worker
/// count, including net membership shared with worker buffers, and agree with the resumable job.
#[test]
fn parallel_drc_applies_review_filters_like_serial() {
    let session = parallel_fixture();
    let board = session.project().unwrap().board_target().unwrap();
    // Wide enough to reach the connected pads nearest the outline, 5 mm away.
    let base = json!({"board": board.board, "edge_clearance_nm": 10 * MM});
    let with = |fields: Value| {
        let mut params = base.clone();
        params.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        params
    };
    let whole = session.check_design_with_workers(&base, 1).unwrap();
    let unrouted = session.check_design_with_workers(&with(json!({"kinds": ["unconnected"]})), 1).unwrap();
    let nets: BTreeSet<_> = unrouted["violations"].as_array().unwrap().iter().map(|v| v["nets"][0]["name"].as_str().unwrap().to_owned()).collect();
    assert!(nets.len() > 1);

    let by_net = with(json!({"kinds": ["edge_clearance"], "nets": nets}));
    let matched = session.check_design_with_workers(&by_net, 1).unwrap()["total"].as_u64().unwrap();
    assert!(matched > 0 && matched < whole["counts"]["edge_clearance"].as_u64().unwrap(), "{matched} edge findings on the connected nets");

    for params in [
        by_net.clone(),
        with(json!({"kinds": ["edge_clearance"], "nets": nets, "limit": 3})),
        with(json!({"kinds": ["clearance", "courtyard_overlap", "outside_board"]})),
        with(json!({"kinds": ["clearance"], "limit": 5})),
        with(json!({"severities": ["warning"]})),
        with(json!({"nets": []})),
    ] {
        let serial = session.check_design_with_workers(&params, 1).unwrap();
        assert_eq!(serial["overall"]["counts"], whole["counts"]);
        for workers in [2, 8] {
            let parallel = session.check_design_with_workers(&params, workers).unwrap();
            assert_eq!(serde_json::to_string(&parallel).unwrap(), serde_json::to_string(&serial).unwrap(), "workers={workers} {params}");
        }
        let mut job = session.design_check_job(&params).unwrap();
        while !job.step(1024) {}
        assert_eq!(json!(job.take_report().unwrap()), serial, "{params}");
    }
}

/// Merging worker-local `Findings` buffers must preserve exact counts, totals, canonical retained
/// pages and pre-metadata fingerprints identically to serial `Findings::push`, including under
/// page eviction, after findings of another kind and with a review filter.
#[test]
fn findings_merge_matches_serial_push_and_fingerprint_under_eviction() {
    let make = |kind: Kind, origin: Origin, x_nm: i64, item: &str| Violation {
        origin,
        kind,
        message: format!("gap at {x_nm}"),
        at: Point { x_nm, y_nm: 0 },
        items: vec![item.into()],
        clearance: None,
        nets: Vec::new(),
        measure: Some(Measure { value: 100_000, limit: 200_000, gap_limit: None, layer: None, crosses: false }),
    };
    // Ordinals count one kind only, so the earlier track width findings must not shift the
    // worker's clearance ordinals. "tie" has equal keys apart from the ordinal in both batches.
    let batch_a = [
        make(Kind::TrackWidth, Origin::Standard, 10, "t0"),
        make(Kind::TrackWidth, Origin::Standard, 20, "t1"),
        make(Kind::Clearance, Origin::Standard, 400, "a0"),
        make(Kind::Clearance, Origin::Class, 50, "tie"),
        make(Kind::Clearance, Origin::Pad(None), 300, "a2"),
    ];
    let batch_b = [
        make(Kind::Clearance, Origin::Pad(None), 100, "b0"),
        make(Kind::Clearance, Origin::Standard, 250, "b1"),
        make(Kind::Clearance, Origin::Class, 50, "tie"),
    ];
    let by_net = Filter { kinds: [Kind::Clearance].into(), nets: ["N1".to_owned()].into(), ..Filter::default() };
    for (filter, total) in [(None, 8), (Some(by_net), 4)] {
        for limit in [2, 5] {
            let page = Page { offset: 0, after: None, limit, fingerprint: None };
            let start = || Findings {
                filter: filter.clone(),
                net_items: Arc::new(["a0", "tie", "b0"].map(str::to_owned).into()),
                ..Findings::new(page.clone())
            };
            let mut serial = start();
            batch_a.iter().chain(&batch_b).cloned().for_each(|violation| serial.push(violation));

            let mut merged = start();
            batch_a.iter().cloned().for_each(|violation| merged.push(violation));
            let mut worker = merged.worker();
            batch_b.iter().cloned().for_each(|violation| worker.push(violation));
            merged.merge(worker);

            assert_eq!(serial.total, total);
            assert_eq!(merged.total, serial.total);
            assert_eq!(merged.counts, serial.counts);
            assert_eq!(merged.overall_counts, serial.overall_counts);
            assert_eq!(merged.fingerprint, serial.fingerprint);
            assert_eq!(merged.listed, serial.listed);
        }
    }

    let mut standard = Fingerprint::default();
    standard.add(&make(Kind::Clearance, Origin::Standard, 400, "a0"));
    let mut class_origin = Fingerprint::default();
    class_origin.add(&make(Kind::Clearance, Origin::Class, 400, "a0"));
    assert_eq!(standard, class_origin);
}
