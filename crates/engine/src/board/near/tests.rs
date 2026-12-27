//! Intent-based placement next to a pad, on command-built boards.
use super::*;
use crate::{
    CONNECT_PINS, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::{FootprintDefinition, GraphicPurpose, Source, USER_ARTWORK_FORMAT, basic_components},
        drc::tests::outline_square,
        footprint_rule_area::{Restriction, RuleArea},
        padstack::CopperSelector,
        track::tests::view,
    },
    edits::{CommittedEdit, EditObserver},
};
use std::sync::Mutex;

/// A bundled definition as the fixture places it.
fn bundled(id: &str) -> FootprintDefinition {
    (*basic_components(id).unwrap()).clone()
}

/// A board with one placed part per `(definition, x_nm, y_nm)`, in order, and the first
/// part's pin 2 connected to the second part's pin 2. Returns the placed footprint IDs in the
/// same order.
fn board_with(parts: Vec<(FootprintDefinition, i64, i64)>) -> (Session, Vec<String>) {
    let (mut session, symbols, footprints) = unwired_board(parts, &json!({"1":"1","2":"2"}));
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    (session, footprints)
}

/// A board with one placed, unwired part per `(definition, x_nm, y_nm)`, in order, each
/// definition seeded into the board before its assignment with the terminal-to-pad `mapping`.
/// Returns the session, the symbol IDs and the placed footprint IDs in the same order.
fn unwired_board(parts: Vec<(FootprintDefinition, i64, i64)>, mapping: &Value) -> (Session, Vec<Value>, Vec<String>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    for index in 0..parts.len() as i64 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let mut footprints = Vec::new();
    for ((_, component), (definition, x, y)) in symbols.iter().zip(parts) {
        // Assignment retains only used definitions, so each is seeded just before its own assignment.
        let mut project = session.project().unwrap().clone();
        Arc::make_mut(&mut project.board).definitions.insert(definition.key(), Arc::new(definition.clone()));
        session.open_snapshot(Arc::new(project));
        let component = format!("component-{component}");
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component":component,"library":definition.library,"definition":definition.id,
                    "definition_revision":definition.revision,"mapping":mapping,"expected_revision":session.revision()}),
            )
            .unwrap();
        session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":x,"y_nm":y,"expected_revision":session.revision()})).unwrap();
        footprints.push(view(&session).footprints().find(|footprint| footprint.component == component).unwrap().id);
    }
    (session, symbols.iter().map(|(symbol, _)| json!(symbol)).collect(), footprints)
}

/// A board with a 1206 part standing in for an IC (`anchor`), a capacitor (`cap`) whose pin 2
/// shares the anchor's pin 2 net, and a spare part (`other`), placed far apart.
fn fixture_with(cap: FootprintDefinition, other: FootprintDefinition) -> (Session, String, String, String) {
    let (session, footprints) = board_with(vec![(bundled("resistor-1206"), 0, 0), (cap, 30_000_000, 0), (other, 60_000_000, 0)]);
    let [anchor, cap, other] = footprints.try_into().unwrap();
    (session, anchor, cap, other)
}

/// The fixture with a bundled 0402 capacitor and a bundled 0402 resistor as the spare part.
fn fixture() -> (Session, String, String, String) {
    fixture_with(bundled("capacitor-0402"), bundled("resistor-0402"))
}

/// An original variant of a bundled definition under a test library and the given ID.
fn variant(from: &str, id: &str, change: impl FnOnce(&mut FootprintDefinition)) -> FootprintDefinition {
    let mut definition = bundled(from);
    definition.library = "near-pad-tests".into();
    definition.id = id.into();
    definition.source =
        Source { kind: "original".into(), reference: "Original near-pad test geometry".into(), locator: "Command-built test fixture".into() };
    change(&mut definition);
    definition.validate().unwrap();
    definition
}

