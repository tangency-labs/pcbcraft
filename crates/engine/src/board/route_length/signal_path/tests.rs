//! Signal-path measurement through the shared command path. Parts, connections
//! and copper all enter through the ordinary schematic and board commands; only
//! the chain-graph tests at the end build series parts directly.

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
pub(crate) type PartSpec<'a> = (&'a str, &'a str, Value);

/// A schematic terminal: part index and terminal number.
pub(crate) type Terminal<'a> = (usize, &'a str);

/// Place `parts` in a row, wire `connections` (part index and terminal at each
/// end) in the schematic, then set up a two-layer board with known thicknesses
/// and accept the connectivity. Returns the session and each part's footprint ID.
pub(crate) fn chain_fixture(parts: &[PartSpec<'_>], connections: &[(Terminal<'_>, Terminal<'_>)]) -> (Session, Vec<String>) {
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
pub(crate) fn resistor() -> PartSpec<'static> {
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
pub(crate) fn netted_pad(session: &Session, footprint: &str) -> (Value, usize, Point) {
    let netted: Vec<_> = pads(session, footprint).into_iter().filter_map(|(address, net, center)| net.map(|net| (address, net, center))).collect();
    assert_eq!(netted.len(), 1, "{footprint} has one connected pad");
    netted.into_iter().next().unwrap()
}

/// The pad of `footprint` on `net`.
pub(crate) fn pad_on(session: &Session, footprint: &str, net: usize) -> (Value, Point) {
    pads(session, footprint).into_iter().find(|(_, membership, _)| *membership == Some(net)).map(|(address, _, center)| (address, center)).unwrap()
}

/// Route a U between two pad centres that leaves both vertically by `depth`;
/// returns its length.
pub(crate) fn route_u(session: &mut Session, a: Point, b: Point, depth: i64) -> i64 {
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
pub(crate) struct Chain {
    pub session: Session,
    pub footprints: Vec<String>,
    pub from: (Value, Point),
    pub to: (Value, Point),
    pub entry: (Value, Point),
    pub exit: (Value, Point),
}

/// Build [`Chain`], with an optional fourth resistor in parallel with R2.
pub(crate) fn chain(parallel: bool) -> Chain {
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

/// A series part waiting for removal still joins the nets a path can run on, so its copper
/// stays protected until Update PCB removes it.
#[test]
fn chain_nets_keep_a_part_pending_removal() {
    let Chain { mut session, footprints, from, to, .. } = chain(false);
    let name = |pad: &Value| format!("{}:{}", pad["footprint"].as_str().unwrap(), pad["pad"].as_str().unwrap());
    let nets = |session: &Session| super::PlacedFootprints::new(view(session)).chain_nets(&name(&from.0), &name(&to.0)).unwrap();
    let before = nets(&session);
    assert_eq!(before.len(), 2, "the two nets either side of the series part: {before:?}");
    let symbol = session.project().unwrap().symbols[1].id();
    session.apply(crate::DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":session.revision()})).unwrap();
    assert!(view(&session).footprints().find(|placed| placed.id == footprints[1]).unwrap().pending_removal);
    let ends = [&footprints[0], &footprints[2]].map(|footprint| netted_pad(&session, footprint).1);
    assert_eq!(nets(&session), std::collections::BTreeSet::from(ends), "the end nets, joined through the part");
}

/// A segment whose net awaits a board update cannot match its zones, so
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

/// A capacitor with the identity mapping.
fn capacitor() -> PartSpec<'static> {
    ("capacitor", "capacitor-0603", json!({"1":"1","2":"2"}))
}

/// The nets a chain of `parts` crosses from `start`: each part's other pad's net.
fn crossed_nets(session: &Session, start: usize, parts: &[String]) -> Vec<usize> {
    let mut nets = vec![start];
    for part in parts {
        let entry = *nets.last().unwrap();
        nets.push(pads(session, part).into_iter().filter_map(|(_, net, _)| net).find(|net| *net != entry).unwrap());
    }
    nets
}

/// The pad centres each segment of a chain joins, in order: `from`, then each
/// part's entry and exit pad, then `to`.
fn segment_ends(session: &Session, from: Point, to: Point, parts: &[String], nets: &[usize]) -> Vec<Point> {
    let mut ends = vec![from];
    for (part, (entry, exit)) in parts.iter().zip(nets.iter().zip(&nets[1..])) {
        ends.push(pad_on(session, part, *entry).1);
        ends.push(pad_on(session, part, *exit).1);
    }
    ends.push(to);
    ends
}

/// The sum of a report's series spans.
fn spans(report: &Value) -> i64 {
    report["series_parts"].as_array().unwrap().iter().map(|part| part["span_nm"].as_i64().unwrap()).sum()
}

/// Two shunt capacitors through a ground net that joins only their two pads are
/// a shorter chain (two parts) than the intended three series resistors, and
/// routing them makes them look like a complete path. Because a second chain
/// joins the end nets, automatic selection is `ambiguous`, naming both chains'
/// parts; `through` measures either named chain.
#[test]
fn a_second_chain_of_any_length_makes_automatic_selection_ambiguous() {
    // 0 and 6 carry the end pads, 1 and 2 shunt the end nets to ground, and 3
    // to 5 are the series chain. The order keeps the two routed paths from crossing.
    let parts = [resistor(), capacitor(), capacitor(), resistor(), resistor(), resistor(), resistor()];
    let connections = [
        ((0, "2"), (3, "1")),
        ((3, "2"), (4, "1")),
        ((4, "2"), (5, "1")),
        ((5, "2"), (6, "1")),
        ((1, "1"), (0, "2")),
        ((2, "1"), (6, "1")),
        ((1, "2"), (2, "2")),
    ];
    let (mut session, footprints) = chain_fixture(&parts, &connections);
    let (from, from_net, from_center) = netted_pad(&session, &footprints[0]);
    let (to, to_net, to_center) = netted_pad(&session, &footprints[6]);
    let (shunt, series) = (footprints[1..3].to_vec(), footprints[3..6].to_vec());

    // Route the shunt path: from-net and to-net legs above the row, the ground leg below it.
    let shunt_nets = crossed_nets(&session, from_net, &shunt);
    assert_eq!(shunt_nets.last(), Some(&to_net), "the shunt chain reaches the to net");
    let ends = segment_ends(&session, from_center, to_center, &shunt, &shunt_nets);
    let mut shunt_routed = route_u(&mut session, ends[0], ends[1], 3_000_000);
    shunt_routed += route_u(&mut session, ends[2], ends[3], -1_500_000);
    shunt_routed += route_u(&mut session, ends[4], ends[5], 3_000_000);

    let found = measure(&mut session, &from, &to, None);
    assert_eq!(found["status"], "ambiguous", "reasons: {}", found["reasons"]);
    assert_eq!(found["candidates"], json!([shunt[0], shunt[1], series[0], series[1], series[2]]));
    assert!(found["reasons"][0].as_str().unwrap().contains("more than one chain"), "{}", found["reasons"]);
    assert!(found["length_nm"].is_null());
    assert_eq!(found["series_parts"], json!([]));

    let shunt_ids: Vec<&str> = shunt.iter().map(String::as_str).collect();
    let named_shunt = measure(&mut session, &from, &to, Some(&shunt_ids));
    assert_eq!(named_shunt["status"], "measured", "reasons: {}", named_shunt["reasons"]);
    assert_eq!(named_shunt["length_nm"], shunt_routed + spans(&named_shunt));

    // Route the series chain below the row, around the ground leg.
    let series_nets = crossed_nets(&session, from_net, &series);
    assert_eq!(series_nets.last(), Some(&to_net), "the series chain reaches the to net");
    let ends = segment_ends(&session, from_center, to_center, &series, &series_nets);
    let mut series_routed = 0;
    for pair in ends.chunks(2) {
        series_routed += route_u(&mut session, pair[0], pair[1], -3_000_000);
    }
    assert_eq!(measure(&mut session, &from, &to, None)["status"], "ambiguous", "routing both chains settles nothing");
    let series_ids: Vec<&str> = series.iter().map(String::as_str).collect();
    let named = measure(&mut session, &from, &to, Some(&series_ids));
    assert_eq!(named["status"], "measured", "reasons: {}", named["reasons"]);
    assert_eq!(named["series_parts"].as_array().unwrap().len(), 3);
    assert_eq!(named["length_nm"], series_routed + spans(&named));
}

/// The only chain can still be a shunt: two capacitors to a ground net that
/// also carries a further load. Found automatically that is `ambiguous`,
/// naming the chain's parts.
#[test]
fn the_only_chain_crossing_a_shared_net_is_ambiguous() {
    // 0 and 4 carry the end pads, 1 and 2 shunt them to ground, and 3 loads
    // ground with its other pad on no net, so it is not a series part.
    let parts = [resistor(), capacitor(), capacitor(), capacitor(), resistor()];
    let connections = [((0, "2"), (1, "1")), ((1, "2"), (2, "2")), ((2, "1"), (4, "1")), ((3, "1"), (1, "2"))];
    let (mut session, footprints) = chain_fixture(&parts, &connections);
    let (from, ..) = netted_pad(&session, &footprints[0]);
    let (to, ..) = netted_pad(&session, &footprints[4]);

    let found = measure(&mut session, &from, &to, None);
    assert_eq!(found["status"], "ambiguous", "reasons: {}", found["reasons"]);
    assert_eq!(found["candidates"], json!([footprints[1], footprints[2]]));
    assert!(found["reasons"][0].as_str().unwrap().contains("joins 3 pads"), "{}", found["reasons"]);
}

/// On a larger registered board, a long automatic chain resolves every segment's
/// registry identity from one table built per request, and that table agrees
/// with resolving each active record on its own.
#[test]
fn a_long_chain_on_a_registered_board_resolves_each_segment_identity() {
    const SERIES: usize = 24;
    let parts: Vec<_> = (0..SERIES + 2).map(|_| resistor()).collect();
    let connections: Vec<_> = (0..=SERIES).map(|index| ((index, "2"), (index + 1, "1"))).collect();
    let (mut session, footprints) = chain_fixture(&parts, &connections);
    let (from, ..) = netted_pad(&session, &footprints[0]);
    let (to, ..) = netted_pad(&session, &footprints[SERIES + 1]);

    let report = measure(&mut session, &from, &to, None);
    assert_eq!(report["status"], "not_connected", "the chain is found; nothing is routed. reasons: {}", report["reasons"]);
    assert_eq!(report["series_parts"].as_array().unwrap().len(), SERIES);
    let targets: std::collections::BTreeSet<String> = report["segments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|segment| segment["net"]["target"]["net"].as_str().expect("every segment net is registered").to_owned())
        .collect();
    assert_eq!(targets.len(), SERIES + 1, "each segment has its own identity");

    let project = session.project().unwrap();
    let board = view(&session);
    let table = super::persistent_nets(project, &board.net_counterparts());
    let mut expected = std::collections::BTreeMap::new();
    for record in project.net_registry.records.iter().filter(|record| matches!(record.state, crate::nets::State::Active {})) {
        let target = crate::nets::ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: record.id };
        if let Ok((membership, _)) = crate::board::power::resolve_net_membership(project, board, &target) {
            expected.entry(membership).or_insert(record.id);
        }
    }
    assert!(expected.len() > SERIES, "the board is registered");
    assert_eq!(table, expected);
}

/// A series part joining nets `a` and `b`, for the chain-graph tests.
fn graph_part(index: usize, a: usize, b: usize) -> super::SeriesPart {
    let pad = |number: &str, net: usize| (number.to_string(), net, Point { x_nm: 0, y_nm: 0 });
    super::SeriesPart { footprint: format!("R{index}"), reference: String::new(), pads: [pad("1", a), pad("2", b)] }
}

/// Series parts from `(a, b)` net pairs, numbered in order.
fn graph_parts(pairs: &[(usize, usize)]) -> Vec<super::SeriesPart> {
    pairs.iter().enumerate().map(|(index, &(a, b))| graph_part(index, a, b)).collect()
}

/// Two parts between one pair of nets are a cycle, as is a loop of three; the
/// parts joining them are the only bridges.
#[test]
fn bridges_exclude_parallel_parts_and_cycles() {
    // 0 and 1 are parallel, 2 joins them to a triangle of 3 to 5, and 6 leaves it.
    let parts = graph_parts(&[(0, 1), (1, 0), (1, 2), (2, 3), (3, 4), (4, 2), (4, 5)]);
    let adjacency = super::adjacency(&parts);
    assert_eq!(super::bridges(&parts, &adjacency, 0), std::collections::BTreeSet::from([2, 6]));
    assert_eq!(super::bridges(&parts, &adjacency, 5), std::collections::BTreeSet::from([2, 6]), "the start does not change the bridges");
}

/// A unique chain of 4,096 series parts is found with one bridge search rather
/// than a search per part, a loop hanging off the chain gives no second chain,
/// and a detour around its last part still does.
#[test]
fn a_long_unique_chain_is_decided_by_one_bridge_search() {
    const LENGTH: usize = 4_096;
    let pairs: Vec<(usize, usize)> = (0..LENGTH).map(|net| (net, net + 1)).collect();
    let parts = graph_parts(&pairs);
    let pad_counts = (0..=LENGTH).map(|net| (net, 2)).collect();
    let name = |net: usize| net.to_string();
    let super::Chain::Found(steps) = super::automatic_chain(&parts, 0, LENGTH, &pad_counts, &name) else {
        panic!("a long unique chain is found");
    };
    assert_eq!(steps.len(), LENGTH);
    assert!(steps.iter().enumerate().all(|(index, &(part, entry))| part == index && entry == 0), "walked in order");
    assert_eq!(super::bridges(&parts, &super::adjacency(&parts), 0).len(), LENGTH, "every part of a bare chain is a bridge");

    // A loop through two other nets hangs off the middle of the chain.
    let (first, second) = (LENGTH + 1, LENGTH + 2);
    let mut looped = pairs.clone();
    looped.extend([(LENGTH / 2, first), (first, second), (second, LENGTH / 2)]);
    let parts = graph_parts(&looped);
    let adjacency = super::adjacency(&parts);
    assert!(super::alternative_chain(&parts, &adjacency, 0, LENGTH, &steps).is_none(), "a loop off the chain is not a second chain");

    // A detour around the last part through one more net is a second chain.
    let detour = LENGTH + 3;
    looped.extend([(LENGTH - 1, detour), (detour, LENGTH)]);
    let parts = graph_parts(&looped);
    let adjacency = super::adjacency(&parts);
    let other = super::alternative_chain(&parts, &adjacency, 0, LENGTH, &steps).expect("the detour is a second chain");
    assert_eq!(other.len(), LENGTH + 1);
    assert_eq!(other[LENGTH - 1..].iter().map(|&(part, _)| part).collect::<Vec<_>>(), [LENGTH + 3, LENGTH + 4]);
}

/// On small graphs of every shape, with parallel parts, loops and dead ends, the parts between
/// two nets are exactly those that some chain without a repeated net uses.
#[test]
fn parts_between_are_those_on_any_chain() {
    /// Add the parts of every chain from `net` to `to` that continues `chain`.
    fn walk(pairs: &[(usize, usize)], net: usize, to: usize, crossed: &mut Vec<usize>, chain: &mut Vec<usize>, found: &mut BTreeSet<usize>) {
        if net == to {
            found.extend(chain.iter().copied());
            return;
        }
        for (part, &(a, b)) in pairs.iter().enumerate() {
            let next = if a == net { b } else { a };
            if (a == net || b == net) && !crossed.contains(&next) {
                crossed.push(next);
                chain.push(part);
                walk(pairs, next, to, crossed, chain, found);
                chain.pop();
                crossed.pop();
            }
        }
    }
    use std::collections::BTreeSet;
    let mut state = 1_u64;
    let mut draw = |below: usize| {
        // A fixed sequence, so a failure repeats.
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % below
    };
    let mut sizes = BTreeSet::new();
    for _ in 0..2_000 {
        let nets = 2 + draw(6);
        let pairs: Vec<_> = (0..draw(11))
            .map(|_| {
                let a = draw(nets);
                (a, (a + 1 + draw(nets - 1)) % nets)
            })
            .collect();
        let mut expected = BTreeSet::new();
        walk(&pairs, 0, 1, &mut vec![0], &mut Vec::new(), &mut expected);
        let between = super::parts_between(&graph_parts(&pairs), 0, 1);
        sizes.insert(expected.len());
        assert_eq!(between.len(), expected.len(), "each part is named once: {pairs:?}");
        assert_eq!(BTreeSet::from_iter(between), expected, "{pairs:?}");
    }
    assert!(sizes.len() > 8, "the graphs cover none, one and many chains: {sizes:?}");
    assert!(super::parts_between(&graph_parts(&[(0, 1)]), 0, 0).is_empty());

    // Every one of many parallel chains counts, not only the first few.
    let wide: Vec<_> = (2..42).flat_map(|net| [(0, net), (net, 1)]).collect();
    assert_eq!(super::parts_between(&graph_parts(&wide), 0, 1).len(), 80);
}
