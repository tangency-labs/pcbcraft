//! Rule areas that let the nets of named pads through, on the routed fixture: three resistors on
//! one shared footprint at x 0, 8 and 16 mm. Pad 2 of each is on ACCEPTED. Pad 1 is on a second
//! net at 0 and 8 mm and has no net at 16 mm.

use super::{Restriction, RuleArea};
use crate::{
    ADD_DRAWING, ADD_VIA, CommandError, Session,
    board::{
        definition::PAD_NET_AREA_FORMAT,
        drc::{Kind, Violation},
        fill::REFILL_ZONES,
        padstack::CopperSelector,
        route::{DEFAULT_BUDGET, Outcome, Posture, Request},
        setup::LayerPurpose,
        track::tests::{copper_layers, route, routed_fixture, view},
        zones::{ADD_ZONE, Connection, Options},
    },
    persistence::{decode_documents, encode_documents},
    schematic::Point,
};
use serde_json::json;
use std::sync::Arc;

const MM: i64 = 1_000_000;

/// A rule area 2 to 3 mm below the footprint's centre and wider than its pads.
fn area(id: &str, disallow: &[Restriction], pads: &[&str]) -> RuleArea {
    let at = |x, y| Point { x_nm: x * MM, y_nm: y * MM };
    RuleArea {
        id: id.into(),
        name: Some(id.to_uppercase()),
        boundary: vec![at(-2, 2), at(2, 2), at(2, 3), at(-2, 3)],
        holes: Vec::new(),
        layers: vec![CopperSelector::Mounting],
        disallow: disallow.to_vec(),
        allow_pad_nets: pads.iter().map(|pad| (*pad).to_owned()).collect(),
    }
}

/// Give the shared footprint these areas, in the format they need.
fn set_areas(s: &mut Session, areas: &[RuleArea]) {
    let mut project = (*s.snapshot().unwrap()).clone();
    for definition in Arc::make_mut(&mut project.board).definitions.values_mut() {
        let definition = Arc::make_mut(definition);
        definition.format = crate::board::definition::write_format(&definition.pads, &definition.non_plated_holes, &definition.artwork, areas).into();
        definition.rule_areas = areas.to_vec();
        definition.validate().unwrap();
    }
    s.open_snapshot(Arc::new(project));
}

/// The centre of a pad of the footprint placed at `x_mm`.
fn pad(s: &Session, x_mm: i64, number: &str) -> Point {
    let placed = view(s).footprints().find(|footprint| footprint.position.x_nm == x_mm * MM).unwrap();
    placed.pads.into_iter().find(|pad| pad.number == number).unwrap().center
}

/// Straight down from a point, through the area and 2 mm beyond it.
fn down(from: Point) -> [Point; 2] {
    [from, Point { x_nm: from.x_nm, y_nm: from.y_nm + 5 * MM }]
}

/// Route on the front from a pad through the area of its own footprint.
fn through(s: &mut Session, x_mm: i64, number: &str) -> Result<u64, CommandError> {
    let (layer, points) = (copper_layers(s)[0], down(pad(s, x_mm, number)));
    route(s, layer, &points)
}

/// A closed board outline around all footprints and areas.
fn outline(s: &mut Session) {
    let corners = [(-5, -5), (25, -5), (25, 35), (-5, 35)].map(|(x, y)| Point { x_nm: x * MM, y_nm: y * MM });
    let layer = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    s.apply(ADD_DRAWING, &json!({"layer": layer, "points": corners, "closed": true, "stroke_nm": 100_000, "expected_revision": s.revision()}))
        .unwrap();
}

/// The rule-area findings of the whole-board check, which the stepped check must match.
fn findings(s: &Session) -> Vec<Violation> {
    let only = |violations: &[Violation]| violations.iter().filter(|v| v.kind == Kind::RuleArea).cloned().collect::<Vec<_>>();
    let found = only(&view(s).check_design(crate::board::drc::Rules::default()).violations);
    let mut job = s.design_check_job(&json!({"board": view(s).target.board})).unwrap();
    while !job.step(1) {}
    assert_eq!(only(&job.take_report().unwrap().violations), found);
    found
}