/// A 0402 capacitor without courtyard graphics.
fn bare_capacitor() -> FootprintDefinition {
    variant("capacitor-0402", "bare-capacitor", |definition| {
        definition.graphics.retain(|graphic| graphic.purpose != GraphicPurpose::Courtyard);
        definition.artwork.retain(|artwork| artwork.purpose != GraphicPurpose::Courtyard);
    })
}

/// A 0402 resistor that owns a 6 mm square "Fence" rule area forbidding footprints.
fn fenced_resistor() -> FootprintDefinition {
    variant("resistor-0402", "fenced-resistor", |definition| {
        let corner = |x_nm, y_nm| Point { x_nm, y_nm };
        definition.format = USER_ARTWORK_FORMAT.into();
        definition.rule_areas = vec![RuleArea {
            id: "fence".into(),
            name: Some("Fence".into()),
            boundary: vec![
                corner(-3_000_000, -3_000_000),
                corner(3_000_000, -3_000_000),
                corner(3_000_000, 3_000_000),
                corner(-3_000_000, 3_000_000),
            ],
            holes: Vec::new(),
            layers: vec![CopperSelector::Mounting],
            disallow: vec![Restriction::Footprints],
            allow_pad_nets: Vec::new(),
        }];
    })
}

/// The pad of `footprint` with the largest X: the anchor pad on its right-hand end.
fn right_pad(session: &Session, footprint: &str) -> (String, Point) {
    let pad = view(session).footprint(footprint).unwrap().pads.into_iter().max_by_key(|pad| pad.center.x_nm).unwrap();
    (pad.number, pad.center)
}

fn courtyard(session: &Session, footprint: &str) -> [i64; 4] {
    courtyard_bounds(&view(session).footprint(footprint).unwrap()).unwrap()
}

fn place(session: &mut Session, params: Value) -> Result<Value, CommandError> {
    let mut params = params;
    params["expected_revision"] = json!(session.revision());
    session.execute(PLACE_NEAR_PAD, &params)
}

/// A capacitor placed to the right of the anchor's pad 2 keeps exactly the requested
/// courtyard gap, lines its pad on the shared net up with the anchor pad, reports where it went
/// and is undone in one step.
#[test]
fn a_capacitor_lands_beside_the_supply_pad_with_the_requested_gap_and_undoes_in_one_step() {
    let (mut session, anchor, cap, _) = fixture();
    let (pad, center) = right_pad(&session, &anchor);
    let before = session.revision();
    let original = view(&session).footprint(&cap).unwrap().position;
    let reply =
        place(&mut session, json!({"footprint":cap,"anchor_footprint":anchor,"anchor_pad":pad,"direction":"right","gap_nm":200_000,"rotation":90}))
            .unwrap();
    assert_eq!(session.revision(), before + 1);
    assert_eq!(reply["placement"]["direction"], "right");
    assert_eq!(reply["placement"]["aligned_pad"], "2");
    assert_eq!(courtyard(&session, &cap)[0], courtyard(&session, &anchor)[2] + 200_000);
    let placed = view(&session).footprint(&cap).unwrap();
    assert_eq!(placed.rotation, 90);
    assert_eq!(reply["placement"]["x_nm"], placed.position.x_nm);
    let aligned = placed.pads.iter().find(|candidate| candidate.number == "2").unwrap();
    assert_eq!(aligned.center.y_nm, center.y_nm);
    assert_eq!(aligned.net, view(&session).footprint(&anchor).unwrap().pads.into_iter().find(|p| p.number == pad).unwrap().net);
    assert!(view(&session).placement_conflicts(&cap).is_empty());
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&session).footprint(&cap).unwrap().position, original);
    assert_eq!(view(&session).footprint(&cap).unwrap().rotation, 0);
}

