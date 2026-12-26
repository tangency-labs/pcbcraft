//! Solder-mask bridge DRC tests: single openings, merged openings, multi-net bridges, same-net
//! and unassigned exclusions, opposite/inner faces, vias, slots, footprint graphics, filled zones,
//! net ties, and resumable CheckJob parity.

use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM,
    board::{
        definition::USER_ARTWORK_FORMAT,
        pad_groups::Group,
        pad_process::Process,
        setup::{LayerPurpose, Side},
        slot::MechanicalSlot,
        track::tests::{copper_layers, view},
        update::{APPLY_UPDATE, INITIALIZE_BASELINE, PREVIEW_UPDATE},
        user_artwork::{Artwork, LayerRef, LocalSide, TechnicalPurpose},
        via_protection::{SET_VIA_PROTECTION, ViaProtection},
        zones::ADD_ZONE,
    },
    library_graphics::{Fill, Geometry, Graphic},
    net_labels,
    persistence::{decode_documents, encode_documents},
};
use serde_json::json;
use std::{collections::BTreeSet, sync::Arc};

const MM: i64 = 1_000_000;

/// A merged mask opening on two nets for the report schema inventory.
pub(super) fn report_board() -> Session {
    let mut s = resistors_board(2, 2, 4 * MM, false);
    let a = pad_info(&s, 0, 0).2;
    let b = pad_info(&s, 1, 0).2;
    add_mask_strip(&mut s, Side::Front, a, b, 400_000);
    s
}

/// Find a board layer UUID by purpose and optional side.
fn layer_id(s: &Session, purpose: LayerPurpose, side: Option<Side>) -> Uuid {
    view(s).layers().into_iter().find(|layer| layer.purpose == purpose && layer.side == side).unwrap().id
}

/// Snapshot owned pad item name (`footprint:pad`) and center without holding a borrow on `s`.
fn pad_info(s: &Session, fp_index: usize, pad_index: usize) -> (String, String, Point, Option<String>) {
    let fp = view(s).footprints().nth(fp_index).unwrap();
    let pad = &fp.pads[pad_index];
    (fp.id.clone(), format!("{}:{}", fp.id, pad.number), pad.center, pad.net.clone())
}

/// Add a stroked strip on a solder-mask layer and return its drawing UUID.
fn add_mask_strip(s: &mut Session, side: Side, from: Point, to: Point, width_nm: i64) -> String {
    let before: BTreeSet<_> = view(s).drawings().into_iter().map(|d| d.id).collect();
    let layer = layer_id(s, LayerPurpose::Mask, Some(side));
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":[from,to],"closed":false,"stroke_nm":width_nm,"expected_revision":s.revision()})).unwrap();
    view(s).drawings().into_iter().find(|d| !before.contains(&d.id)).unwrap().id.to_string()
}

/// Set via protection for one via using the shared command.
fn set_via_protection(s: &mut Session, via: Uuid, protection: &str) {
    let board = view(s).target.board;
    s.apply(SET_VIA_PROTECTION, &json!({"board":board,"vias":[via],"protection":protection,"expected_revision":s.revision()})).unwrap();
}

/// Add a straight 0.2 mm copper track and return its UUID.
fn add_track(s: &mut Session, layer: Uuid, from: Point, to: Point) -> String {
    let before: BTreeSet<_> = view(s).tracks().iter().map(|track| track.id).collect();
    s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":200_000,"points":[from,to],"expected_revision":s.revision()})).unwrap();
    view(s).tracks().iter().find(|track| !before.contains(&track.id)).unwrap().id.to_string()
}

/// Look up the derived net anchor for a named net in the net registry.
fn net_anchor(s: &Session, name: &str) -> serde_json::Value {
    s.project().unwrap().inspect_net_registry().unwrap()["nets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"].as_str() == Some(name))
        .unwrap()["anchor"]
        .clone()
}

/// Return all solder-mask bridge findings from synchronous DRC.
fn bridges(s: &Session) -> Vec<Violation> {
    view(s).check_design(Rules::default()).violations.into_iter().filter(|v| v.kind == Kind::SolderMaskBridge).collect()
}

