use super::*;
use crate::{CONNECT_PINS, PLACE_RESISTOR, Session};
use serde_json::json;
use std::sync::Arc;

/// Author a connected three-component design through the shared production commands.
pub(crate) fn fixture() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..3 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    for (index, (symbol, component)) in symbols.iter().enumerate() {
        let definition = super::super::definition::basic_components("resistor-0402").unwrap();
        session
            .apply(
                super::super::assignment::ASSIGN_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"2","2":"1"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                super::super::assignment::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"x_nm":(2-index) as i64 * 8_000_000,"y_nm":2_000_000,
                "expected_revision":session.revision()}),
            )
            .unwrap();
        if index > 0 {
            session
                .apply(
                    CONNECT_PINS,
                    &json!({"from":{"symbol":symbols[0].0,"terminal":"1"},
                "to":{"symbol":symbol,"terminal":"1"},"expected_revision":session.revision()}),
                )
                .unwrap();
        }
    }
    let project = session.project().unwrap();
    let at = project.terminal_position(project.symbols[0].terminals()[0]).unwrap();
    session
        .apply(
            crate::net_labels::ADD,
            &json!({"name":"ACCEPTED","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()}),
        )
        .unwrap();
    session
}

/// Resolve one addressed view without ever selecting a board by display name or list position.
fn ratsnest(project: &crate::Project) -> Ratsnest {
    project.board_view(project.board_target().unwrap()).unwrap().ratsnest().unwrap()
}

/// No provisional schematic connection leaks onto an unaccepted board; accepted mappings
/// resolve real rotated world coordinates and form a deterministic N-1 spatial chain.
#[test]
fn accepted_geometry_is_board_qualified_deterministic_and_mapping_aware() {
    let mut session = fixture();
    let board = session.project().unwrap().board_target().unwrap();
    assert_eq!(session.project().unwrap().board_view(board).unwrap().ratsnest().unwrap_err(), "board has no accepted connectivity");
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let project = session.project().unwrap();
    let mut foreign = project.board_view(board).unwrap();
    foreign.target.board = uuid::Uuid::from_u128(99);
    assert!(!foreign.has_accepted_connectivity());
    assert_eq!(foreign.ratsnest().unwrap_err(), "board has no accepted connectivity");
    let original = ratsnest(project);
    assert_eq!(original, ratsnest(project));
    assert_eq!((original.net_count, original.terminal_count, original.lines.len()), (1, 3, 2));
    assert!(original.missing.is_empty());
    for line in &original.lines {
        assert!(line.from.position.x_nm <= line.to.position.x_nm);
        for endpoint in [&line.from, &line.to] {
            assert_eq!(endpoint.terminal.board, board);
            assert_eq!(endpoint.pad.inspect()["board"], json!(board.board));
            assert_eq!(endpoint.pad.inspect()["pad"], "2");
            assert_eq!(project.board.pad_position(endpoint.pad), Some(endpoint.position));
        }
    }
    let mut moved = project.clone();
    let footprint = &mut Arc::make_mut(&mut moved.board).footprints[0];
    footprint.x_nm = 30_000_000;
    footprint.y_nm = -4_000_000;
    footprint.rotation = 90;
    let geometry = ratsnest(&moved);
    assert_ne!(geometry.lines, original.lines);
    assert_eq!(geometry.source, original.source);
    for line in &geometry.lines {
        for endpoint in [&line.from, &line.to] {
            assert_eq!(moved.board.pad_position(endpoint.pad), Some(endpoint.position));
        }
    }
    assert_eq!(ratsnest(project), original);
}

/// Proposed splits and renames leave accepted membership intact, and deleting the source
/// preserves the retained footprint endpoint until the board update accepts removal.
#[test]
fn proposed_connections_names_and_removals_cannot_rewire_accepted_airwires() {
    let mut session = fixture();
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let before = ratsnest(session.project().unwrap());
    let label = session.project().unwrap().net_labels()[0].clone();
    session.apply(crate::net_labels::SET, &json!({"id":label.object_id(),"name":"PROPOSED","style":"global","x_nm":label.at.x_nm,"y_nm":label.at.y_nm,"expected_revision":session.revision()})).unwrap();
    assert_eq!(ratsnest(session.project().unwrap()), before);
    let wire = session.project().unwrap().wires()[0].id();
    session.apply(crate::DELETE_WIRE, &json!({"wire":wire,"expected_revision":session.revision()})).unwrap();
    assert_eq!(ratsnest(session.project().unwrap()), before);
    let symbol = session.project().unwrap().symbols[0].id();
    session
        .apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":"R99","value":"22k","expected_revision":session.revision()}))
        .unwrap();
    assert_eq!(ratsnest(session.project().unwrap()), before);
    session.apply(crate::DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":session.revision()})).unwrap();
    assert_eq!(ratsnest(session.project().unwrap()), before);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(ratsnest(session.project().unwrap()), before);
    let project = session.project().unwrap();
    let mut next = project.clone();
    let mut proposed = project.board.baseline.as_deref().unwrap().clone();
    proposed.nets[0].terminals.pop();
    Arc::make_mut(&mut next.board).baseline = Some(Arc::new(proposed));
    assert_eq!(ratsnest(&next).lines.len(), 1);
}

/// Missing placement, mapping and physical pad geometry report their terminal addresses
/// separately; no line endpoint is fabricated at the footprint origin or board origin.
#[test]
fn unavailable_accepted_endpoints_are_explicit_without_bogus_coordinates() {
    let mut session = fixture();
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let project = session.project().unwrap();
    for reason in [MissingReason::Unplaced, MissingReason::MissingMapping, MissingReason::MissingPad] {
        let mut changed = project.clone();
        let board = Arc::make_mut(&mut changed.board);
        let component = board.footprints[0].component;
        match reason {
            MissingReason::Unplaced => {
                board.by_component.remove(&component);
            }
            MissingReason::MissingMapping => {
                board.footprints[0].mapping.as_mut().unwrap().remove("1");
            }
            MissingReason::MissingPad => {
                board.footprints[0].mapping.as_mut().unwrap().insert("1".into(), "999".into());
            }
        }
        let result = ratsnest(&changed);
        assert_eq!(result.lines.len(), 1);
        assert_eq!(
            result.missing,
            vec![MissingEndpoint { terminal: TerminalAddress { board: result.board, component, terminal: "1".into() }, reason }]
        );
        assert!(result.lines.iter().all(|line| line.from.terminal.component != component && line.to.terminal.component != component));
    }
}

/// Disjoint-set island merging preserves the exact chain edges and order when copper
/// islands interleave with sparse untracked endpoints, in both sync and cooperative paths.
#[test]
fn interleaved_copper_islands_merge_transitively_in_endpoint_order() {
    let mut session = fixture();
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let project = session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let full = view.ratsnest().unwrap();
    assert_eq!(full.lines.len(), 2);
    let mut copper = super::super::track::Copper::default();
    for end in [&full.lines[0].from, &full.lines[1].to] {
        copper.pads.insert((end.footprint.clone(), end.pad.number.as_str().to_owned()), 0);
    }
    let sync_result = view.ratsnest_with_copper(&copper).unwrap();
    let mut work = std::pin::pin!(view.build_ratsnest::<true>(&copper, None));
    let mut context = Context::from_waker(Waker::noop());
    let coop_result = loop {
        if let Poll::Ready(result) = work.as_mut().poll(&mut context) {
            break result.unwrap();
        }
    };
    assert_eq!(sync_result.lines.len(), 1);
    assert_eq!(sync_result.lines[0].from, full.lines[0].from);
    assert_eq!(sync_result.lines[0].to, full.lines[0].to);
    assert_eq!(coop_result, sync_result);
}

/// Build an accepted 5-pad cross net (center at (0,0), arms 10 mm N/S/E/W on resistor pad 2)
/// with default board setup so tracks and copper islands can be routed across it.
fn five_pad_cross_fixture() -> (Session, uuid::Uuid) {
    cross_with_bridge(false)
}

/// Build the 5-pad cross net fixture on Front copper; when `bridge` is `true`, also place a sixth
/// resistor at `(0, 5 mm)` whose pad supplies a stationary copper land without adding its pad to
/// the accepted cross net's terminals.
fn cross_with_bridge(bridge: bool) -> (Session, uuid::Uuid) {
    let cross = vec![(0, 0), (0, 10_000_000), (0, -10_000_000), (-10_000_000, 0), (10_000_000, 0)];
    resistor_net(cross, bridge.then_some((0, 5_000_000)))
}

/// Connect pad 2 at each requested center, leaving the optional extra resistor off the net.
fn resistor_net(mut offsets: Vec<(i64, i64)>, bridge: Option<(i64, i64)>) -> (Session, uuid::Uuid) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session
        .apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    let front = session
        .project()
        .unwrap()
        .board_view(session.project().unwrap().board_target().unwrap())
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == super::super::setup::LayerPurpose::Copper && layer.side == Some(super::super::setup::Side::Front))
        .unwrap()
        .id;
    let connected = offsets.len();
    offsets.extend(bridge);
    for index in 0..offsets.len() {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index as i64 * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = super::super::definition::basic_components("resistor-0402").unwrap();
    // Offsets refer to the pad center, not the footprint origin.
    let pad2_x_offset = definition.pads.iter().find(|p| p.number.as_str() == "2").unwrap().center.x_nm;
    for (index, ((symbol, component), (x_nm, y_nm))) in symbols.iter().zip(offsets).enumerate() {
        session
            .apply(
                super::super::assignment::ASSIGN_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"2","2":"1"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                super::super::assignment::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"x_nm":x_nm - pad2_x_offset,"y_nm":y_nm,
                "expected_revision":session.revision()}),
            )
            .unwrap();
        if (1..connected).contains(&index) {
            session.apply(CONNECT_PINS, &json!({"from":{"symbol":symbols[0].0,"terminal":"1"},"to":{"symbol":symbol,"terminal":"1"},"expected_revision":session.revision()})).unwrap();
        }
    }
    let project = session.project().unwrap();
    let at = project.terminal_position(project.symbols[0].terminals()[0]).unwrap();
    session
        .apply(crate::net_labels::ADD, &json!({"name":"CROSS","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    (session, front)
}

fn total_length_nm(lines: &[Airwire]) -> f64 {
    lines
        .iter()
        .map(|line| {
            let dx = (line.to.position.x_nm - line.from.position.x_nm) as f64;
            let dy = (line.to.position.y_nm - line.from.position.y_nm) as f64;
            dx.hypot(dy)
        })
        .sum()
}

/// A 5-pad cross net produces 4 star airwires matching the exact Euclidean minimum spanning tree
/// length (40 mm, within 1 um; not the ~48.28 mm spatial chain). Routing one link leaves 3,
/// routing all leaves 0, and sync matches cooperative identically.
#[test]
fn five_pad_cross_mst_length_and_routed_island_reduction() {
    let (mut session, front) = five_pad_cross_fixture();
    {
        let project = session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let full = view.ratsnest().unwrap();
        assert_eq!(full.lines.len(), 4);
        let len = total_length_nm(&full.lines);
        assert!((len - 40_000_000.0).abs() <= 1_000.0, "expected 40 mm MST within 1 um, got {len} nm: {:?}", full.lines);
        // Sync and cooperative paths must match bit-for-bit.
        let copper = view.copper().unwrap();
        let mut work = std::pin::pin!(view.build_ratsnest::<true>(&copper, None));
        let mut context = Context::from_waker(Waker::noop());
        let coop = loop {
            if let Poll::Ready(result) = work.as_mut().poll(&mut context) {
                break result.unwrap();
            }
        };
        assert_eq!(coop, full);
    }

    // Route one link (Center -> North): 3 airwires remain, total length 30 mm.
    session
        .apply(
            super::super::track::ADD_TRACKS,
            &json!({"layer":front,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":0,"y_nm":10_000_000}],
            "expected_revision":session.revision()}),
        )
        .unwrap();
    let after_one = ratsnest(session.project().unwrap());
    assert_eq!(after_one.lines.len(), 3);
    assert!((total_length_nm(&after_one.lines) - 30_000_000.0).abs() <= 1_000.0);

    // Route the remaining 3 links: 0 airwires remain.
    for target in [(0, -10_000_000), (-10_000_000, 0), (10_000_000, 0)] {
        session
            .apply(
                super::super::track::ADD_TRACKS,
                &json!({"layer":front,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":target.0,"y_nm":target.1}],
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    assert!(ratsnest(session.project().unwrap()).lines.is_empty());
}

/// Only the midpoint of the 4 mm fillet hits the second pad. The sharp legs and a
/// reduced radius miss it, even though all three drafts have the same vertices.
#[test]
fn rounded_route_joins_a_pad_only_on_the_arc() {
    let (session, front) = resistor_net(vec![(0, 0), (8_828_427, 1_171_573)], None);
    let project = session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let copper = view.copper().unwrap();
    let net = view.ratsnest().unwrap().lines[0].net;
    let start = Point { x_nm: 0, y_nm: 0 };
    let corner = Point { x_nm: 10_000_000, y_nm: 0 };
    let tip = Point { x_nm: 10_000_000, y_nm: 10_000_000 };
    let sharp = RoutePreview {
        segments: vec![(front, start, corner, 250_000), (front, corner, tip, 250_000)],
        arcs: Vec::new(),
        vias: Vec::new(),
        tip,
        tip_layer: Some(front),
    };
    let remaining = |route: &RoutePreview| view.ratsnest_live_for_net(&copper, net, route).unwrap().len();
    assert_eq!(remaining(&sharp), 1);
    let mut rounded = sharp.clone();
    rounded.round_corners(4_000_000, &[]);
    assert_eq!(remaining(&rounded), 0);
    let mut reduced = sharp;
    reduced.round_corners(4_000_000, &[(1, 1_000_000)]);
    assert_eq!(remaining(&reduced), 1);
}

/// Live routing preview recomputes the active net's MST as the route tip moves, merges islands
/// once the preview reaches another pad, and re-anchors airwires when the tip moves closer to
/// another unjoined pad.
#[test]
fn live_route_preview_rubber_bands_and_merges_islands() {
    let (session, front) = five_pad_cross_fixture();
    let project = session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let copper = view.copper().unwrap();
    let net = view.ratsnest().unwrap().lines[0].net;

    // 1. Mid-route halfway from Center (0,0) to North (0,10mm): North airwire rubber-bands from (0,5mm).
    let mid = view
        .ratsnest_live_for_net(
            &copper,
            net,
            &RoutePreview {
                segments: vec![(front, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 0, y_nm: 5_000_000 }, 250_000)],
                arcs: Vec::new(),
                vias: Vec::new(),
                tip: Point { x_nm: 0, y_nm: 5_000_000 },
                tip_layer: Some(front),
            },
        )
        .unwrap();
    assert_eq!(mid.len(), 4);
    assert!((total_length_nm(&mid) - 35_000_000.0).abs() <= 1_000.0, "expected 35 mm with mid-route tip: {mid:?}");

    // 2. Preview reaches North (0,10mm): Center and North merge live, leaving 3 airwires (30 mm).
    let joined = view
        .ratsnest_live_for_net(
            &copper,
            net,
            &RoutePreview {
                segments: vec![(front, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 0, y_nm: 10_000_000 }, 250_000)],
                arcs: Vec::new(),
                vias: Vec::new(),
                tip: Point { x_nm: 0, y_nm: 10_000_000 },
                tip_layer: Some(front),
            },
        )
        .unwrap();
    assert_eq!(joined.len(), 3);
    assert!((total_length_nm(&joined) - 30_000_000.0).abs() <= 1_000.0, "expected 30 mm after live join: {joined:?}");

    // 3. Route starting from North (0,10mm) toward East at (5mm,5mm): East airwire jumps from
    // Center (10 mm) to the closer route tip (7.07 mm), shrinking total MST length below 40 mm.
    let reanchored = view
        .ratsnest_live_for_net(
            &copper,
            net,
            &RoutePreview {
                segments: vec![(front, Point { x_nm: 0, y_nm: 10_000_000 }, Point { x_nm: 5_000_000, y_nm: 5_000_000 }, 250_000)],
                arcs: Vec::new(),
                vias: Vec::new(),
                tip: Point { x_nm: 5_000_000, y_nm: 5_000_000 },
                tip_layer: Some(front),
            },
        )
        .unwrap();
    assert_eq!(reanchored.len(), 4);
    let expected = 20_000_000.0 + 2.0 * (5_000_000.0_f64).hypot(5_000_000.0);
    assert!((total_length_nm(&reanchored) - expected).abs() <= 1_000.0, "expected {expected} nm, got {}", total_length_nm(&reanchored));
}

/// Refilling a board without zones records overlapping pad contacts. Both design checks
/// must still use the same accepted connections as the board's ratsnest.
#[test]
fn design_checks_match_the_ratsnest_after_a_zero_zone_refill() {
    use crate::board::track::tests::view;

    for routed in [false, true] {
        let (mut session, _) = resistor_net(vec![(0, -550_000), (0, 550_000)], Some((0, 0)));
        if routed {
            session.apply(crate::ADD_VIA, &json!({"at":{"x_nm":0,"y_nm":15_000_000},"expected_revision":session.revision()})).unwrap();
        }
        let board = view(&session);
        assert!(board.fill_for_check().unwrap().zones.is_empty());
        let expected = board.ratsnest().unwrap().lines.len();
        assert_eq!(expected, usize::from(!routed));

        let report = session.check_design(&json!({})).unwrap();
        let mut job = session.design_check_job(&json!({})).unwrap();
        while !job.step(1) {}
        let resumed = json!(job.take_report().unwrap());
        let count = |result: &serde_json::Value| result["counts"]["unconnected"].as_u64().unwrap_or(0) as usize;
        assert_eq!((count(&report), count(&resumed)), (expected, expected), "routed: {routed}");
        assert_eq!(resumed, report);
    }
}

/// A zero-zone fill can join overlapping pads in presentation copper. A route must start
/// from the accepted partition, then merge real contacts made by the draft itself.
#[test]
fn live_route_starts_from_accepted_islands_after_explicit_refill() {
    use crate::board::track::tests::view;

    let start = Point { x_nm: 0, y_nm: -550_000 };
    let destination = Point { x_nm: 0, y_nm: 550_000 };
    for routed in [false, true] {
        let (mut session, front) = resistor_net(vec![(0, start.y_nm), (0, destination.y_nm)], Some((0, 0)));
        if routed {
            session.apply(crate::ADD_VIA, &json!({"at":{"x_nm":0,"y_nm":15_000_000},"expected_revision":session.revision()})).unwrap();
        }
        let board = view(&session);
        let net = board.ratsnest().unwrap().lines[0].net;
        assert!(board.fill_for_check().unwrap().zones.is_empty());
        let accepted = board.ratsnest().unwrap().lines;
        assert_eq!(accepted.len(), usize::from(!routed));
        let copper = board.copper_presentation(true).unwrap().copper;
        let preview = |tip| {
            let segments = if tip == start { vec![] } else { vec![(front, start, tip, 250_000)] };
            let draft = RoutePreview { segments, arcs: vec![], vias: vec![], tip, tip_layer: Some(front) };
            board.ratsnest_live_for_net(&copper, net, &draft).unwrap()
        };
        assert_eq!(preview(start), accepted);
        assert_eq!(preview(Point { x_nm: 0, y_nm: -2_000_000 }), accepted);
        assert!(preview(destination).is_empty());
    }
}

/// With no routed copper, the two auxiliary jumper lands still reach their respective
/// terminals. A Front draft between them joins the net without touching either terminal.
#[test]
fn pads_only_route_can_contact_accepted_jumpers() {
    let (session, front) = resistor_net(vec![(0, 0), (0, 10_000_000)], None);
    let mut project = session.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let key = board.footprints[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.jumper_groups = vec![super::super::pad_groups::Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let lines = view.ratsnest().unwrap().lines;
    assert_eq!(lines.len(), 1);
    let auxiliary = |id: &str| view.footprint(id).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap().center;
    let start = auxiliary(&lines[0].from.footprint);
    let tip = auxiliary(&lines[0].to.footprint);
    let draft = RoutePreview { segments: vec![(front, start, tip, 100_000)], arcs: vec![], vias: vec![], tip, tip_layer: Some(front) };
    assert!(view.ratsnest_live_for_net(&view.copper().unwrap(), lines[0].net, &draft).unwrap().is_empty());
}

/// A Front route joins two real lands but not the legacy marker midway between them.
/// The remaining airwire must match the committed track's, including the marker endpoint.
#[test]
fn live_route_crossing_legacy_marker_keeps_its_airwire() {
    use crate::board::track::{
        DEFAULT_WIDTH_NM,
        tests::{copper_layers, route, view},
    };

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    // Align terminal 1 (pad 2) on x = 0 for all three placements.
    let smd = super::super::definition::basic_components("resistor-0402").unwrap();
    let offset = smd.pads.iter().find(|pad| pad.number.as_str() == "2").unwrap().center.x_nm;
    let mut symbols = Vec::new();
    for (definition, x_nm, y_nm) in [
        ("resistor-0402", -offset, 0),
        (super::super::FOOTPRINT_DEFINITION, -super::super::HALF_PAD_PITCH_NM, 5_000_000),
        ("resistor-0402", -offset, 10_000_000),
    ] {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":2 * y_nm,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let symbol = session.project().unwrap().symbols().last().unwrap().id();
        session
            .apply(
                crate::PLACE_FOOTPRINT,
                &json!({"symbol":symbol,"definition":definition,"pin_1_pad":2,"x_nm":x_nm,"y_nm":y_nm,"expected_revision":session.revision()}),
            )
            .unwrap();
        symbols.push(symbol);
    }
    for symbol in &symbols[1..] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbol,"terminal":"1"},"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session
        .apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();

    let board = view(&session);
    let before = board.ratsnest().unwrap();
    assert_eq!(before.lines.len(), 2);
    let start = Point { x_nm: 0, y_nm: 0 };
    let tip = Point { x_nm: 0, y_nm: 10_000_000 };
    let front = copper_layers(&session)[0];
    let preview = RoutePreview { segments: vec![(front, start, tip, DEFAULT_WIDTH_NM)], arcs: vec![], vias: Vec::new(), tip, tip_layer: Some(front) };
    let live = board.ratsnest_live_for_net(&board.copper().unwrap(), before.lines[0].net, &preview).unwrap();
    assert_eq!(live.len(), 1);
    assert!([live[0].from.position, live[0].to.position].contains(&Point { x_nm: 0, y_nm: 5_000_000 }));
    route(&mut session, front, &[start, tip]).unwrap();
    assert_eq!(live, view(&session).ratsnest().unwrap().lines);
}

/// Live footprint-move preview recomputes MST topology for the moving footprint's nets.
#[test]
fn live_footprint_move_preview_updates_mst_topology() {
    let (session, _) = five_pad_cross_fixture();
    let project = session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let copper = view.copper().unwrap();
    let full = view.ratsnest().unwrap();
    let net = full.lines[0].net;
    // Find the North pad's footprint (pad "2" at (0, 10mm)) and drag it so pad "2" lands at
    // (12mm, 0) beside East (10mm, 0).
    let north_fp =
        full.lines.iter().flat_map(|l| [&l.from, &l.to]).find(|ep| ep.position == Point { x_nm: 0, y_nm: 10_000_000 }).unwrap().footprint.clone();
    let fp_pos = view.footprint(&north_fp).unwrap().position;
    let target_pos = Point { x_nm: fp_pos.x_nm + 12_000_000, y_nm: fp_pos.y_nm - 10_000_000 };
    let moved = view.ratsnest_live_for_moved_footprint(&copper, &[net], &north_fp, target_pos, 0, false).unwrap();
    assert_eq!(moved.len(), 4);
    // MST now connects (12mm, 0) to East (10mm, 0) (2 mm) instead of Center (12 mm): total 32 mm.
    assert!((total_length_nm(&moved) - 32_000_000.0).abs() <= 1_000.0, "expected 32 mm, got {}", total_length_nm(&moved));
}

/// Stretch two parallel tracks over a previously isolated stationary land. Its copper
/// must join the tracks even though it is not an accepted terminal.
#[test]
fn carried_tracks_gain_a_stationary_bridge() {
    let (mut session, front) = resistor_net(vec![(-2_000_000, 0), (2_000_000, 0), (525_000, 3_000_000)], Some((0, 5_000_000)));
    for sign in [-1_i64, 1] {
        let x = sign * 250_000;
        session
            .apply(
                super::super::track::ADD_TRACKS,
                &json!({
                    "layer":front,"width_nm":100_000,"expected_revision":session.revision(),
                    "points":[{"x_nm":sign * 2_000_000,"y_nm":0},{"x_nm":x,"y_nm":0},{"x_nm":x,"y_nm":3_000_000}]
                }),
            )
            .unwrap();
    }
    let project = session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let full = view.ratsnest().unwrap();
    assert_eq!(full.lines.len(), 1);
    let moving = view.footprints().find(|fp| fp.position.y_nm == 3_000_000).unwrap();
    let pos = Point { x_nm: 0, y_nm: 7_000_000 };
    let lines = view.ratsnest_live_for_moved_footprint(&view.copper().unwrap(), &[full.lines[0].net], &moving.id, pos, 0, false).unwrap();
    assert!(lines.is_empty());
}

/// The stationary land must still join both tracks after the drag, but its pad is
/// outside the accepted net and must never become an MST endpoint.
#[test]
fn move_keeps_stationary_bridge_out_of_mst_endpoints() {
    let (mut session, front) = cross_with_bridge(true);
    for (a, b) in [(0, 4_850_000), (5_150_000, 10_000_000)] {
        session
            .apply(
                super::super::track::ADD_TRACKS,
                &json!({"layer":front,"width_nm":100_000,"points":[{"x_nm":0,"y_nm":a},{"x_nm":0,"y_nm":b}],"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let project = session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let full = view.ratsnest().unwrap();
    assert_eq!(full.lines.len(), 3);
    let north = view.footprints().find(|fp| fp.position.y_nm == 10_000_000).unwrap();
    let bridge = view.footprints().find(|fp| fp.position.y_nm == 5_000_000).unwrap();
    let pos = Point { x_nm: north.position.x_nm, y_nm: 11_000_000 };
    let lines = view.ratsnest_live_for_moved_footprint(&view.copper().unwrap(), &[full.lines[0].net], &north.id, pos, 0, false).unwrap();
    assert_eq!(lines.len(), 3);
    assert!(lines.iter().all(|l| l.from.footprint != bridge.id && l.to.footprint != bridge.id));
}

fn poured_cross(low: i64) -> (Session, uuid::Uuid, uuid::Uuid, usize) {
    let (session, front) = five_pad_cross_fixture();
    pour_front(session, front, low)
}

/// Add a ready Front pour for the fixture's only net, from `low` to y = 14 mm.
fn pour_front(mut session: Session, front: uuid::Uuid, low: i64) -> (Session, uuid::Uuid, uuid::Uuid, usize) {
    let (outline_layer, back) = {
        let project = session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let layers = view.layers();
        let outline = layers.iter().find(|l| l.purpose == super::super::setup::LayerPurpose::Outline).unwrap().id;
        let back = layers
            .iter()
            .find(|l| l.purpose == super::super::setup::LayerPurpose::Copper && l.side == Some(super::super::setup::Side::Back))
            .unwrap()
            .id;
        (outline, back)
    };
    let board_rect = [[-20_000_000, -20_000_000], [20_000_000, -20_000_000], [20_000_000, 20_000_000], [-20_000_000, 20_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    session
        .apply(
            super::super::drawing::ADD_DRAWING,
            &json!({"layer":outline_layer,"points":board_rect,"closed":true,"stroke_nm":250_000,"expected_revision":session.revision()}),
        )
        .unwrap();
    let (net, target) = {
        let project = session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let full = view.ratsnest().unwrap();
        let endpoint = &full.lines[0].from;
        let pad_id = format!("{}:{}", endpoint.footprint, endpoint.pad.number.as_str());
        (full.lines[0].net, view.net_class_target_for_copper(&pad_id).unwrap().unwrap())
    };
    let zone_points =
        [[-4_000_000, low], [4_000_000, low], [4_000_000, 14_000_000], [-4_000_000, 14_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    session
        .apply(
            super::super::zones::ADD_ZONE,
            &json!({
                "layer": front,
                "target": target,
                "points": zone_points,
                "options": super::super::zones::Options {
                    connection: super::super::zones::Connection::Solid,
                    min_island_area_nm2: 0,
                    ..super::super::zones::Options::default()
                },
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let refilled = session.execute(super::super::fill::REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(refilled["zone_fill"]["result"]["state"], "ready");
    (session, front, back, net)
}

#[test]
fn move_rechecks_ready_pour_without_repouring() {
    let (session, _, _, net) = poured_cross(-2_000_000);
    let project = session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let copper = view.copper().unwrap();
    let north = view.footprints().find(|fp| fp.position.y_nm == 10_000_000).unwrap();
    let preview = |y_nm, bottom| {
        view.ratsnest_live_for_moved_footprint(&copper, &[net], &north.id, Point { x_nm: north.position.x_nm, y_nm }, 0, bottom).unwrap()
    };
    assert_eq!(view.ratsnest().unwrap().lines.len(), 3);
    assert_eq!(preview(10_000_000, false), view.ratsnest().unwrap().lines);
    assert_eq!(preview(11_000_000, false).len(), 3);
    assert_eq!(preview(16_000_000, false).len(), 4);
    assert_eq!(preview(10_000_000, true).len(), 4);
}

/// A remote ready pour enables direct pad contacts even when no track or zone touches
/// the moving land. Schedule the stationary net on approach and on departure.
#[test]
fn moved_unconnected_land_bridges_stationary_pads_with_ready_fill() {
    let (session, front) = resistor_net(vec![(0, -550_000), (0, 550_000)], Some((0, 5_000_000)));
    let (session, _, _, _) = pour_front(session, front, 10_000_000);
    check_ready_bridge(session);
}

/// An explicit fill also joins direct pad contacts with zero zones and only distant copper.
#[test]
fn moved_bridge_uses_completed_zero_zone_fill_with_routed_copper() {
    use crate::board::{
        arc::{ArcTrack, Direction, SET_ARCS},
        track::tests::{route, view},
    };

    let fixture = || resistor_net(vec![(0, -550_000), (0, 550_000)], Some((0, 5_000_000)));
    let remote = Point { x_nm: 0, y_nm: 15_000_000 };
    let (mut via, _) = fixture();
    via.apply(crate::ADD_VIA, &json!({"at":remote,"expected_revision":via.revision()})).unwrap();
    let (mut track, front) = fixture();
    route(&mut track, front, &[remote, Point { x_nm: 2_000_000, ..remote }]).unwrap();
    let (mut arc, front) = fixture();
    let curve = ArcTrack {
        id: Uuid::from_u128(0xa11c),
        layer: front,
        width_nm: 250_000,
        center: remote,
        start: Point { x_nm: 2_000_000, ..remote },
        end: Point { y_nm: 17_000_000, ..remote },
        direction: Direction::Clockwise,
    };
    arc.apply(SET_ARCS, &json!({"board":view(&arc).target.board,"expected_revision":arc.revision(),"arcs":[curve]})).unwrap();
    for session in [via, track, arc] {
        let board = view(&session);
        assert!(board.zones().is_empty());
        assert!(board.fill_for_check().unwrap().zones.is_empty());
        assert!(matches!(board.filled_zones(), Some(Ok(_))));
        check_ready_bridge(session);
    }
}

/// Without routed copper or zones the accepted tree skips even a completed fill. With
/// routed copper but no completed fill, the ordinary island walk also leaves the pads apart.
#[test]
fn move_does_not_invent_direct_pad_contacts_without_ready_connectivity() {
    use crate::board::track::tests::view;

    for routed in [false, true] {
        let (mut session, _) = resistor_net(vec![(0, -550_000), (0, 550_000)], Some((0, 0)));
        if routed {
            session.apply(crate::ADD_VIA, &json!({"at":{"x_nm":0,"y_nm":15_000_000},"expected_revision":session.revision()})).unwrap();
            assert!(view(&session).filled_zones().is_none());
        } else {
            view(&session).fill_for_check().unwrap();
        }
        let board = view(&session);
        let bridge = board.footprints().find(|fp| fp.position.y_nm == 0).unwrap();
        let before = board.ratsnest().unwrap().lines;
        assert_eq!(before.len(), 1);
        let copper = board.copper().unwrap();
        let live = board.ratsnest_live_for_moved_footprint(&copper, &[before[0].net], &bridge.id, bridge.position, 0, false).unwrap();
        assert_eq!(live, before);
    }
}

/// Check selection and explicit rebuilds on approach, then compare to a committed, refilled
/// bridge at rest, still touching after a small shift, and finally leaving both pads.
fn check_ready_bridge(mut session: Session) {
    use crate::board::track::tests::view;

    let bridge = view(&session).footprints().find(|fp| fp.position.y_nm == 5_000_000).unwrap();
    let clear = bridge.position;
    let id = bridge.id;
    let center = Point { x_nm: clear.x_nm, y_nm: 0 };
    let before = view(&session).ratsnest().unwrap().lines;
    assert_eq!(before.len(), 1);
    let net = before[0].net;
    let preview = |session: &Session, position, bottom| {
        let board = view(session);
        let copper = board.copper().unwrap();
        let affected = board.ratsnest_moved_footprint_nets(&copper, &id, position, 0, bottom).unwrap();
        assert_eq!(affected, vec![net]);
        let live = board.ratsnest_live_for_moved_footprint(&copper, &affected, &id, position, 0, bottom).unwrap();
        assert_eq!(live, board.ratsnest_live_for_moved_footprint(&copper, &[net], &id, position, 0, bottom).unwrap());
        live
    };
    // The 0.6 mm lands overlap by 0.05 mm on each side at the center. A slight
    // shift touches only one; mirroring the origin keeps pad 2 centered on Back.
    assert_eq!(preview(&session, Point { y_nm: 150_000, ..center }, false), before);
    assert_eq!(preview(&session, Point { x_nm: -center.x_nm, ..center }, true), before);
    assert!(preview(&session, center, false).is_empty());

    session
        .apply(
            "pcb.set_footprint_transform",
            &json!({"footprint":id,"x_nm":center.x_nm,"y_nm":center.y_nm,"rotation":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let refilled = session.execute(super::super::fill::REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(refilled["zone_fill"]["result"]["state"], "ready");
    let joined = view(&session).ratsnest().unwrap().lines;
    assert!(joined.is_empty());
    assert_eq!(preview(&session, center, false), joined);
    assert_eq!(preview(&session, Point { y_nm: 20_000, ..center }, false), joined);
    assert_eq!(preview(&session, clear, false), before);
}

/// A draft touching only a filled zone merges the island on its layer.
#[test]
fn live_route_preview_merges_island_through_zone_fill() {
    let (session, front, back, net) = poured_cross(6_000_000);

    let project = session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let copper = view.copper().unwrap();
    assert_eq!(view.ratsnest().unwrap().lines.len(), 4);

    // Draft from Center (0, 0) to (0, 7mm) on front: 3 mm short of North pad, touching ONLY the zone fill.
    let touching_fill = view
        .ratsnest_live_for_net(
            &copper,
            net,
            &RoutePreview {
                segments: vec![(front, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 0, y_nm: 7_000_000 }, 250_000)],
                arcs: Vec::new(),
                vias: Vec::new(),
                tip: Point { x_nm: 0, y_nm: 7_000_000 },
                tip_layer: Some(front),
            },
        )
        .unwrap();
    assert_eq!(touching_fill.len(), 3, "draft touching only the net's zone fill merges that island live: {touching_fill:?}");

    // Same draft on back layer does not contact the front zone fill (no via -> 4 airwires remain).
    let wrong_layer = view
        .ratsnest_live_for_net(
            &copper,
            net,
            &RoutePreview {
                segments: vec![(back, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 0, y_nm: 7_000_000 }, 250_000)],
                arcs: Vec::new(),
                vias: Vec::new(),
                tip: Point { x_nm: 0, y_nm: 7_000_000 },
                tip_layer: Some(back),
            },
        )
        .unwrap();
    assert_eq!(wrong_layer.len(), 4, "back-layer draft without via must not merge front zone fill");
}

/// Live footprint-move preview resolves post-move copper islands with the same carry rules as
/// commit across all four cases: SMD pad flipped off-layer, via-in-pad, crossing track, and new
/// same-net copper contact at the new position.
#[test]
fn live_footprint_move_preview_matches_commit_carry_rules() {
    let find_north = |session: &Session| {
        let project = session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let full = view.ratsnest().unwrap();
        let net = full.lines[0].net;
        let north_fp =
            full.lines.iter().flat_map(|l| [&l.from, &l.to]).find(|ep| ep.position == Point { x_nm: 0, y_nm: 10_000_000 }).unwrap().footprint.clone();
        let pos = view.footprint(&north_fp).unwrap().position;
        (net, north_fp, pos)
    };

    // 1. SMD pad flipped off-layer during drag: attached front track stays on Front, pad moves to Back.
    {
        let (mut session, front) = five_pad_cross_fixture();
        let (net, north_fp, pos) = find_north(&session);
        session
            .apply(
                super::super::track::ADD_TRACKS,
                &json!({"layer":front,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":0,"y_nm":10_000_000}],
                "expected_revision":session.revision()}),
            )
            .unwrap();
        let preview = {
            let project = session.project().unwrap();
            let view = project.board_view(project.board_target().unwrap()).unwrap();
            assert_eq!(view.ratsnest().unwrap().lines.len(), 3);
            let copper = view.copper().unwrap();
            // A shortened track remains valid, but a collapsed track must fall back to
            // the accepted display in both candidate discovery and live construction.
            for y_nm in [1_000_000, 0] {
                let shortened = Point { x_nm: pos.x_nm, y_nm };
                assert_eq!(view.ratsnest_moved_footprint_nets(&copper, &north_fp, shortened, 0, false).is_ok(), y_nm != 0);
                assert_eq!(view.ratsnest_live_for_moved_footprint(&copper, &[net], &north_fp, shortened, 0, false).is_ok(), y_nm != 0);
            }
            view.ratsnest_live_for_moved_footprint(&copper, &[net], &north_fp, pos, 0, true).unwrap()
        };
        session
            .apply(
                "pcb.set_footprint_transform",
                &json!({"footprint":north_fp,"x_nm":pos.x_nm,"y_nm":pos.y_nm,"rotation":0,"side":"back","expected_revision":session.revision()}),
            )
            .unwrap();
        let committed = ratsnest(session.project().unwrap()).lines;
        assert_eq!(preview.len(), 4, "flipping SMD pad off front track disconnects it live");
        assert_eq!(preview, committed, "flip preview matches committed ratsnest");
    }

    // 2. Via-in-pad: via stays put while footprint moves away -> disconnects live.
    {
        let (mut session, front) = five_pad_cross_fixture();
        let (net, north_fp, pos) = find_north(&session);
        let back = {
            let project = session.project().unwrap();
            let view = project.board_view(project.board_target().unwrap()).unwrap();
            view.layers()
                .into_iter()
                .find(|l| l.purpose == super::super::setup::LayerPurpose::Copper && l.side == Some(super::super::setup::Side::Back))
                .unwrap()
                .id
        };
        let _ = front;
        session.apply(crate::ADD_VIA, &json!({"at":{"x_nm":0,"y_nm":0},"expected_revision":session.revision()})).unwrap();
        session.apply(crate::ADD_VIA, &json!({"at":{"x_nm":0,"y_nm":10_000_000},"expected_revision":session.revision()})).unwrap();
        session
            .apply(
                super::super::track::ADD_TRACKS,
                &json!({"layer":back,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":0,"y_nm":10_000_000}],
                "expected_revision":session.revision()}),
            )
            .unwrap();
        let moved_pos = Point { x_nm: pos.x_nm, y_nm: pos.y_nm + 4_000_000 };
        let preview = {
            let project = session.project().unwrap();
            let view = project.board_view(project.board_target().unwrap()).unwrap();
            assert_eq!(view.ratsnest().unwrap().lines.len(), 3);
            let copper = view.copper().unwrap();
            view.ratsnest_live_for_moved_footprint(&copper, &[net], &north_fp, moved_pos, 0, false).unwrap()
        };
        session
            .apply(
                "pcb.set_footprint_transform",
                &json!({"footprint":north_fp,"x_nm":moved_pos.x_nm,"y_nm":moved_pos.y_nm,"rotation":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        let committed = ratsnest(session.project().unwrap()).lines;
        assert_eq!(preview.len(), 4, "moving pad off via-in-pad disconnects it live");
        assert_eq!(preview, committed, "via-in-pad preview matches committed ratsnest");
    }

    // 3. Crossing track: track crosses North pad without ending on it -> stays put when pad moves.
    {
        let (mut session, front) = five_pad_cross_fixture();
        let (net, north_fp, pos) = find_north(&session);
        session
            .apply(
                super::super::track::ADD_TRACKS,
                &json!({"layer":front,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":0,"y_nm":15_000_000}],
                "expected_revision":session.revision()}),
            )
            .unwrap();
        let moved_pos = Point { x_nm: pos.x_nm + 5_000_000, y_nm: pos.y_nm };
        let preview = {
            let project = session.project().unwrap();
            let view = project.board_view(project.board_target().unwrap()).unwrap();
            assert_eq!(view.ratsnest().unwrap().lines.len(), 3);
            let copper = view.copper().unwrap();
            view.ratsnest_live_for_moved_footprint(&copper, &[net], &north_fp, moved_pos, 0, false).unwrap()
        };
        session
            .apply(
                "pcb.set_footprint_transform",
                &json!({"footprint":north_fp,"x_nm":moved_pos.x_nm,"y_nm":moved_pos.y_nm,"rotation":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        let committed = ratsnest(session.project().unwrap()).lines;
        assert_eq!(preview.len(), 4, "moving pad off a crossing track disconnects it live");
        assert_eq!(preview, committed, "crossing-track preview matches committed ratsnest");
    }

    // 4. New same-net contact at new position: moving North pad onto a track from Center merges live.
    {
        let (mut session, front) = five_pad_cross_fixture();
        let (net, north_fp, pos) = find_north(&session);
        session
            .apply(
                super::super::track::ADD_TRACKS,
                &json!({"layer":front,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":10_000_000}],
                "expected_revision":session.revision()}),
            )
            .unwrap();
        let moved_pos = Point { x_nm: pos.x_nm + 5_000_000, y_nm: pos.y_nm };
        let preview = {
            let project = session.project().unwrap();
            let view = project.board_view(project.board_target().unwrap()).unwrap();
            assert_eq!(view.ratsnest().unwrap().lines.len(), 4);
            let copper = view.copper().unwrap();
            view.ratsnest_live_for_moved_footprint(&copper, &[net], &north_fp, moved_pos, 0, false).unwrap()
        };
        session
            .apply(
                "pcb.set_footprint_transform",
                &json!({"footprint":north_fp,"x_nm":moved_pos.x_nm,"y_nm":moved_pos.y_nm,"rotation":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        let committed = ratsnest(session.project().unwrap()).lines;
        assert_eq!(preview.len(), 3, "moving pad onto same-net copper merges islands live");
        assert_eq!(preview, committed, "new-contact preview matches committed ratsnest");
    }
}

/// Squared Euclidean distance never overflows even at extreme i64 coordinate bounds.
#[test]
fn dist_sq_handles_extreme_i64_coordinates_without_overflow() {
    let a = Point { x_nm: i64::MIN, y_nm: i64::MIN };
    let b = Point { x_nm: i64::MAX, y_nm: i64::MAX };
    let c = Point { x_nm: i64::MAX, y_nm: i64::MIN };
    assert!(dist_sq(a, c) < dist_sq(a, b));
    assert_eq!(dist_sq(a, a), (0, 0));
}

/// Starting a route on an unmapped Front pad touching the side of a same-net track merges the
/// starting island through the land's raw copper island even when the draft leaves from the pad
/// centre without touching the track directly. Non-terminal lands stay out of MST endpoints and
/// an opposite-layer draft does not merge through the Front land.
#[test]
fn live_route_preview_merges_non_terminal_land_on_routed_island() {
    let (mut session, front) = cross_with_bridge(true);
    session
        .apply(
            super::super::track::ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 100_000,
                "points": [{"x_nm": 0, "y_nm": 0}, {"x_nm": 0, "y_nm": 4_850_000}],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let project = session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let back = view
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == super::super::setup::LayerPurpose::Copper && layer.side == Some(super::super::setup::Side::Back))
        .unwrap()
        .id;
    let full = view.ratsnest().unwrap();
    assert_eq!(full.lines.len(), 4);
    let net = full.lines[0].net;
    let bridge = view.footprints().find(|fp| fp.position.y_nm == 5_000_000).unwrap();
    let copper = view.copper().unwrap();

    // Draft starts at the unmapped pad centre (0, 5 mm) and runs to North (0, 10 mm) without
    // touching the track ending at y = 4.85 mm (half-width 0.05 mm -> max y = 4.90 mm < 4.95 mm).
    let front_preview = RoutePreview {
        segments: vec![(front, Point { x_nm: 0, y_nm: 5_000_000 }, Point { x_nm: 0, y_nm: 10_000_000 }, 100_000)],
        arcs: Vec::new(),
        vias: Vec::new(),
        tip: Point { x_nm: 0, y_nm: 10_000_000 },
        tip_layer: Some(front),
    };
    let live_front = view.ratsnest_live_for_net(&copper, net, &front_preview).unwrap();
    assert_eq!(live_front.len(), 3, "Front draft from non-terminal land should merge Center and North");
    assert!(
        live_front.iter().all(|line| line.from.footprint != bridge.id && line.to.footprint != bridge.id),
        "non-terminal land must not enter MST endpoints"
    );

    // Same draft on Back must not contact the Front-only unmapped land.
    let back_preview = RoutePreview {
        segments: vec![(back, Point { x_nm: 0, y_nm: 5_000_000 }, Point { x_nm: 0, y_nm: 10_000_000 }, 100_000)],
        arcs: Vec::new(),
        vias: Vec::new(),
        tip: Point { x_nm: 0, y_nm: 10_000_000 },
        tip_layer: Some(back),
    };
    let live_back = view.ratsnest_live_for_net(&copper, net, &back_preview).unwrap();
    assert_eq!(live_back.len(), 4, "Back draft must respect layer check on Front-only land");
}

/// Moving an unmapped footprint from clear space onto two separated tracks of the same net
/// discovers that net through proposed-pose copper contact and drops the airwire live; moving
/// it back off the bridge retains the old contact so the restored airwire is also detected.
#[test]
fn moved_footprint_nets_detects_unmapped_pad_bridging_tracks() {
    let (mut session, front) = cross_with_bridge(true);
    let (bridge_id, bridge_pos) = {
        let project = session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let bridge = view.footprints().find(|fp| fp.position.y_nm == 5_000_000).unwrap();
        (bridge.id.clone(), bridge.position)
    };
    let clear_pos = Point { x_nm: 20_000_000, y_nm: 20_000_000 };
    session
        .apply(
            "pcb.set_footprint_transform",
            &json!({"footprint":bridge_id,"x_nm":clear_pos.x_nm,"y_nm":clear_pos.y_nm,"rotation":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    // Route two separated Front tracks connected to Center and North whose horizontal segments
    // pass along y = 4.85 mm and y = 5.15 mm from x = -3 mm to +3 mm (no segment endpoint lies
    // inside the unmapped pad at (0, 5 mm), so moving the pad away does not carry either track).
    for points in [
        json!([
            {"x_nm": 0, "y_nm": 0},
            {"x_nm": -3_000_000, "y_nm": 0},
            {"x_nm": -3_000_000, "y_nm": 4_850_000},
            {"x_nm": 3_000_000, "y_nm": 4_850_000},
        ]),
        json!([
            {"x_nm": 0, "y_nm": 10_000_000},
            {"x_nm": -3_000_000, "y_nm": 10_000_000},
            {"x_nm": -3_000_000, "y_nm": 5_150_000},
            {"x_nm": 3_000_000, "y_nm": 5_150_000},
        ]),
    ] {
        session
            .apply(super::super::track::ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":points,"expected_revision":session.revision()}))
            .unwrap();
    }
    let net = {
        let project = session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let full = view.ratsnest().unwrap();
        assert_eq!(full.lines.len(), 4);
        let net = full.lines[0].net;
        let copper = view.copper().unwrap();
        let affected = view.ratsnest_moved_footprint_nets(&copper, &bridge_id, bridge_pos, 0, false).unwrap();
        assert_eq!(affected, vec![net], "gained contact with bridged tracks must include their net");
        let live = view.ratsnest_live_for_moved_footprint(&copper, &affected, &bridge_id, bridge_pos, 0, false).unwrap();
        assert_eq!(live.len(), 3, "bridging two same-net tracks with an unmapped pad merges islands live");
        net
    };

    // Commit the bridge pose, then preview moving away into clear space: old contact stays covered.
    session
        .apply(
            "pcb.set_footprint_transform",
            &json!({"footprint":bridge_id,"x_nm":bridge_pos.x_nm,"y_nm":bridge_pos.y_nm,"rotation":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let preview = {
        let project = session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        assert_eq!(view.ratsnest().unwrap().lines.len(), 3);
        let copper = view.copper().unwrap();
        let affected = view.ratsnest_moved_footprint_nets(&copper, &bridge_id, clear_pos, 0, false).unwrap();
        assert_eq!(affected, vec![net], "moving away from a bridged pose must still detect lost contact");
        view.ratsnest_live_for_moved_footprint(&copper, &affected, &bridge_id, clear_pos, 0, false).unwrap()
    };
    session
        .apply(
            "pcb.set_footprint_transform",
            &json!({"footprint":bridge_id,"x_nm":clear_pos.x_nm,"y_nm":clear_pos.y_nm,"rotation":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let committed = ratsnest(session.project().unwrap()).lines;
    assert_eq!(preview.len(), 4, "breaking the bridge restores the 4th airwire live");
    assert_eq!(preview, committed, "lost-bridge preview matches committed ratsnest");
}