/// A spot taken by another courtyard is refused with the blocker named, leaving the revision
/// unchanged; `auto` then takes the nearest free direction instead.
#[test]
fn a_blocked_spot_is_refused_and_auto_picks_a_free_side() {
    let (mut session, anchor, cap, other) = fixture();
    let (pad, _) = right_pad(&session, &anchor);
    let request = json!({"footprint":cap,"anchor_footprint":anchor,"anchor_pad":pad,"direction":"right"});
    // Find the right-hand spot, take it back, and park the spare part there.
    let spot = place(&mut session, request.clone()).unwrap()["placement"].clone();
    session.apply("edit.undo", &json!({})).unwrap();
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":other,"x_nm":spot["x_nm"],"y_nm":spot["y_nm"],"rotation":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.revision();
    let error = place(&mut session, request.clone()).unwrap_err();
    assert!(
        matches!(&error, CommandError::Unavailable(message) if message.contains("right: courtyard overlaps") && message.contains(&other)),
        "{error:?}"
    );
    assert_eq!(session.revision(), before);

    let mut auto = request;
    auto["direction"] = json!("auto");
    let reply = place(&mut session, auto).unwrap();
    assert_ne!(reply["placement"]["direction"], "right");
    assert_eq!(session.revision(), before + 1);
    assert!(view(&session).placement_conflicts(&cap).is_empty());
}

/// An unknown pad and self-anchoring are refused before anything moves.
#[test]
fn bad_anchors_are_refused() {
    let (mut session, anchor, cap, _) = fixture();
    let before = session.revision();
    let missing = place(&mut session, json!({"footprint":cap,"anchor_footprint":anchor,"anchor_pad":"9"})).unwrap_err();
    assert!(matches!(missing, CommandError::NotFound(message) if message.contains("has no pad 9")));
    let own = place(&mut session, json!({"footprint":cap,"anchor_footprint":cap,"anchor_pad":"1"})).unwrap_err();
    assert!(matches!(own, CommandError::InvalidParams(_)));
    assert_eq!(session.revision(), before);
}

/// The right-hand spot of the fixture's capacitor, found by placing it and undoing.
fn right_spot(session: &mut Session, anchor: &str, cap: &str) -> (i64, i64) {
    let (pad, _) = right_pad(session, anchor);
    let reply = place(session, json!({"footprint":cap,"anchor_footprint":anchor,"anchor_pad":pad,"direction":"right"})).unwrap();
    session.apply("edit.undo", &json!({})).unwrap();
    (reply["placement"]["x_nm"].as_i64().unwrap(), reply["placement"]["y_nm"].as_i64().unwrap())
}

/// Assert that placing `footprint` right of the anchor's right pad is refused with `reason`
/// and changes nothing.
fn refused_right(session: &mut Session, anchor: &str, footprint: &str, reason: &str) {
    let (pad, _) = right_pad(session, anchor);
    let before = session.revision();
    let error = place(session, json!({"footprint":footprint,"anchor_footprint":anchor,"anchor_pad":pad,"direction":"right"})).unwrap_err();
    assert!(matches!(&error, CommandError::Unavailable(message) if message.contains(&format!("right: {reason}"))), "{error:?}");
    assert_eq!(session.revision(), before);
}

/// A spot past a closed board outline is refused, measured by the courtyard or, for a part
/// without one, by the pad copper that positioned it.
#[test]
fn a_spot_off_the_board_is_refused_with_or_without_a_courtyard() {
    let (mut session, anchor, cap, _) = fixture();
    outline_square(&mut session, -6, -6, 8);
    refused_right(&mut session, &anchor, &cap, "courtyard leaves the board");
    let (mut session, anchor, cap, _) = fixture_with(bare_capacitor(), bundled("resistor-0402"));
    outline_square(&mut session, -6, -6, 8);
    refused_right(&mut session, &anchor, &cap, "pad copper leaves the board");
}

