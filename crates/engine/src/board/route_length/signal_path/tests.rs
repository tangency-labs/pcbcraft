//! Signal-path measurement through the shared command path. Parts, connections
//! and copper all enter through the ordinary schematic and board commands.

use super::MEASURE_SIGNAL_PATH;
use crate::{
    ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_SYMBOL, Session,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::basic_components,
        power::tests::command::drop_command::known_thickness,
        track::tests::{copper_layers, view},
        update::INITIALIZE_BASELINE,
    },
    schematic::Point,
};
use serde_json::{Value, json};

/// A part to place: schematic symbol, built-in footprint and terminal-to-pad mapping.
type PartSpec<'a> = (&'a str, &'a str, Value);

/// A schematic terminal: part index and terminal number.
type Terminal<'a> = (usize, &'a str);

/// Place `parts` in a row, wire `connections` (part index and terminal at each
/// end) in the schematic, then set up a two-layer board with known thicknesses
/// and accept the connectivity. Returns the session and each part's footprint ID.
fn chain_fixture(parts: &[PartSpec<'_>], connections: &[(Terminal<'_>, Terminal<'_>)]) -> (Session, Vec<String>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut symbols = Vec::new();
    for (index, (symbol, footprint, mapping)) in parts.iter().enumerate() {
        let x = index as i64 * 10_000_000;
        session.apply(PLACE_SYMBOL, &json!({"definition":symbol,"x_nm":x,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let placed = session.project().unwrap().symbols.last().unwrap();
        let (id, component) = (placed.id(), format!("component-{}", placed.component));
        let definition = basic_components(footprint).unwrap();
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component":component,"library":definition.library,"definition":definition.id,
                    "definition_revision":definition.revision,"mapping":mapping,"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":component,"x_nm":index as i64 * 6_000_000,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        symbols.push((id, component));
    }
    for ((from, from_terminal), (to, to_terminal)) in connections {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":symbols[*from].0,"terminal":from_terminal},"to":{"symbol":symbols[*to].0,"terminal":to_terminal},
                    "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let board = view(&session).target.board;
    known_thickness(&mut session, board);
    let footprints = symbols
        .iter()
        .map(|(_, component)| view(&session).footprints().find(|footprint| footprint.component == *component).expect("each part is placed").id)
        .collect();
    (session, footprints)
}

/// A two-pad resistor with the identity mapping.
fn resistor() -> PartSpec<'static> {
    ("resistor", "resistor-0402", json!({"1":"1","2":"2"}))
}

/// A footprint's pads: address, net membership and centre.
fn pads(session: &Session, footprint: &str) -> Vec<(Value, Option<usize>, Point)> {
    view(session)
        .footprints()
        .find(|placed| placed.id == footprint)
        .unwrap()
        .pads
        .into_iter()
        .map(|pad| (json!({"footprint":footprint,"pad":pad.number}), pad.net_membership, pad.center))
        .collect()
}

/// The only pad of `footprint` that is on a net.
fn netted_pad(session: &Session, footprint: &str) -> (Value, usize, Point) {
    let netted: Vec<_> = pads(session, footprint).into_iter().filter_map(|(address, net, center)| net.map(|net| (address, net, center))).collect();
    assert_eq!(netted.len(), 1, "{footprint} has one connected pad");
    netted.into_iter().next().unwrap()
}

/// The pad of `footprint` on `net`.
fn pad_on(session: &Session, footprint: &str, net: usize) -> (Value, Point) {
    pads(session, footprint).into_iter().find(|(_, membership, _)| *membership == Some(net)).map(|(address, _, center)| (address, center)).unwrap()
}

/// Route a U between two pad centres that leaves both vertically by `depth`;
/// returns its length.
fn route_u(session: &mut Session, a: Point, b: Point, depth: i64) -> i64 {
    let layer = copper_layers(session)[0];
    let turn = a.y_nm + depth;
    let points = [a, Point { x_nm: a.x_nm, y_nm: turn }, Point { x_nm: b.x_nm, y_nm: turn }, b];
    session.apply(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
    depth.abs() + (b.x_nm - a.x_nm).abs() + (turn - b.y_nm).abs()
}

/// Measure the path, optionally through named footprints.
fn measure(session: &mut Session, from: &Value, to: &Value, through: Option<&[&str]>) -> Value {
    let mut params = json!({"from":from,"to":to});
    if let Some(through) = through {
        params["through"] = json!(through);
    }
    session.execute(MEASURE_SIGNAL_PATH, &params).unwrap()["signal_path"].clone()
}

/// Three resistors in a row: R1 pad 2 drives net N1 to R2 pad 1, and R2 pad 2
/// carries net N2 to R3 pad 1. Returns the session, footprints, the end pads
/// with their centres, and R2's pads on N1 and N2 with their centres.
struct Chain {
    session: Session,
    footprints: Vec<String>,
    from: (Value, Point),
    to: (Value, Point),
    entry: (Value, Point),
    exit: (Value, Point),
}

/// Build [`Chain`], with an optional fourth resistor in parallel with R2.
fn chain(parallel: bool) -> Chain {
    let mut parts = vec![resistor(), resistor(), resistor()];
    let mut connections = vec![((0, "2"), (1, "1")), ((1, "2"), (2, "1"))];
    if parallel {
        parts.push(resistor());
        connections.extend([((3, "1"), (0, "2")), ((3, "2"), (2, "1"))]);
    }
    let (session, footprints) = chain_fixture(&parts, &connections);
    let (from, first, from_at) = netted_pad(&session, &footprints[0]);
    let (to, second, to_at) = netted_pad(&session, &footprints[2]);
    assert_ne!(first, second, "the chain crosses two nets");
    let entry = pad_on(&session, &footprints[1], first);
    let exit = pad_on(&session, &footprints[1], second);
    Chain { session, footprints, from: (from, from_at), to: (to, to_at), entry, exit }
}

/// The issue's case: a path through one series resistor is two segments and
/// the resistor's pad-centre span, found automatically or named in `through`,
/// without changing the document.
#[test]
fn measures_two_segments_through_a_series_resistor() {
    let Chain { mut session, footprints, from, to, entry, exit } = chain(false);
    let first = route_u(&mut session, from.1, entry.1, -3_000_000);
    let second = route_u(&mut session, exit.1, to.1, 3_000_000);
    let span = ((exit.1.x_nm - entry.1.x_nm) as f64).hypot((exit.1.y_nm - entry.1.y_nm) as f64).round() as i64;
    assert!(span > 0);

    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let report = measure(&mut session, &from.0, &to.0, None);
    assert_eq!(session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()), "the measurement must not touch the document");
    assert_eq!(report["status"], "measured", "reasons: {}", report["reasons"]);
    assert_eq!(report["version"], 1);
    assert_eq!(report["series_selection"], "automatic");
    let segments = report["segments"].as_array().unwrap();
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[0]["from"], from.0);
    assert_eq!(segments[0]["to"], entry.0);
    assert_eq!(segments[0]["length_nm"], first);
    assert_eq!(segments[1]["from"], exit.0);
    assert_eq!(segments[1]["to"], to.0);
    assert_eq!(segments[1]["length_nm"], second);
    assert!(segments[0]["net"]["target"]["net"].is_string(), "{}", segments[0]["net"]);
    assert_ne!(segments[0]["net"]["target"], segments[1]["net"]["target"]);
    let parts = report["series_parts"].as_array().unwrap();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0]["footprint"], json!(footprints[1]));
    assert_eq!(parts[0]["from"], entry.0);
    assert_eq!(parts[0]["to"], exit.0);
    assert_eq!(parts[0]["span_nm"], span);
    assert_eq!(report["length_nm"], first + span + second);
    assert_eq!(report["barrel_length_nm"], 0);
    assert_eq!(report["with_vias_nm"], first + span + second);
    assert!(report["conventions"]["series_span"].as_str().unwrap().contains("pad centres"));

    let explicit = measure(&mut session, &from.0, &to.0, Some(&[&footprints[1]]));
    assert_eq!(explicit["series_selection"], "explicit");
    assert_eq!(explicit["status"], "measured");
    assert_eq!(explicit["length_nm"], report["length_nm"]);
    assert_eq!(explicit["segments"], report["segments"]);

    // Walking the other way reverses the segments and the part's pads.
    let reverse = measure(&mut session, &to.0, &from.0, None);
    assert_eq!(reverse["length_nm"], report["length_nm"]);
    assert_eq!(reverse["series_parts"][0]["from"], exit.0);
}

/// An unrouted second segment is `not_connected` with no total, while the
/// first segment keeps its measured length and the reason names the segment.
#[test]
fn unrouted_second_segment_is_not_connected_and_the_first_is_measured() {
    let Chain { mut session, from, to, entry, .. } = chain(false);
    let first = route_u(&mut session, from.1, entry.1, -3_000_000);
    let report = measure(&mut session, &from.0, &to.0, None);
    assert_eq!(report["status"], "not_connected", "reasons: {}", report["reasons"]);
    assert!(report["length_nm"].is_null());
    assert!(report["with_vias_nm"].is_null());
    let segments = report["segments"].as_array().unwrap();
    assert_eq!(segments[0]["status"], "measured");
    assert_eq!(segments[0]["length_nm"], first);
    assert_eq!(segments[1]["status"], "not_connected");
    assert!(segments[1]["length_nm"].is_null());
    let reason = report["reasons"][0].as_str().unwrap();
    assert!(reason.starts_with("segment 1 on net"), "{reason}");
    assert_eq!(report["series_parts"].as_array().unwrap().len(), 1, "the chain is known even though a segment is open");
}

/// Two resistors in parallel between the nets are two candidate chains: found
/// automatically that is ambiguous and names both; naming both in `through` is
/// a branch and unsupported; naming one chooses it.
#[test]
fn parallel_series_parts_are_ambiguous_and_a_branching_through_is_unsupported() {
    let Chain { mut session, footprints, from, to, .. } = chain(true);
    let report = measure(&mut session, &from.0, &to.0, None);
    assert_eq!(report["status"], "ambiguous", "reasons: {}", report["reasons"]);
    assert!(report["reasons"][0].as_str().unwrap().contains("more than one chain"));
    assert_eq!(report["candidates"], json!([footprints[1], footprints[3]]));
    assert!(report["length_nm"].is_null());
    assert_eq!(report["segments"], json!([]));

    let branching = measure(&mut session, &from.0, &to.0, Some(&[&footprints[1], &footprints[3]]));
    assert_eq!(branching["status"], "unsupported");
    assert!(branching["reasons"][0].as_str().unwrap().contains("branches at net"), "{}", branching["reasons"]);

    let chosen = measure(&mut session, &from.0, &to.0, Some(&[&footprints[3]]));
    assert_eq!(chosen["status"], "not_connected", "the chain is chosen; nothing is routed yet");
    assert_eq!(chosen["series_parts"][0]["footprint"], json!(footprints[3]));
}

/// A part with three pads between the nets is never a series part: named in
/// `through` it is unsupported with its pad count, and the automatic search
/// does not follow it.
#[test]
fn a_three_pad_part_is_refused_as_a_series_part() {
    let parts = [resistor(), ("npn", "sot23", json!({"1":"1","2":"2","3":"3"})), resistor()];
    let (mut session, footprints) = chain_fixture(&parts, &[((0, "2"), (1, "1")), ((1, "2"), (2, "1"))]);
    let (from, _, _) = netted_pad(&session, &footprints[0]);
    let (to, _, _) = netted_pad(&session, &footprints[2]);
    let named = measure(&mut session, &from, &to, Some(&[&footprints[1]]));
    assert_eq!(named["status"], "unsupported");
    assert!(named["reasons"][0].as_str().unwrap().contains("has 3 pads"), "{}", named["reasons"]);
    let found = measure(&mut session, &from, &to, None);
    assert_eq!(found["status"], "unsupported");
    assert!(found["reasons"][0].as_str().unwrap().contains("no chain of two-pad series parts"), "{}", found["reasons"]);
}

/// Unknown pads and footprints are refused before anything is measured, and
/// the same pad at both ends is invalid.
#[test]
fn refuses_unknown_pads_and_footprints() {
    let Chain { mut session, from, to, .. } = chain(false);
    let missing = json!({"footprint":"footprint-99","pad":"1"});
    let error = session.execute(MEASURE_SIGNAL_PATH, &json!({"from":missing,"to":to.0})).unwrap_err();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::NotFound, "{error}");
    let error = session.execute(MEASURE_SIGNAL_PATH, &json!({"from":from.0,"to":to.0,"through":["footprint-99"]})).unwrap_err();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::NotFound, "{error}");
    let error = session.execute(MEASURE_SIGNAL_PATH, &json!({"from":from.0,"to":from.0})).unwrap_err();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::InvalidParams, "{error}");
}

