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
    set_areas_checked(s, areas, true);
}

/// Give the shared footprint these areas, validating the definition only when `check` is set;
/// unchecked, it holds areas as a library saved before the zone minimum area could.
fn set_areas_checked(s: &mut Session, areas: &[RuleArea], check: bool) {
    let mut project = (*s.snapshot().unwrap()).clone();
    for definition in Arc::make_mut(&mut project.board).definitions.values_mut() {
        let definition = Arc::make_mut(definition);
        definition.format = crate::board::definition::write_format(&definition.pads, &definition.non_plated_holes, &definition.artwork, areas).into();
        definition.rule_areas = areas.to_vec();
        if check {
            definition.validate().unwrap();
        }
    }
    s.open_snapshot(Arc::new(project));
}

/// Apply the restriction after routing; editing through an existing area is refused.
pub(in crate::board) fn report_board() -> Session {
    let mut s = routed_fixture();
    through(&mut s, 8, "1").unwrap();
    set_areas(&mut s, &[area("shield", &[Restriction::Tracks], &[])]);
    s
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

/// Placing a restriction over an old run must not prevent trimming it. All three
/// detour legs miss the areas, but both exact tails still cross a restriction.
#[test]
fn exact_split_tails_keep_preexisting_rule_area_overlap() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let origin = view(&s).footprints().find(|fp| fp.position.x_nm == 0).unwrap().position;
    let at = |x: i64, y: i64| Point { x_nm: x * MM, y_nm: origin.y_nm + (y + 5) * MM };
    route(&mut s, layer, &[at(0, 0), at(20, 0)]).unwrap();
    let original = view(&s).tracks()[0].id;
    let mut shield = area("shield", &[Restriction::Tracks], &[]);
    shield.boundary = [(900_000, -100_000), (1_100_000, -100_000), (1_100_000, 100_000), (900_000, 100_000)]
        .map(|(x_nm, dy)| Point { x_nm, y_nm: 5 * MM + dy })
        .to_vec();
    set_areas(&mut s, &[shield]);
    let error = super::refuse_added_copper(view(&s), &[original].into()).unwrap_err().to_string();
    assert!(error.contains("rule area SHIELD"), "fixture must already violate the rule: {error}");
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    for dry_run in [true, false] {
        let params = json!({"layer":layer, "points":[at(4,0),at(4,5),at(16,5),at(16,0)], "width_nm":250_000,
            "remove_loops":true, "dry_run":dry_run, "expected_revision":revision});
        let result = s.execute(crate::ADD_TRACKS, &params).unwrap();
        let report = &result["loop_removal"];
        assert_eq!(report["removed_tracks"], json!([original]));
        let split = &report["split_tracks"][0];
        assert_eq!(split["original"], json!(original));
        let tails = split["kept_tracks"].as_array().unwrap();
        assert_eq!(tails.len(), 2);
        if dry_run {
            assert_eq!(s.revision(), revision);
            assert_eq!(s.snapshot().unwrap().board, before.board);
        } else {
            assert_eq!(s.revision(), revision + 1);
            for ends in [[at(0, 0), at(4, 0)], [at(16, 0), at(20, 0)]] {
                assert!(view(&s).tracks().iter().any(|t| tails.contains(&json!(t.id)) && ends.contains(&t.start) && ends.contains(&t.end)));
            }
        }
    }
}

/// Isolate the gate shared by preview and apply: an exact tail that loses the
/// connection to pad 2 must fail even behind an unchanged, overlapping violation.
#[test]
fn exact_split_tail_cannot_lose_a_pad_net_exception() {
    use super::{AddedCopper, CopperKeepouts};
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let start = pad(&s, 0, "2");
    let at = |dy| Point { x_nm: start.x_nm, y_nm: start.y_nm + dy * MM };
    route(&mut s, layer, &[start, at(6)]).unwrap();
    set_areas(&mut s, &[area("old", &[Restriction::Tracks], &[]), area("shield", &[Restriction::Tracks], &["2"])]);
    let before = view(&s);
    let original = &before.tracks()[0];
    let keepouts = CopperKeepouts::forbidding(before, &[Restriction::Tracks]).unwrap();
    let source = AddedCopper::new(before);
    for (from, lost) in [(0, false), (1, true)] {
        let mut candidate = s.project().unwrap().clone();
        let tail = &mut Arc::make_mut(&mut candidate.board).tracks[0];
        tail.id = crate::fresh_id().unwrap();
        tail.start = at(from);
        tail.end = at(4);
        let after = candidate.board_view(before.target).unwrap();
        let result = AddedCopper::new(after).refuse_split_tail(&keepouts, &after.tracks()[0], &source, original);
        if lost {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("rule area SHIELD") && error.contains("except on the net of pad 2"), "{error}");
        } else {
            result.unwrap();
        }
    }
}