/// A board outline that a footprint cut-out leaves unresolved refuses every spot, naming the
/// outline error, as DRC refuses all copper on such a board.
#[test]
fn an_unresolved_outline_cut_out_refuses_every_spot() {
    let notched = variant("resistor-0402", "notched-resistor", |definition| {
        let corner = |x_nm, y_nm| Point { x_nm, y_nm };
        definition.format = USER_ARTWORK_FORMAT.into();
        definition.outline_cutouts =
            vec![vec![corner(-1_000_000, -1_000_000), corner(1_000_000, -1_000_000), corner(1_000_000, 1_000_000), corner(-1_000_000, 1_000_000)]];
    });
    let (mut session, anchor, cap, _) = fixture_with(bundled("capacitor-0402"), notched);
    // The board's right edge runs through the spare part's cut-out at x = 60 mm.
    outline_square(&mut session, -10, -10, 70);
    refused_right(&mut session, &anchor, &cap, "board outline cannot be checked: Invalid footprint cutout placement");
}

/// A spot inside another part's rule area that forbids footprints is refused, and so is a spot
/// where the moved part's own rule area would cover another courtyard.
#[test]
fn footprint_rule_areas_refuse_spots_both_ways() {
    let (mut session, anchor, cap, fenced) = fixture_with(bundled("capacitor-0402"), fenced_resistor());
    let (x, y) = right_spot(&mut session, &anchor, &cap);
    // Clear of the capacitor's courtyard, but its fence covers the spot.
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":fenced,"x_nm":x + 2_500_000,"y_nm":y,"rotation":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    refused_right(&mut session, &anchor, &cap, "Footprint courtyard overlaps");
    let (pad, _) = right_pad(&session, &anchor);
    let error = place(&mut session, json!({"footprint":cap,"anchor_footprint":anchor,"anchor_pad":pad,"direction":"right"})).unwrap_err();
    assert!(error.to_string().contains("Fence"), "{error}");

    let (mut session, anchor, _, fenced) = fixture_with(bundled("capacitor-0402"), fenced_resistor());
    refused_right(&mut session, &anchor, &fenced, &format!("R1 ({anchor}) would be inside this part's rule area: Footprint courtyard overlaps"));
}

#[derive(Debug, Default)]
struct Log(Mutex<Vec<(String, u64)>>);

impl EditObserver for Log {
    fn opened(&self, _: Arc<Project>) {}

    fn committed(&self, edit: CommittedEdit) {
        self.0.lock().unwrap().push((edit.command, edit.revision));
    }
}

/// Each accepted placement reaches the edit observer once, through `apply` and `execute` alike.
#[test]
fn the_edit_observer_hears_each_placement_once() {
    let (mut session, anchor, cap, _) = fixture();
    let (pad, _) = right_pad(&session, &anchor);
    let log = Arc::new(Log::default());
    session.observe_edits(Some(log.clone()));
    let request = |session: &Session, direction: &str| json!({"footprint":cap,"anchor_footprint":anchor,"anchor_pad":pad,"direction":direction,"expected_revision":session.revision()});
    session.apply(PLACE_NEAR_PAD, &request(&session, "right")).unwrap();
    let applied = session.revision();
    session.execute(PLACE_NEAR_PAD, &request(&session, "left")).unwrap();
    let executed = session.revision();
    let events = log.0.lock().unwrap().clone();
    assert_eq!(events, vec![(PLACE_NEAR_PAD.to_owned(), applied), (PLACE_NEAR_PAD.to_owned(), executed)]);
}

/// A 0402 resistor with 128 small rule areas forbidding footprints, each a 0.1 mm square in
/// the left half of an anchor placed `offset` away from the resistor's origin.
fn blocking_resistor(offset: Point) -> FootprintDefinition {
    variant("resistor-0402", "blocking-resistor", |definition| {
        definition.format = USER_ARTWORK_FORMAT.into();
        definition.rule_areas = (0..128_i64)
            .map(|index| {
                let (x, y) = (offset.x_nm - 1_000_000 + (index % 8) * 50_000, offset.y_nm - 300_000 + (index / 8) * 30_000);
                let corner = |dx, dy| Point { x_nm: x + dx, y_nm: y + dy };
                RuleArea {
                    id: format!("block-{index}"),
                    name: Some(format!("Block {index}")),
                    boundary: vec![corner(0, 0), corner(100_000, 0), corner(100_000, 100_000), corner(0, 100_000)],
                    holes: Vec::new(),
                    layers: vec![CopperSelector::Mounting],
                    disallow: vec![Restriction::Footprints],
                    allow_pad_nets: Vec::new(),
                }
            })
            .collect();
    })
}