/// Each placement resolves the pad to its own net. That net passes, every other net and copper
/// without a net is refused, and a pad without a net allows nothing.
#[test]
fn added_tracks_pass_only_on_the_nets_of_the_named_pads() {
    let mut s = routed_fixture();
    set_areas(&mut s, &[area("shield", &[Restriction::Tracks], &["1"])]);
    through(&mut s, 8, "1").expect("the second net is the net of pad 1");
    through(&mut s, 0, "1").expect("the same net on another placement");
    for (x_mm, number) in [(8, "2"), (16, "1"), (16, "2")] {
        let error = through(&mut s, x_mm, number).unwrap_err().to_string();
        assert!(
            error.contains("rule area SHIELD (owner footprint-") && error.contains("which forbids tracks except on the net of pad 1."),
            "{x_mm} mm pad {number}: {error}"
        );
    }
    // On no pad and no other copper, so without a net.
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let loose = [Point { x_nm: 15 * MM, y_nm: 4_500_000 }, Point { x_nm: 17 * MM, y_nm: 4_500_000 }];
    assert!(route(&mut s, front, &loose).is_err());
    route(&mut s, back, &loose).expect("the area is on the front only");

    let project = s.snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    assert_eq!(decode_documents(&documents).unwrap().board, project.board);
}

/// Compound edits judge the copper by the nets it ends up on: a track drawn from an allowed pad
/// passes, and one that a drag joins to a second net does not.
#[test]
fn compound_edits_use_the_final_nets() {
    let mut s = routed_fixture();
    set_areas(&mut s, &[area("shield", &[Restriction::Tracks], &["1"])]);
    let layer = copper_layers(&s)[0];
    let from_pad = |s: &mut Session, number: &str| {
        let points = down(pad(s, 8, number));
        let params = json!({"layer": layer, "width_nm": 200_000, "points": points, "replacements": [], "expected_revision": s.revision()});
        s.apply(crate::ADD_TRACKS, &params)
    };
    let error = from_pad(&mut s, "2").unwrap_err().to_string();
    assert!(error.contains("rule area SHIELD (owner footprint-") && error.contains("which forbids tracks except on the net of pad 1."), "{error}");
    from_pad(&mut s, "1").expect("the new track is on the net of pad 1");

    let [top, low] = down(pad(&s, 8, "1"));
    let track = view(&s).tracks()[0].clone();
    let [_, other] = down(pad(&s, 8, "2"));
    let aside = Point { x_nm: other.x_nm + 2 * MM, y_nm: other.y_nm };
    let target = view(&s).footprints().find(|footprint| footprint.position.x_nm == 8 * MM).unwrap().id;
    let target = view(&s).net_class_target_for_copper(&format!("{target}:2")).unwrap().unwrap();
    s.apply(ADD_VIA, &json!({"at": aside, "target": target, "expected_revision": s.revision()})).unwrap();
    let drag = |s: &mut Session, end: Point| {
        let ends = if track.start == low { [end, top] } else { [top, end] };
        let params = json!({"mode": "highlight", "tracks": [{"track": track.id, "start": ends[0], "end": ends[1]}],
            "allow_copper_collisions": true, "expected_revision": s.revision()});
        s.apply(crate::RESHAPE_TRACKS, &params)
    };
    let error = drag(&mut s, aside).unwrap_err().to_string();
    assert!(error.contains("rule area SHIELD"), "joined to the net of pad 2: {error}");
    drag(&mut s, Point { x_nm: low.x_nm - MM, y_nm: low.y_nm }).expect("still only on the net of pad 1");
}