/// Rounding the split moves the tail into a track exclusion by 0.28 nm. Check
/// preview and apply, including a one-nanometre gap control, layer and net exceptions.
#[test]
fn rounded_split_tails_obey_placed_track_areas() {
    for (shift_y, side, allowed_pad, forbidden) in
        [(0, 0, None, true), (1, 0, None, false), (0, 1, None, false), (0, 0, Some("1"), true), (0, 0, Some("2"), false)]
    {
        let mut s = routed_fixture();
        let layers = copper_layers(&s);
        let layer = layers[side];
        let origin = view(&s).footprints().find(|fp| fp.position.x_nm == 0).unwrap().position;
        let mut start = pad(&s, 0, "2");
        if allowed_pad.is_none() {
            start.y_nm += 5 * MM; // Away from pads, so the route has no net.
        }
        let at = |x, y| Point { x_nm: start.x_nm + x, y_nm: start.y_nm + y };
        // An unrelated old violation at the third placement must not block this edit.
        route(&mut s, layers[0], &[at(18_200_000, 800_000), at(18_200_000, 1_500_000)]).unwrap();
        let mut shield = area("shield", &[Restriction::Tracks], allowed_pad.as_slice());
        shield.boundary = [(2_100_010, 1_010_421), (2_400_010, 1_135_421), (2_400_010, 1_335_421), (2_100_010, 1_210_421)]
            .map(|(x, y)| at(x - origin.x_nm, y - origin.y_nm + shift_y))
            .to_vec();
        set_areas(&mut s, &[shield]);
        let end = at(12_000_000, 5_000_000);
        route(&mut s, layer, &[start, end]).expect("original clears the area by 2/13 nm");
        let old = view(&s).tracks().iter().find(|t| t.start == start || t.end == start).unwrap().id;
        let points = [at(2_650_001, 914_586), at(3_150_001, -285_414), end];
        let before = s.snapshot().unwrap();
        let revision = s.revision();
        for dry_run in [true, false] {
            let params =
                json!({"layer":layer, "points":points, "width_nm":250_000, "remove_loops":true, "dry_run":dry_run, "expected_revision":revision});
            let result = s.execute(crate::ADD_TRACKS, &params);
            if forbidden {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("rule area SHIELD") && error.contains("which forbids tracks"), "{error}");
            } else {
                let result = result.unwrap();
                let report = &result["loop_removal"];
                assert_eq!(report["removed_tracks"], json!([old]));
                assert_eq!(report["split_tracks"][0]["original"], json!(old));
                let tails = report["split_tracks"][0]["kept_tracks"].as_array().unwrap();
                assert_eq!(tails.len(), 1);
                let added = report["added_tracks"].as_array().unwrap();
                assert_eq!(added.len(), 2);
                assert!(!added.contains(&tails[0]));
                if !dry_run {
                    let tail = view(&s).tracks().iter().find(|t| json!(t.id) == tails[0]).unwrap();
                    assert!([tail.start, tail.end].contains(&at(2_582_694, 1_076_123)));
                    assert_eq!(s.revision(), revision + 1);
                }
            }
            if dry_run || forbidden {
                assert_eq!(s.revision(), revision);
                assert_eq!(s.snapshot().unwrap().board, before.board);
            }
        }
    }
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

/// A rule area of exactly the 1 µm² zone minimum stays valid where placement rounds it below
/// that: turned 45 degrees, its corners round to whole nanometres and the placed square
/// encloses slightly less, yet the pour still fills.
#[test]
fn a_minimum_rule_area_turned_45_degrees_still_fills() {
    let mut s = routed_fixture();
    outline(&mut s);
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    let tiny = RuleArea {
        // Placed this far below the origin, the turned corners round inward on both sides.
        boundary: vec![at(0, 2 * MM + 13), at(1_000, 2 * MM + 13), at(1_000, 2 * MM + 1_013), at(0, 2 * MM + 1_013)],
        ..area("tiny", &[Restriction::Pours], &[])
    };
    set_areas(&mut s, &[tiny]);
    let placed = view(&s).footprints().find(|footprint| footprint.position.x_nm == 8 * MM).unwrap().id;
    let params = json!({"footprint":placed,"x_nm":8 * MM,"y_nm":0,"rotation":45,"side":"front","expected_revision":s.revision()});
    s.apply(crate::SET_FOOTPRINT_TRANSFORM, &params).unwrap();
    let projected = super::placed(view(&s), |_| true).unwrap();
    let ring = &projected.iter().find(|area| area.owner == placed).unwrap().area.points;
    let twice: i128 = (0..ring.len())
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm)
        })
        .sum();
    assert!(twice.abs() < 2 * crate::board::zones::MIN_AREA_NM2, "placement rounds the area below the minimum: {twice}");
    let corners = [(-4, -4), (24, -4), (24, 34), (-4, 34)].map(|(x, y)| Point { x_nm: x * MM, y_nm: y * MM });
    let target = view(&s).net_class_target_for_copper(&format!("{placed}:2")).unwrap().unwrap();
    let options = Options { connection: Connection::Solid, ..Options::default() };
    let params = json!({"target": target, "layer": copper_layers(&s)[0], "points": corners, "options": options, "expected_revision": s.revision()});
    s.apply(ADD_ZONE, &params).unwrap();
    crate::board::fill::compute(view(&s)).unwrap();
}