/// Create a board with `count` resistors on separate named nets (or one shared global net)
/// spaced along the X axis, initialized with `copper_layers` and a closed outline.
fn resistors_board(count: usize, copper_layer_count: usize, spacing_nm: i64, same_net: bool) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"board":board,"copper_layers":copper_layer_count,"expected_revision":s.revision()})).unwrap();
    super::tests::outline(&mut s);
    let sheet = s.project().unwrap().sheets().next().unwrap().target;
    for index in 0..count {
        let y_sch = (index as i64) * 10 * MM;
        s.apply(PLACE_RESISTOR, &json!({"sheet":sheet.id(),"x_nm":0,"y_nm":y_sch,"expected_revision":s.revision()})).unwrap();
        let (symbol_id, pin1) = {
            let projection = s.project().unwrap().for_sheet(sheet).unwrap();
            let symbol = projection.symbols().last().unwrap();
            let pin1 = projection.terminal_position(symbol.terminals()[0]).unwrap();
            (symbol.id(), pin1)
        };
        let label = if same_net { "COMMON".to_owned() } else { format!("NET_{index}") };
        s.apply(
            net_labels::ADD,
            &json!({"sheet":sheet.id(),"name":label,"style":"global","x_nm":pin1.x_nm,"y_nm":pin1.y_nm,"expected_revision":s.revision()}),
        )
        .unwrap();
        s.apply(
            PLACE_FOOTPRINT,
            &json!({"board":board,"sheet":sheet.id(),"symbol":symbol_id,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},
            "x_nm":(index as i64) * spacing_nm,"y_nm":0,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    s.apply(INITIALIZE_BASELINE, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    s
}

/// One solder-mask opening spanning two pads (or two tracks) of different nets reports one
/// `solder_mask_bridge` finding with both nets, terminals and involved items.
#[test]
fn single_mask_opening_bridging_two_nets_reports_solder_mask_bridge() {
    let mut s = resistors_board(2, 2, 4 * MM, false);
    assert!(bridges(&s).is_empty(), "separated pads start clean");
    let (_, expected_a, pad_a, _) = pad_info(&s, 0, 0);
    let (_, expected_b, pad_b, _) = pad_info(&s, 1, 0);
    let drawing = add_mask_strip(&mut s, Side::Front, pad_a, pad_b, 400_000);

    let found = bridges(&s);
    assert_eq!(found.len(), 1, "{found:#?}");
    let finding = &found[0];
    assert!(finding.message.starts_with("Front solder-mask opening exposes copper of different nets "), "{}", finding.message);
    assert_eq!(finding.nets.len(), 2);
    assert!(finding.nets.windows(2).all(|pair| pair[0].net < pair[1].net));
    assert_eq!(finding.nets.iter().map(|n| n.terminals.len()).sum::<usize>(), 2);
    assert!(finding.items.contains(&drawing));
    assert!(finding.items.contains(&expected_a));
    assert!(finding.items.contains(&expected_b));
    assert!(finding.items.windows(2).all(|pair| pair[0] < pair[1]));
    for net in &finding.nets {
        assert!(finding.message.contains(&format!("net {}", net.net + 1)), "{}", finding.message);
    }
    // The marker sits in the opening strip, between the two exposed pads.
    let half = 200_000;
    let inside = |v: i64, a: i64, b: i64| (a.min(b) - half..=a.max(b) + half).contains(&v);
    assert!(inside(finding.at.x_nm, pad_a.x_nm, pad_b.x_nm) && inside(finding.at.y_nm, pad_a.y_nm, pad_b.y_nm), "{:?}", finding.at);

    // Also check a single mask opening bridging two tracks of different nets away from the pads.
    let mut s2 = resistors_board(2, 2, 4 * MM, false);
    let front = copper_layers(&s2)[0];
    let (_, _, a, _) = pad_info(&s2, 0, 0);
    let (_, _, b, _) = pad_info(&s2, 1, 0);
    let t_a = add_track(&mut s2, front, a, Point { x_nm: a.x_nm, y_nm: 6 * MM });
    let t_b = add_track(&mut s2, front, b, Point { x_nm: b.x_nm, y_nm: 6 * MM });
    assert!(bridges(&s2).is_empty(), "covered tracks do not bridge");
    let draw_tracks = add_mask_strip(&mut s2, Side::Front, Point { x_nm: a.x_nm, y_nm: 5 * MM }, Point { x_nm: b.x_nm, y_nm: 5 * MM }, 400_000);
    let found = bridges(&s2);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].nets.len(), 2);
    let mut expected = vec![draw_tracks, t_a, t_b];
    expected.sort();
    assert_eq!(found[0].items, expected);
}

/// Expanding pad solder-mask margins until two different-net openings meet merges them into a
/// bridge, while leaving a positive solder-mask web passes cleanly.
#[test]
fn merged_pad_mask_openings_flag_bridge_while_positive_dam_passes() {
    let mut s = resistors_board(2, 2, 4 * MM, false);
    // Move footprint-2 directly above footprint-1 so pad 1 copper gap is 0.25 mm (clean copper clearance).
    let (fp2_id, pad_height, board) = {
        let fps: Vec<_> = view(&s).footprints().collect();
        let [_, y0, _, y1] = fps[0].pads[0].copper_contour().unwrap().bounds();
        (fps[1].id.clone(), (y1 - y0).round() as i64, view(&s).target.board)
    };
    let target_dy = pad_height + 250_000;
    s.apply(
        SET_FOOTPRINT_TRANSFORM,
        &json!({"board":board,"footprint":fp2_id,"x_nm":0,"y_nm":target_dy,"rotation":0,"expected_revision":s.revision()}),
    )
    .unwrap();

    let set_margin = |s: &mut Session, margin_nm: i32| {
        let mut project = s.snapshot().unwrap();
        let native = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        for def in native.definitions.values_mut() {
            let def = Arc::make_mut(def);
            def.process = Some(Process { mask_margin_nm: Some(margin_nm), ..Process::default() });
        }
        s.open_snapshot(project);
    };

    // 0.10 mm expansion on each pad leaves a 0.05 mm solder-mask web -> clean.
    set_margin(&mut s, 100_000);
    assert!(bridges(&s).is_empty(), "positive solder-mask dam must not flag");

    // 0.125 mm expansion on each pad leaves 0 mm web (exact tangency) -> merged bridge.
    set_margin(&mut s, 125_000);
    let tangent = bridges(&s);
    assert_eq!(tangent.len(), 1, "{tangent:#?}");
    assert_eq!(tangent[0].nets.len(), 2);

    // 0.150 mm expansion overlaps openings -> merged bridge.
    set_margin(&mut s, 150_000);
    let overlap = bridges(&s);
    assert_eq!(overlap.len(), 1, "{overlap:#?}");
    assert_eq!(overlap[0].nets.len(), 2);
}

fn strip(owner: usize, from: Point, to: Point, radius: f64) -> silkscreen::Shape {
    silkscreen::Shape { item: Arc::from(Uuid::from_u128(owner as u128).to_string()), owner, contour: Contour::capsule(from, to, radius) }
}

fn check_openings(s: &Session, front: Vec<silkscreen::Shape>, page: Page, budget: usize) -> Report {
    let board = view(s);
    let geometry = BoardGeometry::new(board);
    let mut found = Findings::new(page);
    let openings = silkscreen::Openings { faces: [front, Vec::new()], incomplete: Vec::new() };
    let mut check = mask_bridge::Check::new(board, openings, &geometry, None, &mut found);
    while !check.step(board, &geometry, None, budget, &mut found) {}
    found.finish(board, board.effective_rules(), None)
}

#[test]
fn mask_contact_below_one_nm_matches_on_linear_and_packed_queries() {
    let s = resistors_board(2, 2, 4 * MM, false);
    let a = pad_info(&s, 0, 0).2;
    let b = pad_info(&s, 1, 0).2;
    let mid = midpoint(a, b);
    for (radius, expected) in [(300_000.5, 1), (300_000.0, 0)] {
        for count in [2, 128] {
            for budget in [1, 4096] {
                let mut front = vec![
                    strip(0, a, Point { x_nm: mid.x_nm - 300_000, ..mid }, 300_000.0),
                    strip(1, Point { x_nm: mid.x_nm + 300_001, ..mid }, b, radius),
                ];
                for owner in 2..count {
                    let p = Point { x_nm: owner as i64 * MM, y_nm: 10 * MM };
                    front.push(strip(owner, p, p, 10.0));
                }
                let report = check_openings(&s, front, Page::default(), budget);
                assert_eq!(report.total, expected, "{radius} {count} {budget}");
                assert!(report.violations.iter().all(|v| v.kind == Kind::SolderMaskBridge));
            }
        }
    }
}

#[test]
fn dense_bridge_query_visits_one_box_per_unit_and_pages_past_large_item_sets() {
    let s = resistors_board(4, 2, 4 * MM, false);
    let board = view(&s);
    let geometry = BoardGeometry::new(board);
    let pad = |i| pad_info(&s, i, 0).2;
    let [a, b, c, d] = [pad(0), pad(1), pad(2), pad(3)];
    let shapes = || {
        let mut front: Vec<_> = (1..=320).map(|owner| strip(owner, a, b, 100_000.0)).collect();
        front.push(strip(0, c, d, 100_000.0));
        front
    };
    let openings = silkscreen::Openings { faces: [shapes(), Vec::new()], incomplete: Vec::new() };
    let mut found = Findings::default();
    let mut check = mask_bridge::Check::new(board, openings, &geometry, None, &mut found);
    for visits in 1..=128 {
        assert!(!check.step(board, &geometry, None, 1, &mut found));
        assert_eq!(check.opening_query_visits(), visits);
    }
    while !check.step(board, &geometry, None, 1, &mut found) {}
    let full = found.finish(board, board.effective_rules(), None);
    assert_eq!(full.total, 2);
    assert!(full.violations[0].items.len() >= 320);
    let first = check_openings(&s, shapes(), Page { limit: 1, ..Page::default() }, 4096);
    assert_eq!(first.violations, full.violations[..1]);
    let params = json!({"after":first.next,"limit":1,"fingerprint":first.fingerprint});
    assert!(params["after"].as_str().unwrap().len() <= MAX_CURSOR_LEN);
    let second = check_openings(&s, shapes(), Page::from_params(&params).unwrap(), 7);
    assert_eq!(second.violations, full.violations[1..]);
    assert_eq!(second.offset, 1);
    assert_eq!(second.stale, Some(false));
    assert!(second.next.is_none());
}

#[test]
fn bridge_cursor_rejects_a_different_bridge_at_the_same_root() {
    let s = resistors_board(4, 2, 4 * MM, false);
    let [a, b, c, d] = [0, 1, 2, 3].map(|i| pad_info(&s, i, 0).2);
    let shapes = || vec![strip(0, a, b, 100_000.0), strip(1, c, d, 100_000.0)];
    let first = check_openings(&s, shapes(), Page { limit: 1, ..Page::default() }, 1);
    assert_eq!(first.total, 2);
    let mut reordered = shapes();
    reordered.reverse();
    let page = Page { after: Some(first.next.unwrap()), limit: 1, ..Page::default() };
    let second = check_openings(&s, reordered, page, 1);
    assert_eq!(second.fingerprint, first.fingerprint);
    assert_eq!(second.stale, Some(true));
}

#[test]
fn streams_disjoint_strips_and_resumes_equal_markers_across_faces() {
    let mut s = resistors_board(2, 2, 4 * MM, false);
    let front = copper_layers(&s)[0];
    let [a, b] = [0, 1].map(|i| pad_info(&s, i, 0).2);
    let [left, right] = [a, b].map(|p| Point { y_nm: 8 * MM, ..p });
    for (pad, at) in [(a, left), (b, right)] {
        add_track(&mut s, front, pad, at);
        s.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    }
    let board = view(&s);
    let geometry = BoardGeometry::new(board);
    let run = |page: Page, extra_side: Option<usize>| {
        let mut strips = vec![strip(100, left, right, 10_000.0)];
        for i in 1..=32 {
            let y_nm = (i as i64 + 10) * 100_000;
            strips.push(strip(i, Point { y_nm, ..left }, Point { y_nm, ..right }, 10_000.0));
        }
        let mut openings = silkscreen::Openings { faces: [strips, vec![strip(0, left, right, 10_000.0)]], incomplete: Vec::new() };
        if let Some(side) = extra_side {
            let at = Point { y_nm: 20 * MM, ..left };
            openings.faces[side].insert(0, strip(101, at, at, 10_000.0));
        }
        let mut found = Findings::new(page);
        let mut check = mask_bridge::Check::new(board, openings, &geometry, None, &mut found);
        let mut streamed = false;
        while !check.step(board, &geometry, None, 1, &mut found) {
            streamed |= found.total > 0 && check.done() < check.len();
            assert!(found.listed.len() <= found.page.retained());
        }
        assert!(streamed);
        found.finish(board, board.effective_rules(), None)
    };
    let full = run(Page::default(), None);
    assert_eq!(full.total, 34);
    let pair = &full.violations[32..];
    assert_eq!(pair[0].at, pair[1].at);
    assert!(pair[0].items < pair[1].items);
    assert!(pair[0].message.starts_with("Back"));
    let first = run(Page { offset: 32, limit: 1, ..Page::default() }, None);
    assert_eq!(first.violations, pair[..1]);
    let page = Page { after: first.next, limit: 1, fingerprint: Some(first.fingerprint), ..Page::default() };
    for side in [0, 1] {
        let shifted = run(page.clone(), Some(side));
        assert_eq!(shifted.fingerprint, full.fingerprint);
        assert_eq!(shifted.stale, Some(true));
    }
    let second = run(page, None);
    assert_eq!(second.stale, Some(false));
    assert_eq!(second.violations, pair[1..]);
    assert_eq!(second.offset, 33);
    assert_eq!(second.fingerprint, full.fingerprint);
}

/// Transitive chains of touching openings and three-net bridges report one component finding
/// listing every involved net and opening.
#[test]
fn transitive_chain_and_three_nets_produce_one_merged_finding() {
    let mut s = resistors_board(3, 2, 4 * MM, false);
    let (_, item0, p0, _) = pad_info(&s, 0, 0);
    let (_, item1, p1, _) = pad_info(&s, 1, 0);
    let (_, item2, p2, _) = pad_info(&s, 2, 0);
    // Bridge opening 0 <-> opening 1 and opening 1 <-> opening 2 via two separate drawings.
    let d1 = add_mask_strip(&mut s, Side::Front, p0, p1, 300_000);
    let d2 = add_mask_strip(&mut s, Side::Front, p1, p2, 300_000);

    let found = bridges(&s);
    assert_eq!(found.len(), 1, "one merged component for all three nets: {found:#?}");
    assert_eq!(found[0].nets.len(), 3);
    assert!(found[0].nets.windows(2).all(|pair| pair[0].net < pair[1].net));
    assert_eq!(found[0].nets.iter().map(|n| n.terminals.len()).sum::<usize>(), 3);
    assert!(found[0].items.contains(&d1));
    assert!(found[0].items.contains(&d2));
    for item in [&item0, &item1, &item2] {
        assert!(found[0].items.contains(item));
    }
}

/// Same-net copper, unassigned copper, opposite board faces and inner copper layers must not
/// trigger false solder-mask bridge findings, while a back-side bridge is reported on Back.
#[test]
fn same_net_unassigned_opposite_sides_and_inner_layers_behave_accurately() {
    // 1. Same global net in one mask opening -> clean.
    let mut same = resistors_board(2, 2, 4 * MM, true);
    let (_, _, p0, _) = pad_info(&same, 0, 0);
    let (_, _, p1, _) = pad_info(&same, 1, 0);
    add_mask_strip(&mut same, Side::Front, p0, p1, 400_000);
    assert!(bridges(&same).is_empty(), "same-net pads in one opening must not flag");

    // 2. One netted pad and one unassigned pad (pad 2 of resistor-0402 has no net label) in one
    //    opening -> only 1 resolved net -> clean.
    let mut one_net = resistors_board(1, 2, 4 * MM, false);
    let (_, _, p1, _) = pad_info(&one_net, 0, 0);
    let (_, _, p2, _) = pad_info(&one_net, 0, 1);
    add_mask_strip(&mut one_net, Side::Front, p1, p2, 400_000);
    assert!(bridges(&one_net).is_empty(), "single net plus unassigned copper must not flag");

    // 3. Opposite sides at identical XY -> clean.
    let mut opp = short_tests::coincident_named_pads(2, "local", true);
    let board = view(&opp).target.board;
    opp.apply(INITIALIZE_BASELINE, &json!({"board":board,"expected_revision":opp.revision()})).unwrap();
    assert!(bridges(&opp).is_empty(), "opposite-face SMD pads must not bridge");

    // 4. Inner copper layer under a front mask opening -> clean; back-side mask opening bridging
    //    two back tracks -> flagged on Back.
    let mut four = resistors_board(2, 4, 4 * MM, false);
    let layers = copper_layers(&four);
    let front = layers[0];
    let inner = layer_id(&four, LayerPurpose::Copper, None);
    let back = layers[1];
    let (_, _, a, _) = pad_info(&four, 0, 0);
    let (_, _, b, _) = pad_info(&four, 1, 0);
    // Drop net B onto inner layer via a tented via away from the front opening, then run inner
    // copper directly beneath pad A's front opening.
    let drop_at = Point { x_nm: b.x_nm, y_nm: 6 * MM };
    add_track(&mut four, front, b, drop_at);
    four.apply(ADD_VIA, &json!({"at":drop_at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":four.revision()})).unwrap();
    let via_b = view(&four).vias().last().unwrap().id;
    set_via_protection(&mut four, via_b, "tented");
    add_track(&mut four, inner, drop_at, a);
    assert!(bridges(&four).is_empty(), "inner copper beneath a front mask opening is not exposed");

    // Also drop net A to the back layer and bridge both back tracks with a Back mask opening.
    let drop_a = Point { x_nm: a.x_nm, y_nm: 6 * MM };
    add_track(&mut four, front, a, drop_a);
    four.apply(ADD_VIA, &json!({"at":drop_a,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":four.revision()})).unwrap();
    let via_a = view(&four).vias().iter().find(|v| v.at == drop_a).unwrap().id;
    set_via_protection(&mut four, via_a, "tented");
    let back_a = add_track(&mut four, back, drop_a, Point { x_nm: drop_a.x_nm, y_nm: 10 * MM });
    let back_b = add_track(&mut four, back, drop_at, Point { x_nm: drop_at.x_nm, y_nm: 10 * MM });
    let back_mask =
        add_mask_strip(&mut four, Side::Back, Point { x_nm: drop_a.x_nm, y_nm: 9 * MM }, Point { x_nm: drop_at.x_nm, y_nm: 9 * MM }, 400_000);
    let found = bridges(&four);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].message.starts_with("Back solder-mask opening exposes copper of different nets "), "{}", found[0].message);
    assert!(found[0].items.contains(&back_a));
    assert!(found[0].items.contains(&back_b));
    assert!(found[0].items.contains(&back_mask));
}

/// Open vias, mechanical slot mask openings, and footprint mask user graphics all drive bridge
/// detection on their plotted faces.
#[test]
fn open_vias_mechanical_slots_and_footprint_mask_graphics_are_checked() {
    // 1. Open vias bridged on both Front and Back.
    let mut s = resistors_board(2, 2, 4 * MM, false);
    let front = copper_layers(&s)[0];
    let (_, _, a, _) = pad_info(&s, 0, 0);
    let (_, _, b, _) = pad_info(&s, 1, 0);
    let via_a_at = Point { x_nm: a.x_nm, y_nm: 6 * MM };
    let via_b_at = Point { x_nm: a.x_nm + 800_000, y_nm: 6 * MM };
    add_track(&mut s, front, a, via_a_at);
    add_track(&mut s, front, b, Point { x_nm: b.x_nm, y_nm: 6 * MM });
    add_track(&mut s, front, Point { x_nm: b.x_nm, y_nm: 6 * MM }, via_b_at);
    s.apply(ADD_VIA, &json!({"at":via_a_at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    s.apply(ADD_VIA, &json!({"at":via_b_at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    let via_a = view(&s).vias().iter().find(|v| v.at == via_a_at).unwrap().id;
    let via_b = view(&s).vias().iter().find(|v| v.at == via_b_at).unwrap().id;
    set_via_protection(&mut s, via_a, "open");
    set_via_protection(&mut s, via_b, "open");
    assert!(bridges(&s).is_empty(), "separated open vias do not bridge");
    add_mask_strip(&mut s, Side::Front, via_a_at, via_b_at, 200_000);
    add_mask_strip(&mut s, Side::Back, via_a_at, via_b_at, 200_000);
    let both = bridges(&s);
    assert_eq!(both.len(), 2, "open vias bridged on both Front and Back: {both:#?}");
    assert!(both.iter().any(|v| v.message.starts_with("Front ")));
    assert!(both.iter().any(|v| v.message.starts_with("Back ")));
    assert!(both[0].items.contains(&via_a.to_string()));
    assert!(both[0].items.contains(&via_b.to_string()));
    assert_eq!(view(&s).via_protection(&view(&s).vias()[0]), Some(ViaProtection::Open));

    // 2. Footprint user_graphics on LayerPurpose::Mask bridging two pads of different nets.
    let mut fp_mask = resistors_board(2, 2, 4 * MM, false);
    let (fp0_id, _, _, _) = pad_info(&fp_mask, 0, 0);
    let (_, _, p1, _) = pad_info(&fp_mask, 1, 0);
    let mut project = fp_mask.snapshot().unwrap();
    let native = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let key = native.footprints()[0].key().unwrap();
    let def = Arc::make_mut(native.definitions.get_mut(&key).unwrap());
    def.format = USER_ARTWORK_FORMAT.to_owned();
    def.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Technical { purpose: TechnicalPurpose::Mask, side: LocalSide::Mounting },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: Point { x_nm: -MM, y_nm: -300_000 }, max: Point { x_nm: p1.x_nm + MM, y_nm: 300_000 } },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    fp_mask.open_snapshot(project);
    let found = bridges(&fp_mask);
    assert_eq!(found.len(), 1, "footprint mask graphic bridging two nets: {found:#?}");
    assert!(found[0].items.contains(&fp0_id));

    // 3. Mechanical slot mask opening bridging two different-net tracks on its mounting face.
    let mut slot_board = resistors_board(2, 2, 4 * MM, false);
    let front_slot = copper_layers(&slot_board)[0];
    let (fp0_slot, _, a_slot, _) = pad_info(&slot_board, 0, 0);
    let (_, _, b_slot, _) = pad_info(&slot_board, 1, 0);
    add_track(&mut slot_board, front_slot, a_slot, Point { x_nm: a_slot.x_nm, y_nm: 3 * MM });
    add_track(&mut slot_board, front_slot, b_slot, Point { x_nm: b_slot.x_nm, y_nm: 3 * MM });
    let mut project = slot_board.snapshot().unwrap();
    let native = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let key = native.footprints()[0].key().unwrap();
    let def = Arc::make_mut(native.definitions.get_mut(&key).unwrap());
    def.mechanical_slots.push(MechanicalSlot {
        center: Point { x_nm: 2 * MM, y_nm: 3 * MM },
        width_nm: 500_000,
        length_nm: 5 * MM,
        rotation_mdeg: 0,
        mounting_mask: true,
        opposite_mask: false,
    });
    slot_board.open_snapshot(project);
    let found = bridges(&slot_board);
    assert_eq!(found.len(), 1, "mechanical slot mounting_mask bridging two nets: {found:#?}");
    assert!(found[0].items.contains(&format!("{fp0_slot}:slot:1")));
}

/// A solder-mask opening exposing a filled copper zone and copper of another net flags a bridge,
/// while staying inside the zone cutout or sharing the same net stays clean.
#[test]
fn filled_zone_exposed_with_other_net_flags_and_same_net_zone_passes() {
    let mut s = resistors_board(2, 2, 6 * MM, false);
    let front = copper_layers(&s)[0];
    let (_, pad_a_item, pad_a, _) = pad_info(&s, 0, 0);
    let (_, _, _, net_b) = pad_info(&s, 1, 0);
    let anchor_b = net_anchor(&s, net_b.as_deref().unwrap());
    let zone_points = [
        Point { x_nm: -3 * MM, y_nm: -3 * MM },
        Point { x_nm: 9 * MM, y_nm: -3 * MM },
        Point { x_nm: 9 * MM, y_nm: 3 * MM },
        Point { x_nm: -3 * MM, y_nm: 3 * MM },
    ];
    s.apply(ADD_ZONE, &json!({"layer":front,"target":{"kind":"derived","anchor":anchor_b},"points":zone_points,"expected_revision":s.revision()}))
        .unwrap();
    let zone_id = view(&s).zones()[0].id.to_string();
    assert!(bridges(&s).is_empty(), "pad mask inside zone clearance cutout must not flag");

    // Draw a front mask opening spanning pad A (net A) out into the filled zone (net B).
    let drawing = add_mask_strip(&mut s, Side::Front, pad_a, Point { x_nm: pad_a.x_nm + 2 * MM, y_nm: pad_a.y_nm }, 400_000);
    let found = bridges(&s);
    assert_eq!(found.len(), 1, "mask opening exposing pad A and zone B: {found:#?}");
    assert_eq!(found[0].nets.len(), 2);
    assert!(found[0].items.contains(&zone_id));
    assert!(found[0].items.contains(&drawing));
    assert!(found[0].items.contains(&pad_a_item));

    // Same-net zone: a mask opening over pad B and zone B exposes only net B -> clean.
    let mut same = resistors_board(2, 2, 6 * MM, false);
    let front2 = copper_layers(&same)[0];
    let (_, _, pad_b2, net_b2) = pad_info(&same, 1, 0);
    let anchor_b2 = net_anchor(&same, net_b2.as_deref().unwrap());
    same.apply(
        ADD_ZONE,
        &json!({"layer":front2,"target":{"kind":"derived","anchor":anchor_b2},"points":zone_points,"expected_revision":same.revision()}),
    )
    .unwrap();
    add_mask_strip(&mut same, Side::Front, pad_b2, Point { x_nm: pad_b2.x_nm + 1_500_000, y_nm: pad_b2.y_nm }, 400_000);
    assert!(bridges(&same).is_empty(), "mask opening over pad and same-net zone must not flag");
}

/// An authorized placed net-tie footprint whose tied pads share a mask opening is exempt, while
/// exposing a third net or bridging those same two nets elsewhere still reports a violation.
#[test]
fn authorized_net_tie_is_exempt_while_third_net_or_remote_bridge_still_flags() {
    let mut s = resistors_board(2, 2, 8 * MM, false);
    // Give footprint-1 two netted pads by labeling pin 2 as NET_TIE_B and accepting update.
    let sheet = s.project().unwrap().sheets().next().unwrap().target;
    let pin2 = {
        let projection = s.project().unwrap().for_sheet(sheet).unwrap();
        projection.terminal_position(projection.symbols()[0].terminals()[1]).unwrap()
    };
    s.apply(
        net_labels::ADD,
        &json!({"sheet":sheet.id(),"name":"NET_TIE_B","style":"global","x_nm":pin2.x_nm,"y_nm":pin2.y_nm,"expected_revision":s.revision()}),
    )
    .unwrap();
    let board = view(&s).target.board;
    s.apply(PREVIEW_UPDATE, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let token = s.cached_board_update().unwrap().plan_token;
    s.apply(APPLY_UPDATE, &json!({"board":board,"plan_token":token,"expected_revision":s.revision()})).unwrap();

    // Make footprint-1's definition a valid direct pad net-tie (touching pads 1 and 2).
    let mut project = s.snapshot().unwrap();
    let native = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let key = native.footprints()[0].key().unwrap();
    let def = Arc::make_mut(native.definitions.get_mut(&key).unwrap());
    let w = def.pads[0].width_nm;
    def.pads[0].center = Point { x_nm: -w / 2, y_nm: 0 };
    def.pads[1].center = Point { x_nm: w / 2, y_nm: 0 };
    def.net_ties = vec![Group { id: "tie".into(), pads: vec!["1".into(), "2".into()] }];
    s.open_snapshot(project);

    assert!(bridges(&s).is_empty(), "valid net-tie pads sharing touching mask openings are exempt");

    // Bridging those same two nets at a separate location away from the net tie still flags.
    let front = copper_layers(&s)[0];
    let (_, _, p_tie_1, _) = pad_info(&s, 0, 0);
    let (_, _, p_tie_2, _) = pad_info(&s, 0, 1);
    let (_, _, p_third, _) = pad_info(&s, 1, 0);
    let mut remote = Session::default();
    remote.open_snapshot(s.snapshot().unwrap());
    add_track(&mut remote, front, p_tie_1, Point { x_nm: p_tie_1.x_nm - 2 * MM, y_nm: 5 * MM });
    add_track(&mut remote, front, p_tie_2, Point { x_nm: p_tie_2.x_nm + 2 * MM, y_nm: 5 * MM });
    assert!(bridges(&remote).is_empty(), "routed leads under the tie's own apertures are local");
    let inside = Point { x_nm: p_tie_1.x_nm - 50_000, ..p_tie_1 };
    add_mask_strip(&mut remote, Side::Front, p_tie_1, inside, 40_000);
    assert!(bridges(&remote).is_empty(), "redundant artwork inside the tie aperture does not expose more of the lead");
    let remote_strip = add_mask_strip(
        &mut remote,
        Side::Front,
        Point { x_nm: p_tie_1.x_nm - 2 * MM, y_nm: 5 * MM },
        Point { x_nm: p_tie_2.x_nm + 2 * MM, y_nm: 5 * MM },
        400_000,
    );
    let remote_found = bridges(&remote);
    assert_eq!(remote_found.len(), 1, "remote mask bridge of tied nets must still flag: {remote_found:#?}");
    assert_eq!(remote_found[0].nets.len(), 2);

    let link = add_mask_strip(&mut remote, Side::Front, p_tie_1, Point { x_nm: p_tie_1.x_nm - 2 * MM, y_nm: 5 * MM }, 400_000);
    let joined = bridges(&remote);
    assert_eq!(joined.len(), 1, "joining the remote bridge to the tie must not hide it");
    assert_eq!(joined[0].nets.len(), 2);
    assert!(joined[0].items.contains(&link));
    assert!(joined[0].items.contains(&remote_strip));

    // Exposing a third net (footprint-2 pad 1) in the same opening as the net tie still flags.
    add_mask_strip(&mut s, Side::Front, p_tie_1, p_third, 400_000);
    let found = bridges(&s);
    assert_eq!(found.len(), 1, "third net in net-tie opening must still flag: {found:#?}");
    assert_eq!(found[0].nets.len(), 3);
}

#[test]
fn joining_a_local_tie_does_not_authorize_pads_from_two_other_placements() {
    let mut s = resistors_board(3, 2, 8 * MM, false);
    let sheet = s.project().unwrap().sheets().next().unwrap().target;
    // Left C/A, middle A/B and right D/B. All three placements share the same definition.
    for (index, name) in ["NET_1", "B", "B"].into_iter().enumerate() {
        let projection = s.project().unwrap().for_sheet(sheet).unwrap();
        let pin = projection.terminal_position(projection.symbols()[index].terminals()[1]).unwrap();
        s.apply(
            net_labels::ADD,
            &json!({"sheet":sheet.id(),"name":name,"style":"global","x_nm":pin.x_nm,"y_nm":pin.y_nm,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let board = view(&s).target.board;
    s.apply(PREVIEW_UPDATE, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let token = s.cached_board_update().unwrap().plan_token;
    s.apply(APPLY_UPDATE, &json!({"board":board,"plan_token":token,"expected_revision":s.revision()})).unwrap();
    let mut project = s.snapshot().unwrap();
    let native = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let key = native.footprints()[0].key().unwrap();
    let def = Arc::make_mut(native.definitions.get_mut(&key).unwrap());
    let half = def.pads[0].width_nm / 2;
    def.pads[0].center = Point { x_nm: -half, y_nm: 0 };
    def.pads[1].center = Point { x_nm: half, y_nm: 0 };
    def.net_ties = vec![Group { id: "tie".into(), pads: vec!["1".into(), "2".into()] }];
    s.open_snapshot(project);

    let (_, left, a, _) = pad_info(&s, 0, 1);
    let (_, right, b, _) = pad_info(&s, 2, 1);
    let (_, middle, mid_a, _) = pad_info(&s, 1, 0);
    let mid_b = pad_info(&s, 1, 1).2;
    let geometry = BoardGeometry::new(view(&s));
    let groups = [&left, &middle, &right].map(|name| geometry.net_tie_group(name).unwrap().0);
    assert_eq!(BTreeSet::from(groups).len(), 3);

    // Narrow openings expose only the selected outer pads, not their touching partners.
    let high_a = Point { y_nm: 2 * MM, ..a };
    let high_b = Point { y_nm: 2 * MM, ..b };
    for joined in [false, true] {
        let mut front = vec![strip(0, a, high_a, 20_000.0), strip(1, high_a, high_b, 20_000.0), strip(2, high_b, b, 20_000.0)];
        front.push(strip(3, mid_a, mid_b, 20_000.0));
        if joined {
            front.push(strip(4, mid_a, Point { y_nm: 2 * MM, ..mid_a }, 20_000.0));
        }
        let report = check_openings(&s, front, Page::default(), 1);
        assert_eq!(report.total, 1, "joined={joined}");
        let finding = &report.violations[0];
        assert_eq!(finding.kind, Kind::SolderMaskBridge);
        assert_eq!(finding.nets.len(), 2);
        assert!(finding.items.contains(&left) && finding.items.contains(&right));
        assert_eq!(finding.items.contains(&middle), joined);
    }
}

/// An already-shorted track connecting two far-apart pads must not falsely turn those separate
/// pad solder-mask openings into solder-mask bridge findings.
#[test]
fn shorted_track_far_away_does_not_falsely_flag_separate_pad_openings() {
    let s = short_tests::bridged_split(short_tests::Bridge::Track);
    assert_eq!(short_tests::shorts(&s, 0).len(), 1);
    assert!(bridges(&s).is_empty(), "separate pad openings on a shorted track are not mask bridges");
}

/// Synchronous DRC and the resumable CheckJob produce byte-identical reports across all step
/// budgets, expose the Solder-mask bridges progress stage, and keep the project read-only.
#[test]
fn resumable_job_matches_sync_across_budgets_and_preserves_source() {
    let mut s = resistors_board(3, 2, 4 * MM, false);
    let front = copper_layers(&s)[0];
    let back = copper_layers(&s)[1];
    let (_, _, p0, _) = pad_info(&s, 0, 0);
    let (_, _, p1, _) = pad_info(&s, 1, 0);
    let (_, _, p2, _) = pad_info(&s, 2, 0);
    // Front merged bridge across pads 0 and 1.
    add_mask_strip(&mut s, Side::Front, p0, p1, 400_000);
    // Back bridge across two back tracks connected to pads 1 and 2 via vias.
    let v1 = Point { x_nm: p1.x_nm, y_nm: 5 * MM };
    let v2 = Point { x_nm: p2.x_nm, y_nm: 5 * MM };
    add_track(&mut s, front, p1, v1);
    add_track(&mut s, front, p2, v2);
    s.apply(ADD_VIA, &json!({"at":v1,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    s.apply(ADD_VIA, &json!({"at":v2,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    add_track(&mut s, back, v1, Point { x_nm: v1.x_nm, y_nm: 8 * MM });
    add_track(&mut s, back, v2, Point { x_nm: v2.x_nm, y_nm: 8 * MM });
    add_mask_strip(&mut s, Side::Back, Point { x_nm: v1.x_nm, y_nm: 7 * MM }, Point { x_nm: v2.x_nm, y_nm: 7 * MM }, 400_000);

    let board = view(&s).target.board;
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let sync = s.check_design(&json!({"board":board})).unwrap();
    assert_eq!(sync["counts"]["solder_mask_bridge"], 2, "{sync:#}");

    let mut saw_stage = false;
    for budget in [1, 2, 7, 64, 4096] {
        let mut job = s.design_check_job(&json!({"board":board})).unwrap();
        assert!(!job.step(0), "zero budget must do no work");
        while !job.step(budget) {
            let progress = job.progress();
            if progress.stage == "Solder-mask bridges" {
                saw_stage = true;
            }
            assert!(progress.completed <= progress.total, "{progress:?}");
        }
        assert!(job.completed_source().is_some());
        let report = json!(job.take_report().unwrap());
        assert_eq!(report, sync, "budget {budget} must match synchronous DRC exactly");
    }
    assert!(saw_stage, "CheckJob must expose the Solder-mask bridges stage");
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let reopened = decode_documents(&before).unwrap();
    assert_eq!(serde_json::to_value(reopened.board_view(view(&s).target).unwrap().check_design(Rules::default())).unwrap(), sync);
}

/// A waived bridge leaves the counts like other findings, on the synchronous check and on every
/// job budget, while a second bridge still counts. Undo brings the waived bridge back.
#[test]
fn a_waived_bridge_leaves_the_count_and_another_still_counts() {
    let mut s = resistors_board(4, 2, 4 * MM, false);
    let pads: Vec<Point> = (0..4).map(|index| pad_info(&s, index, 0).2).collect();
    add_mask_strip(&mut s, Side::Front, pads[0], pads[1], 400_000);
    add_mask_strip(&mut s, Side::Front, pads[2], pads[3], 400_000);
    let board = view(&s).target.board;
    let before = s.check_design(&json!({"board":board})).unwrap();
    assert_eq!(before["counts"]["solder_mask_bridge"], 2, "{before:#}");
    let bridge = before["violations"].as_array().unwrap().iter().find(|finding| finding["kind"] == "solder_mask_bridge").unwrap().clone();

    s.apply(
        super::waivers::WAIVE_FINDING,
        &json!({"board":board,"finding":bridge,"reason":"Gang opening agreed with the assembler","expected_revision":s.revision()}),
    )
    .unwrap();
    let after = s.check_design(&json!({"board":board})).unwrap();
    assert_eq!(after["counts"]["solder_mask_bridge"], 1, "{after:#}");
    assert_eq!(after["total"].as_u64(), before["total"].as_u64().map(|total| total - 1));
    assert_eq!(after["waived"][0]["finding"], bridge);
    assert!(after.get("stale_waivers").is_none(), "{after:#}");
    for budget in [1, 7, 4096] {
        let mut job = s.design_check_job(&json!({"board":board})).unwrap();
        while !job.step(budget) {}
        assert_eq!(json!(job.take_report().unwrap()), after, "budget {budget}");
    }

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.check_design(&json!({"board":board})).unwrap(), before);
}