/// More than a findings page of other parts' rule areas over the anchor, sorting before the
/// moved part's own area, cannot hide that the move would bring that area over the anchor.
#[test]
fn many_unrelated_rule_areas_cannot_hide_the_moved_parts_own_area() {
    let blocker_at = Point { x_nm: 0, y_nm: -20_000_000 };
    let blocker = blocking_resistor(Point { x_nm: -blocker_at.x_nm, y_nm: -blocker_at.y_nm });
    let mut parts = vec![(bundled("resistor-1206"), 0, 0), (bundled("capacitor-0402"), 30_000_000, 0)];
    parts.extend((0..12).map(|_| (blocker.clone(), blocker_at.x_nm, blocker_at.y_nm)));
    parts.push((fenced_resistor(), 60_000_000, 0));
    let (mut session, footprints) = board_with(parts);
    let (anchor, fenced) = (&footprints[0], footprints.last().unwrap());
    let before_fenced = footprints[2..footprints.len() - 1].iter().filter(|owner| owner.as_str() < fenced.as_str()).count() * 128;
    assert!(before_fenced > 1000, "only {before_fenced} unrelated hits sort before {fenced}");
    refused_right(&mut session, anchor, fenced, &format!("R1 ({anchor}) would be inside this part's rule area: Footprint courtyard overlaps"));
}

/// A 0402 resistor with a second land per terminal, 1 mm below the first: terminal 1 maps to
/// pads 1 and 3, terminal 2 to pads 2 and 4.
fn doubled_resistor() -> FootprintDefinition {
    variant("resistor-0402", "doubled-resistor", |definition| {
        let extra: Vec<_> = definition
            .pads
            .iter()
            .map(|pad| {
                let mut copy = pad.clone();
                copy.number = if pad.number == "1" { "3".into() } else { "4".into() };
                copy.center.y_nm += 1_000_000;
                copy
            })
            .collect();
        definition.pads.extend(extra);
    })
}

/// Two unwired parts whose multi-pad terminals each form a separate accepted membership all
/// display `Unconnected`. A shared display name is not a shared net: the turned part aligns its
/// origin with the anchor pad and reports no aligned pad.
#[test]
fn separate_unconnected_memberships_align_the_origin() {
    let parts = vec![(doubled_resistor(), 0, 0), (doubled_resistor(), 30_000_000, 0)];
    let (mut session, _, footprints) = unwired_board(parts, &json!({"1":["1","3"],"2":["2","4"]}));
    session.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let [anchor, moved] = footprints.try_into().unwrap();
    let anchor_pad = view(&session).footprint(&anchor).unwrap().pads.into_iter().find(|pad| pad.number == "2").unwrap();
    let moved_pads = view(&session).footprint(&moved).unwrap().pads;
    // The reproduction depends on equal display names over distinct memberships.
    assert_eq!(anchor_pad.net.as_deref(), Some("Unconnected"));
    assert!(moved_pads.iter().all(|pad| pad.net.as_deref() == Some("Unconnected") && pad.net_membership.is_some()));
    assert!(moved_pads.iter().all(|pad| pad.net_membership != anchor_pad.net_membership));

    // The gap keeps the lands outside each courtyard clear of the other part's copper.
    let request = json!({"footprint":moved,"anchor_footprint":anchor,"anchor_pad":"2","direction":"right","rotation":90,"gap_nm":3_000_000});
    let reply = place(&mut session, request).unwrap();
    assert_eq!(reply["placement"]["aligned_pad"], Value::Null);
    assert_eq!(view(&session).footprint(&moved).unwrap().position.y_nm, anchor_pad.center.y_nm);
}