/// One nanometre from the footprint's centre.
fn nm(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// The pour area with another boundary.
fn shaped(boundary: Vec<Point>) -> RuleArea {
    RuleArea { boundary, ..area("shield", &[Restriction::Pours], &[]) }
}

/// A valid quad whose first two vertices are one nanometre apart. A 45 degree turn rounds both
/// to the same point, on either side of the board.
fn merging_area() -> RuleArea {
    shaped(vec![nm(5, 0), nm(6, 0), nm(2 * MM, 2 * MM), nm(-2 * MM, 2 * MM)])
}

/// The view ID, board ID and centre of the footprint placed at `x_mm`.
fn placed_at(s: &Session, x_mm: i64) -> (String, u64, Point) {
    let placed = view(s).footprints().find(|footprint| footprint.position.x_nm == x_mm * MM).unwrap();
    let number = placed.id.trim_start_matches("footprint-").parse().unwrap();
    (placed.id, number, placed.position)
}

/// Move, turn or flip a placed footprint through the shared transform command.
fn transform(s: &mut Session, footprint: &str, at: Point, rotation: u16, side: &str) -> Result<u64, CommandError> {
    let params =
        json!({"footprint": footprint, "x_nm": at.x_nm, "y_nm": at.y_nm, "rotation": rotation, "side": side, "expected_revision": s.revision()});
    s.apply(crate::SET_FOOTPRINT_TRANSFORM, &params)
}

/// Turn a footprint in the snapshot without the edit checks, as a board saved earlier holds it.
fn saved_turn(s: &mut Session, number: u64, rotation: u16) {
    let mut project = (*s.snapshot().unwrap()).clone();
    let footprint = Arc::make_mut(&mut project.board).footprints_mut().iter_mut().find(|footprint| footprint.id == number).unwrap();
    footprint.rotation = rotation;
    s.open_snapshot(Arc::new(project));
}

/// A zone on the front over the whole fixture board, on the net of pad 2 at 8 mm.
fn pour(s: &mut Session) {
    outline(s);
    let (placed, ..) = placed_at(s, 8);
    let target = view(s).net_class_target_for_copper(&format!("{placed}:2")).unwrap().unwrap();
    let corners = [(-4, -4), (24, -4), (24, 34), (-4, 34)].map(|(x, y)| Point { x_nm: x * MM, y_nm: y * MM });
    let options = Options { connection: Connection::Solid, ..Options::default() };
    let params = json!({"target": target, "layer": copper_layers(s)[0], "points": corners, "options": options, "expected_revision": s.revision()});
    s.apply(ADD_ZONE, &params).unwrap();
}

/// Whether the computed fill covers a board point.
fn poured(s: &Session, at: Point) -> bool {
    let fill = crate::board::fill::compute(view(s)).unwrap();
    fill.zones[0].islands.iter().any(|island| island.region.contains([at.x_nm, at.y_nm]).unwrap() == Some(true))
}

/// A turn that is not a quarter turn rounds each turned vertex to a whole nanometre, so two
/// vertices one nanometre apart become one. The turn is refused by footprint and area name on
/// both sides and the board stays as it was. A quarter turn is exact and passes.
#[test]
fn a_turn_that_merges_area_vertices_is_refused_by_footprint_name() {
    let mut s = routed_fixture();
    set_areas(&mut s, &[merging_area()]);
    let (id, number, at) = placed_at(&s, 8);
    let revision = s.revision();
    for side in ["front", "back"] {
        let Err(CommandError::InvalidParams(why)) = transform(&mut s, &id, at, 45, side) else { panic!("45 degrees on the {side} must be refused") };
        assert!(why.starts_with(&format!("Footprint {number} rule area SHIELD cannot be placed at 45 degrees")), "{why}");
        assert!(why.contains("distinct"), "{why}");
        assert_eq!(s.revision(), revision);
    }
    transform(&mut s, &id, at, 90, "back").unwrap();
    assert!(crate::board::fill::compute(view(&s)).is_ok());
}

/// Three distinct vertices can also round onto one line. Dropping duplicates would not catch it.
#[test]
fn a_turn_that_leaves_an_area_without_area_is_refused() {
    let mut s = routed_fixture();
    // Below the 1 µm² zone minimum, so only a definition saved before that rule holds it.
    set_areas_checked(&mut s, &[shaped(vec![nm(0, 0), nm(3, 0), nm(6, 1)])], false);
    let (id, number, at) = placed_at(&s, 8);
    let Err(CommandError::InvalidParams(why)) = transform(&mut s, &id, at, 30, "front") else { panic!("30 degrees must be refused") };
    assert!(why.starts_with(&format!("Footprint {number} rule area SHIELD cannot be placed at 30 degrees")), "{why}");
    assert!(why.contains("nonzero area"), "{why}");
}

/// A new placement has no earlier state to keep, so it is checked like a turn. So is a
/// footprint whose rule areas change under a turn it already had.
#[test]
fn new_placements_and_changed_areas_are_checked() {
    let mut s = routed_fixture();
    set_areas(&mut s, &[area("shield", &[Restriction::Pours], &[])]);
    let (_, number, _) = placed_at(&s, 8);
    saved_turn(&mut s, number, 45);
    let valid = s.snapshot().unwrap();
    set_areas(&mut s, &[merging_area()]);
    let merged = s.snapshot().unwrap();
    let mut unplaced = (*merged.board).clone();
    unplaced.footprints.retain(|footprint| footprint.id != number);
    for before in [&unplaced, &*valid.board] {
        let why = super::refuse_collapsed_placements(before, &merged.board).unwrap_err();
        assert!(why.starts_with(&format!("Footprint {number} rule area SHIELD cannot be placed at 45 degrees")), "{why}");
    }
    assert_eq!(super::refuse_collapsed_placements(&merged.board, &merged.board), Ok(()));
}

/// A valid area follows its footprint through a 45 degree turn: the board still fills, the
/// pour stays out of the turned area and returns to where the area was.
#[test]
fn a_valid_turned_area_still_keeps_the_pour_out() {
    let mut s = routed_fixture();
    pour(&mut s);
    set_areas(&mut s, &[area("shield", &[Restriction::Pours], &[])]);
    let (id, _, at) = placed_at(&s, 8);
    // The area's centre is 2.5 mm below the footprint: straight down, then turned by 45 degrees.
    let below = Point { x_nm: at.x_nm, y_nm: at.y_nm + 2_500_000 };
    let turned = Point { x_nm: at.x_nm + 1_767_767, y_nm: at.y_nm + 1_767_767 };
    assert_eq!([poured(&s, below), poured(&s, turned)], [false, true]);
    transform(&mut s, &id, at, 45, "front").unwrap();
    assert_eq!([poured(&s, below), poured(&s, turned)], [true, false]);
}

/// A board saved before the check can hold a collapsed placement. It still opens, the fill
/// error names the footprint, other edits and a plain move stay possible, and a turn to a
/// valid angle repairs it so that the board fills again.
#[test]
fn a_saved_collapsed_placement_still_opens_and_can_be_repaired() {
    let mut s = routed_fixture();
    pour(&mut s);
    set_areas(&mut s, &[merging_area()]);
    let (id, number, at) = placed_at(&s, 8);
    saved_turn(&mut s, number, 45);
    let saved = s.snapshot().unwrap();
    let reopened = decode_documents(&encode_documents(saved.clone()).unwrap()).unwrap();
    assert!(reopened.board.footprints().iter().any(|footprint| footprint.id == number && footprint.rotation == 45));
    let why = crate::board::fill::compute(view(&s)).unwrap_err();
    assert!(why.contains(&format!("Footprint {number} rule area SHIELD: ")), "{why}");

    let (other, _, other_at) = placed_at(&s, 16);
    transform(&mut s, &other, Point { x_nm: other_at.x_nm, y_nm: other_at.y_nm + MM }, 0, "front").unwrap();
    transform(&mut s, &id, Point { x_nm: at.x_nm, y_nm: at.y_nm + MM }, 45, "front").unwrap();
    assert!(crate::board::fill::compute(view(&s)).is_err());
    transform(&mut s, &id, at, 30, "front").unwrap();
    assert!(poured(&s, Point { x_nm: at.x_nm, y_nm: at.y_nm - 3 * MM }));
    // Undo returns to the saved placement; it is history, not a new placement.
    s.execute("edit.undo", &serde_json::Value::Null).unwrap();
    assert!(crate::board::fill::compute(view(&s)).is_err());
}