/// A series part whose symbol was deleted is pending removal by a board update:
/// it is never found automatically, and naming it in `through` is refused with
/// that reason rather than measured.
#[test]
fn a_part_pending_removal_is_never_a_series_part() {
    let Chain { mut session, footprints, from, to, .. } = chain(false);
    let symbol = session.project().unwrap().symbols[1].id();
    session.apply(crate::DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":session.revision()})).unwrap();
    assert!(view(&session).footprints().find(|placed| placed.id == footprints[1]).unwrap().pending_removal);
    let named = measure(&mut session, &from.0, &to.0, Some(&[&footprints[1]]));
    assert_eq!(named["status"], "unsupported");
    assert!(named["reasons"][0].as_str().unwrap().contains("pending removal"), "{}", named["reasons"]);
    let found = measure(&mut session, &from.0, &to.0, None);
    assert_eq!(found["status"], "unsupported");
    assert_eq!(found["series_selection"], "automatic");
}

/// A segment whose net awaits a board update cannot match its filled zones, so
/// it is `unsupported` with that reason while the other segment is measured.
#[test]
fn a_segment_awaiting_a_board_update_is_unsupported() {
    let Chain { mut session, from, to, entry, exit, .. } = chain(false);
    route_u(&mut session, from.1, entry.1, -3_000_000);
    let second = route_u(&mut session, exit.1, to.1, 3_000_000);
    // Joining R1's spare pin to the first net changes it in the schematic only.
    let (first_symbol, second_symbol) = {
        let symbols = &session.project().unwrap().symbols;
        (symbols[0].id(), symbols[1].id())
    };
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":first_symbol,"terminal":"1"},"to":{"symbol":second_symbol,"terminal":"1"},
                "expected_revision":session.revision()}),
        )
        .unwrap();
    let report = measure(&mut session, &from.0, &to.0, None);
    assert_eq!(report["status"], "unsupported", "reasons: {}", report["reasons"]);
    assert!(report["length_nm"].is_null());
    let segments = report["segments"].as_array().unwrap();
    assert_eq!(segments[0]["status"], "unsupported");
    assert!(segments[0]["reasons"][0].as_str().unwrap().contains("board update is pending"), "{}", segments[0]["reasons"]);
    assert_eq!(segments[1]["status"], "measured", "{}", segments[1]["reasons"]);
    assert_eq!(segments[1]["length_nm"], second);
}