/// The accepted nets are indexed once however many placements have an exception, and not at all
/// without one.
#[test]
fn exceptions_share_one_net_index() {
    use crate::board::update::TERMINAL_NET_INDEX_BUILDS as BUILDS;
    let mut s = routed_fixture();
    for (pads, builds) in [(&["1"][..], 1), (&[][..], 0)] {
        set_areas(&mut s, &[area("shield", &[Restriction::Tracks], pads)]);
        let before = BUILDS.get();
        assert_eq!(super::placed(view(&s), |_| true).unwrap().len(), 3);
        assert_eq!(BUILDS.get() - before, builds, "{pads:?}");
    }
}

/// An overlapping area without the exception keeps vias out of the net that may route there.
#[test]
fn an_overlapping_area_keeps_vias_out() {
    let mut s = routed_fixture();
    set_areas(&mut s, &[area("shield", &[Restriction::Tracks], &["2"]), area("vias", &[Restriction::Vias], &[])]);
    through(&mut s, 8, "2").unwrap();
    let from = pad(&s, 8, "2");
    let at = Point { x_nm: from.x_nm, y_nm: 4_500_000 };
    let error = s.execute(ADD_VIA, &json!({"at": at, "expected_revision": s.revision()})).unwrap_err().to_string();
    assert!(error.contains("rule area VIAS") && error.contains("which forbids vias."), "{error}");
    set_areas(&mut s, &[area("shield", &[Restriction::Tracks, Restriction::Vias], &["2"])]);
    s.execute(ADD_VIA, &json!({"at": at, "expected_revision": s.revision()})).expect("one area with both lets the via through too");
}

/// The design check reports existing copper in the area unless it is on an allowed net.
#[test]
fn the_design_check_reports_only_other_nets() {
    let mut s = routed_fixture();
    outline(&mut s);
    through(&mut s, 8, "1").unwrap();
    through(&mut s, 8, "2").unwrap();
    let on = |s: &Session, number: &str| {
        let start = pad(s, 8, number);
        view(s).tracks().iter().find(|track| track.start == start || track.end == start).unwrap().id.to_string()
    };
    for (allowed, other) in [("1", "2"), ("2", "1")] {
        set_areas(&mut s, &[area("shield", &[Restriction::Tracks], &[allowed])]);
        let found = findings(&s);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].items[1], on(&s, other));
        assert!(found[0].message.ends_with(&format!("rule area SHIELD, which allows only the net of pad {allowed}.")), "{}", found[0].message);
    }
    set_areas(&mut s, &[area("shield", &[Restriction::Tracks], &["1", "2"])]);
    assert!(findings(&s).is_empty());
}

/// A pour on an allowed net fills the area. A pour on another net is clipped around it.
#[test]
fn a_pour_enters_only_on_an_allowed_net() {
    let mut s = routed_fixture();
    outline(&mut s);
    let placed = view(&s).footprints().find(|footprint| footprint.position.x_nm == 8 * MM).unwrap().id;
    let target = view(&s).net_class_target_for_copper(&format!("{placed}:2")).unwrap().unwrap();
    let corners = [(-4, -4), (24, -4), (24, 34), (-4, 34)].map(|(x, y)| Point { x_nm: x * MM, y_nm: y * MM });
    let options = Options { connection: Connection::Solid, ..Options::default() };
    let params = json!({"target": target, "layer": copper_layers(&s)[0], "points": corners, "options": options, "expected_revision": s.revision()});
    s.apply(ADD_ZONE, &params).unwrap();
    for (pads, poured) in [(&["2"][..], true), (&["1"][..], false), (&["1", "2"][..], true)] {
        set_areas(&mut s, &[area("shield", &[Restriction::Pours], pads)]);
        s.execute(REFILL_ZONES, &json!({})).unwrap();
        let fill = crate::board::fill::compute(view(&s)).unwrap();
        for x_mm in [0, 8, 16] {
            let inside = fill.zones[0].islands.iter().any(|island| island.region.contains([x_mm * MM, 4_500_000]).unwrap() == Some(true));
            assert_eq!(inside, poured, "{pads:?} at {x_mm} mm");
        }
    }
}