/// The moved part's pads: the largest X of every effective copper land, and of the shared
/// default lands alone.
fn right_edges(session: &Session, footprint: &str) -> (i64, i64) {
    let pads = view(session).footprint(footprint).unwrap().pads;
    let effective = pads.iter().flat_map(|pad| pad.copper_lands().flat_map(|land| land.corners)).map(|p| p.x_nm).max().unwrap();
    let default = pads.iter().flat_map(|pad| pad.copper.unwrap()).map(|p| p.x_nm).max().unwrap();
    (effective, default)
}

/// A part without a courtyard is measured by its effective copper: a 4 mm mounting-layer land
/// override on pad 2 decides where the part goes on the anchor's left, and a board edge that
/// clears the shared lands but crosses the override refuses the right-hand spot.
#[test]
fn a_pad_stack_override_positions_the_part_and_keeps_it_on_the_board() {
    use crate::board::{
        definition::PadShape,
        padstack::{CopperOverride, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
        setup::LayerPurpose,
    };
    let (mut session, anchor, cap, _) = fixture_with(bare_capacitor(), bundled("resistor-0402"));
    let mut pad = view(&session).pad_properties(&cap, "2").unwrap().effective.clone();
    let geometry = LandGeometry { width_nm: 4_000_000, height_nm: 4_000_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 };
    let land = OffsetLand { geometry, offset: Point { x_nm: 1_500_000, y_nm: 0 } };
    pad.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land } }],
        ..PadStack::default()
    }));
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":cap,"pad":"2","properties":pad,"expected_revision":session.revision()})).unwrap();

    let (pad_number, _) = right_pad(&session, &anchor);
    place(&mut session, json!({"footprint":cap,"anchor_footprint":anchor,"anchor_pad":pad_number,"direction":"left"})).unwrap();
    let (effective, default) = right_edges(&session, &cap);
    assert!(effective > default + 2_000_000, "the override reaches past the shared lands");
    assert_eq!(effective, courtyard(&session, &anchor)[0]);
    session.apply("edit.undo", &json!({})).unwrap();

    let (x, _) = right_spot(&mut session, &anchor, &cap);
    let offset = x - view(&session).footprint(&cap).unwrap().position.x_nm;
    let (effective, default) = right_edges(&session, &cap);
    let (effective, default) = (effective + offset, default + offset);
    // The edge clears the shared lands by 1 mm, but the override crosses it.
    let edge = default + 1_000_000;
    assert!(edge < effective);
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points =
        [(-20_000_000, -20_000_000), (edge, -20_000_000), (edge, 20_000_000), (-20_000_000, 20_000_000)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    session.apply(crate::ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"expected_revision":session.revision()})).unwrap();
    refused_right(&mut session, &anchor, &cap, "pad copper leaves the board");
}

/// Without inspection the reply still carries the placement beside the move feedback every
/// footprint move reports, and the free spot it chose has no courtyard overlaps. The command
/// declares no `dry_run`, so one is refused without moving anything.
#[test]
fn an_uninspected_placement_reports_placement_dragged_tracks_and_courtyard_overlaps() {
    let (mut session, anchor, cap, _) = fixture();
    let (pad, _) = right_pad(&session, &anchor);
    let request = json!({"footprint":cap,"anchor_footprint":anchor,"anchor_pad":pad,"direction":"right"});
    let mut dry = request.clone();
    dry["dry_run"] = json!(true);
    dry["expected_revision"] = json!(session.revision());
    let before = session.revision();
    assert!(matches!(session.execute_without_inspection(PLACE_NEAR_PAD, &dry), Err(CommandError::InvalidParams(_))));
    assert_eq!(session.revision(), before);
    let mut params = request;
    params["expected_revision"] = json!(before);
    let reply = session.execute_without_inspection(PLACE_NEAR_PAD, &params).unwrap();
    assert_eq!(session.revision(), before + 1);
    assert_eq!(reply["placement"]["direction"], "right");
    assert_eq!(reply["dragged_tracks"]["count"], 0);
    assert_eq!(reply["courtyard_overlaps"]["count"], 0);
    assert!(reply.get("project").is_none() && reply.get("dry_run").is_none(), "{reply}");
}