/// The route preview goes straight through on an allowed net and not on another.
#[test]
fn route_planning_uses_the_same_exception() {
    let mut s = routed_fixture();
    outline(&mut s);
    set_areas(&mut s, &[area("shield", &[Restriction::Tracks], &["2"])]);
    let query = s.clearance_query_with_rules(view(&s).target, &json!({})).unwrap();
    for (number, straight) in [("2", true), ("1", false)] {
        let [head, target] = down(pad(&s, 8, number));
        let request = Request {
            mode: Default::default(),
            merge_same_net: false,
            fixed: Vec::new(),
            head,
            target,
            layer: copper_layers(&s)[0],
            origin: None,
            width_nm: 200_000,
            posture: Posture::Diagonal,
            flipped: false,
            previous: Vec::new(),
        };
        let plan = s.plan_route(&query, &request, DEFAULT_BUDGET, &|| false).unwrap();
        assert_eq!(plan.outcome == Outcome::Reached && plan.points == [head, target], straight, "pad {number}: {plan:?}");
    }
}

/// An exception names distinct existing pads, on an area that forbids some copper.
#[test]
fn an_exception_needs_pads_and_a_copper_restriction() {
    let mut definition = (*crate::board::definition::basic_components("resistor-0402").unwrap()).clone();
    definition.format = PAD_NET_AREA_FORMAT.into();
    for (restrictions, pads, reason) in [
        (&[Restriction::Tracks][..], &["1", "9"][..], "allows the net of pad \"9\", which the footprint does not have"),
        (&[Restriction::Tracks][..], &["1", "1"][..], "names pad 1 twice"),
        (&[Restriction::Footprints][..], &["1"][..], "forbids no copper"),
    ] {
        definition.rule_areas = vec![area("shield", restrictions, pads)];
        let error = definition.validate().unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
    definition.rule_areas = vec![area("shield", &[Restriction::Tracks, Restriction::Footprints], &["1", "2"])];
    definition.validate().unwrap();
    assert_eq!(super::pad_nets_text(&["1", "2", "3", "4", "5", "6"].map(String::from)).unwrap(), "the nets of pads 1, 2, 3, 4 and 2 more");
}

/// Without castellated pads an exception selects format 24. A footprint without one keeps format 22.
#[test]
fn an_exception_needs_and_keeps_format_24() {
    use crate::board::definition::{CURRENT_FORMAT, read_saved, write_format, write_saved};
    let mut definition = (*crate::board::definition::basic_components("resistor-0402").unwrap()).clone();
    definition.rule_areas = vec![area("shield", &[Restriction::Tracks], &[])];
    assert_eq!(write_format(&definition.pads, &definition.non_plated_holes, &definition.artwork, &definition.rule_areas), CURRENT_FORMAT);
    definition.format = CURRENT_FORMAT.into();
    let plain = write_saved(&definition).unwrap();
    assert!(!String::from_utf8(plain).unwrap().contains("allow_pad_nets"));

    definition.rule_areas = vec![area("shield", &[Restriction::Tracks], &["1"])];
    assert!(write_saved(&definition).unwrap_err().contains(PAD_NET_AREA_FORMAT));
    definition.format = write_format(&definition.pads, &definition.non_plated_holes, &definition.artwork, &definition.rule_areas).into();
    assert_eq!(definition.format, PAD_NET_AREA_FORMAT);
    let bytes = write_saved(&definition).unwrap();
    assert_eq!(*read_saved(&bytes).unwrap(), definition);

    definition.rule_areas[0].allow_pad_nets.clear();
    assert!(write_saved(&definition).unwrap_err().contains("requires a rule area that allows pad nets"));
}
