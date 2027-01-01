//! Stable native node identities and final-island locality through real commands.
use super::{
    commands::{APPLY, LIST, PREVIEW},
    islands::Key,
    probes::{Op, trace, trace_final_pads},
    tests::{Observe, add, bytes, decision, origin, pick, reviewed, run, unchanged},
};
use crate::{
    Session,
    board::{
        drc::short_tests::{Bridge, bridged_split, bridged_split_with, shorts},
        padstack::SET_PAD_PROPERTIES,
        track::tests::{copper_layers, route, routed_fixture, view},
        update as eco,
    },
    schematic::{Point, WireEndpoint},
};
use serde_json::{Value, json};
use std::sync::Arc;

fn fp(s: &Session, symbol: usize) -> usize {
    let p = s.project().unwrap();
    p.board.footprints().iter().position(|f| f.component == p.symbols[symbol].component).unwrap()
}

fn pad(s: &Session, i: usize, number: &str) -> (String, Point) {
    let f = view(s).footprints().nth(i).unwrap();
    (f.id, f.pads.iter().find(|p| p.number == number).unwrap().center)
}

fn name_terminal(s: &mut Session, symbol: usize, terminal: usize) {
    let p = s.project().unwrap();
    let at = p.terminal_position(p.symbols[symbol].terminals()[terminal]).unwrap();
    run(s, crate::net_labels::ADD, json!({"name":"SEPARATE","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm})).unwrap();
}

/// Name a terminal through a short stub so the label stays off any wire passing over the
/// terminal: a label on a wire path joins that wire.
fn name_terminal_off_wire(s: &mut Session, symbol: usize, terminal: usize) {
    let p = s.project().unwrap();
    let term = p.symbols[symbol].terminals()[terminal];
    let at = p.terminal_position(term).unwrap();
    let end = Point { x_nm: at.x_nm, y_nm: at.y_nm - 4 * crate::schematic::GRID_NM };
    run(s, crate::DRAW_WIRE, json!({"from":term.inspect(),"to":end,"bends":[]})).unwrap();
    run(s, crate::net_labels::ADD, json!({"name":"SEPARATE","style":"global","x_nm":end.x_nm,"y_nm":end.y_nm})).unwrap();
}

fn remote_split(s: &mut Session) {
    let p = s.project().unwrap();
    let term = p.symbols[2].terminals()[0];
    let wire = p.wires.iter().find(|w| w.endpoints().contains(&WireEndpoint::Terminal(term))).unwrap().id();
    run(s, crate::DELETE_WIRE, json!({"wire":wire})).unwrap();
    name_terminal(s, 2, 0);
}

fn prepare(s: &mut Session) -> Value {
    run(s, eco::PREVIEW_UPDATE, json!({})).unwrap()["board_update_preview"].clone()
}

fn apply(s: &mut Session, report: &Value) {
    let candidate = s.checked_eco_candidate().unwrap().clone();
    let encoded = crate::persistence::encode_documents(candidate.clone()).unwrap();
    run(s, eco::APPLY_UPDATE, json!({"plan_token":report["plan_token"]})).unwrap();
    assert!(Arc::ptr_eq(&candidate, &s.snapshot().unwrap()));
    assert_eq!(bytes(s), encoded);
}

/// Verify remote net splits and net-ordinal reindexing do not mark an unchanged pre-existing short as newly affected.
#[test]
fn a_net_locality_remote_peer_and_ordinal_reindex_leave_existing_short_unmarked() {
    for reindex in [false, true] {
        let mut s = bridged_split(Bridge::Track);
        let a = fp(&s, 1);
        let old_short = shorts(&s, 0);
        assert_eq!(old_short.len(), 1);
        let track = view(&s).tracks()[0].id;
        let (aid, _) = pad(&s, a, "2");
        let (cid, _) = pad(&s, fp(&s, 2), "2");
        let copper = view(&s).copper().unwrap();
        assert_eq!(copper.tracks[&track], copper.pads[&(aid.clone(), "2".into())]);
        assert_ne!(copper.tracks[&track], copper.pads[&(cid, "2".into())]);
        let reference = pick(&mut s, a, "pad.center", Some("2"));
        add(&mut s, "horizontal", origin(), reference);
        let component = s.project().unwrap().symbols[1].component;
        let remote = s.project().unwrap().symbols[2].component;
        let n = |s: &Session, c, t: &str| s.project().unwrap().board.baseline.as_ref().unwrap().terminal_net_index()[&(c, t)];
        let old_other = n(&s, component, "2");
        assert_eq!(n(&s, component, "1"), n(&s, remote, "1"));
        assert_ne!(n(&s, component, "1"), old_other);
        if reindex {
            name_terminal_off_wire(&mut s, 0, 1);
        } else {
            remote_split(&mut s);
        }
        let before = s.snapshot().unwrap();
        let (report, ops) = trace(|| prepare(&mut s));
        assert!(!ops.iter().any(|op| matches!(op, Op::Marked { .. })), "{ops:?}");
        apply(&mut s, &report);
        if reindex {
            assert_ne!(n(&s, component, "2"), old_other);
            assert_eq!(n(&s, component, "1"), n(&s, remote, "1"));
        } else {
            assert_ne!(n(&s, component, "1"), n(&s, remote, "1"));
        }
        let final_short = shorts(&s, 0);
        assert_eq!(final_short.len(), 1);
        assert_eq!(final_short[0].items, old_short[0].items);
        assert_eq!(s.project().unwrap().board.tracks, before.board.tracks);
        assert_eq!(s.project().unwrap().board.vias, before.board.vias);
        assert_eq!(s.project().unwrap().board.footprints(), before.board.footprints());
    }
}

/// Verify deleting a touching track marks the local island as affected while deleting a remote same-net branch does not.
#[test]
fn a_net_locality_vanished_contact_not_remote_same_net() {
    for touches in [false, true] {
        let mut s = bridged_split_with(Bridge::Track, |s, at| {
            let at = if touches { at } else { pad(s, fp(s, 2), "2").1 };
            let layer = copper_layers(s)[0];
            route(s, layer, &[at, Point { x_nm: at.x_nm, y_nm: at.y_nm + 2_000_000 }]).unwrap();
        });
        let a = fp(&s, 1);
        let reference = pick(&mut s, a, "pad.center", Some("2"));
        add(&mut s, "horizontal", origin(), reference);
        let (aid, _) = pad(&s, a, "2");
        let branch = view(&s).tracks().iter().find(|t| t.start.x_nm == t.end.x_nm).unwrap().id;
        let bridge = view(&s).tracks().iter().find(|t| t.start.x_nm != t.end.x_nm).unwrap().id;
        let copper = view(&s).copper().unwrap();
        assert_eq!(copper.tracks[&branch] == copper.tracks[&bridge], touches);
        let observer: Arc<Observe> = Arc::default();
        s.observe_edits(Some(observer.clone()));
        let command = |s: &mut Session| run(s, PREVIEW, json!({"intent":{"command":"pcb.delete_items","params":{"items":{"tracks":[branch]}}}}));
        if touches {
            let (error, ops) = trace(|| unchanged(&mut s, command));
            assert_eq!(error.details()["reason"], "affected_short");
            assert!(ops.iter().any(|op| matches!(op, Op::Marked {nodes,physical:true,electrical:false} if nodes.contains(&Key::Track(bridge)) && nodes.contains(&Key::Land(aid.clone(), "2".into())) && !nodes.contains(&Key::Track(branch)))));
            assert!(ops.iter().any(|op| matches!(op, Op::VanishedCandidates { removed: 1, candidates: 1, .. })));
            assert!(observer.0.lock().unwrap().is_empty());
        } else {
            let (report, ops) = trace(|| command(&mut s).unwrap());
            assert!(!ops.iter().any(|op| matches!(op, Op::Marked { .. })));
            let review = &report["relation_preview"];
            run(&mut s, super::commands::APPLY, super::tests::decision(review)).unwrap();
            assert_eq!(observer.0.lock().unwrap().len(), 1);
            assert_eq!(shorts(&s, 0).len(), 1);
        }
    }
}

/// Verify an explicit via whose net alias changes during a schematic split is marked electrically changed during ECO.
#[test]
fn a_net_locality_explicit_via_alias_changes_without_authored_copper_edit() {
    let mut s = routed_fixture();
    let a = fp(&s, 0);
    let (aid, at) = pad(&s, a, "2");
    let target = view(&s).net_class_target_for_copper(&format!("{aid}:2")).unwrap().unwrap();
    run(&mut s, crate::ADD_VIA, json!({"at":at,"target":target})).unwrap();
    let via = view(&s).vias()[0].clone();
    let address = via.net_assignment.unwrap();
    let component = s.project().unwrap().symbols[0].component;
    let is_aliased = |s: &Session| {
        let p = s.project().unwrap();
        assert_eq!(p.via_net_state(address), "active");
        let accepted = p.board.baseline.as_ref().unwrap().terminal_net_index()[&(component, "1")];
        p.board_intent_memberships().ids[&address.net] == accepted
    };
    assert!(is_aliased(&s));
    remote_split(&mut s);
    assert!(!is_aliased(&s));
    let reference = pick(&mut s, a, "pad.center", Some("2"));
    add(&mut s, "horizontal", origin(), reference);
    let before = s.snapshot().unwrap();
    let (report, ops) = trace(|| prepare(&mut s));
    assert!(ops.iter().any(|op| matches!(op, Op::Marked {nodes,physical:false,electrical:true} if nodes.contains(&Key::Via(via.id)) && nodes.contains(&Key::Land(aid.clone(), "2".into())))), "{ops:?}");
    apply(&mut s, &report);
    assert!(is_aliased(&s));
    assert_eq!(view(&s).vias(), &[via]);
    assert_eq!(s.project().unwrap().board.footprints(), before.board.footprints());
    assert_eq!(s.project().unwrap().board.tracks, before.board.tracks);
    assert!(shorts(&s, 0).is_empty());
    let saved = bytes(&s);
    s.open_snapshot(crate::persistence::decode_documents(&saved).unwrap());
    assert_eq!(bytes(&s), saved);
    assert!(is_aliased(&s));
    assert_eq!(run(&mut s, super::commands::LIST, json!({})).unwrap()["relations"][0]["status"], "reference");
}

/// Verify reordering inner copper strata leaves pre-existing shorts unmarked while removing occupied layers marks them affected.
#[test]
fn a_net_locality_layer_reorder_is_not_membership_change() {
    use crate::board::{definition::CopperBinding, setup::BoardSetup};
    let mut s = bridged_split(Bridge::Track);
    let a = fp(&s, 1);
    let mut p = s.project().unwrap().clone();
    let f = &p.board.footprints()[a];
    let component = format!("component-{}", f.component);
    let mut d = p.board.definition_for(f).unwrap().clone();
    d.revision += 1;
    let land = d.pads.iter_mut().find(|pad| pad.number == "2").unwrap();
    land.copper = CopperBinding::AllCopper;
    land.drill_nm = Some(100_000);
    let (library, name, revision) = d.key();
    Arc::make_mut(&mut p.board).definitions.insert(d.key(), Arc::new(d));
    s.project = Some(Arc::new(p));
    run(
        &mut s,
        crate::ASSIGN_FOOTPRINT,
        json!({"component":component,"library":library,"definition":name,"definition_revision":revision,"mapping":{"1":"2","2":"1"}}),
    )
    .unwrap();
    let legacy = prepare(&mut s);
    run(&mut s, eco::APPLY_UPDATE, json!({"plan_token":legacy["plan_token"]})).unwrap();
    let two = serde_json::to_value(view(&s).setup().unwrap()).unwrap();
    let four = serde_json::to_value(BoardSetup::preset(4).unwrap()).unwrap();
    let mut setup = two.clone();
    setup["layers"]
        .as_array_mut()
        .unwrap()
        .extend(four["layers"].as_array().unwrap().iter().filter(|l| l["purpose"] == "copper" && l.get("side").is_none()).cloned());
    setup["stackup"]["strata"].as_array_mut().unwrap().splice(2..2, four["stackup"]["strata"].as_array().unwrap()[2..6].iter().cloned());
    run(&mut s, crate::SET_BOARD_SETUP, json!({"setup":setup,"resolve_existing_footprints":true})).unwrap();
    let reference = pick(&mut s, a, "pad.center", Some("2"));
    add(&mut s, "horizontal", origin(), reference);
    let before = s.snapshot().unwrap();
    let short = shorts(&s, 0);
    assert_eq!(short.len(), 1);
    let old_order = setup["stackup"]["strata"].clone();
    setup["stackup"]["strata"].as_array_mut().unwrap().swap(2, 4);
    assert_ne!(setup["stackup"]["strata"], old_order);
    let (r, ops) = trace(|| run(&mut s, crate::SET_BOARD_SETUP, json!({"setup":setup,"resolve_existing_footprints":true})));
    r.unwrap();
    assert!(!ops.iter().any(|op| matches!(op, Op::Marked { .. })));
    assert_eq!(shorts(&s, 0)[0].items, short[0].items);
    assert_eq!(s.project().unwrap().board.tracks, before.board.tracks);
    assert_eq!(s.project().unwrap().board.footprints(), before.board.footprints());
    assert_eq!(serde_json::to_value(view(&s).setup().unwrap().stackup()).unwrap()["strata"], setup["stackup"]["strata"]);
    let (e, ops) = trace(|| unchanged(&mut s, |s| run(s, crate::SET_BOARD_SETUP, json!({"setup":two,"resolve_existing_footprints":true}))));
    assert_eq!(e.details()["reason"], "affected_short");
    assert!(ops.iter().any(|op| matches!(op, Op::Marked { physical: true, electrical: false, .. })));
}

/// A long single island with only adjacent chain contacts, opposed by a disjoint grid
/// of original copper removed through the production Delete Tracks command.
#[test]
fn a_net_locality_bulk_remote_tracks_use_vanished_broad_phase() {
    use crate::board::{geometry::Contour, track::Track};
    use uuid::Uuid;
    let mut s = bridged_split(Bridge::Track);
    let a = fp(&s, 1);
    let (aid, at) = pad(&s, a, "2");
    let reference = pick(&mut s, a, "pad.center", Some("2"));
    add(&mut s, "horizontal", origin(), reference);
    let layer = copper_layers(&s)[0];
    let mut p = s.project().unwrap().clone();
    let tracks = &mut Arc::make_mut(&mut p.board).tracks;
    let mut removed = Vec::new();
    let mut end = at;
    let mut chain = Vec::new();
    for i in 0..10_000 {
        let start = end;
        end.y_nm += 50_000; // Pitch exceeds the 10,000 nm copper diameter: skip-one pairs cannot touch.
        let id = Uuid::from_u128(1 + i as u128);
        chain.push(id);
        tracks.push(Track { id, layer, locked: false, width_nm: 10_000, start, end });
        let id = Uuid::from_u128(10_001 + i as u128);
        let x_nm = -300_000_000 + (i % 100) * 50_000;
        let y_nm = -300_000_000 + (i / 100) * 50_000;
        removed.push(id);
        tracks.push(Track { id, layer, locked: false, width_nm: 10_000, start: Point { x_nm, y_nm }, end: Point { x_nm: x_nm + 20_000, y_nm } });
    }
    tracks.sort_by_key(|t| t.id);
    let saved = crate::persistence::encode_documents(Arc::new(p)).unwrap();
    s.open_snapshot(crate::persistence::decode_documents(&saved).unwrap());
    assert_eq!(bytes(&s), saved);
    let source = view(&s);
    let indexed = |id| &source.tracks()[source.tracks().binary_search_by_key(&id, |track| track.id).unwrap()];
    let contour = |track: &Track| Contour::capsule(track.start, track.end, track.width_nm as f64 / 2.);
    // Native contour oracles on the round-tripped records. Monotone equal pitch makes
    // skip-one the nearest nonadjacent pair; all farther apart have a larger gap.
    for ids in chain.windows(3) {
        let [a, b, c] = [contour(indexed(ids[0])), contour(indexed(ids[1])), contour(indexed(ids[2]))];
        assert!(a.touches(&b) && b.touches(&c) && !a.touches(&c));
    }
    let old_short = shorts(&s, 0);
    assert_eq!(old_short.len(), 1);
    let copper = source.copper().unwrap();
    let island = copper.pads[&(aid, "2".into())];
    assert!(chain.iter().all(|id| copper.tracks[id] == island));
    assert!(removed.iter().all(|id| copper.tracks[id] != island));
    let before = source.tracks().len();
    let (r, ops) = trace(|| run(&mut s, crate::DELETE_TRACKS, json!({"tracks":removed})));
    r.unwrap();
    assert_eq!(view(&s).tracks().len(), before - 10_000);
    assert!(!ops.iter().any(|op| matches!(op, Op::Marked { .. })));
    assert!(ops.iter().any(|op| matches!(op, Op::VanishedCandidates{removed:10_000, queries, candidates:0} if *queries >= 10_000)), "{ops:?}");
    let final_short = shorts(&s, 0);
    assert_eq!(final_short.len(), 1);
    assert_eq!(final_short[0].items, old_short[0].items);
}

/// Add native placements of one pinned synthetic 128-land definition. Only install the
/// immutable fixture asset privately; assignment, optional ECO and placement are public.
fn add_pad_columns(s: &mut Session, count: i64) {
    use crate::board::definition::{CopperBinding, PadShape, RectPad, basic_components};
    let mut d = basic_components("resistor-0402").unwrap().as_ref().clone();
    d.id = "relation-work-fixture".into();
    d.pads = (1..=128)
        .map(|n| RectPad {
            number: n.to_string(),
            center: Point { x_nm: 0, y_nm: (n - 1) * 5_000 },
            width_nm: 2_000,
            height_nm: 2_000,
            rotation: 0,
            shape: PadShape::Circle,
            copper: CopperBinding::ComponentSide,
            opposite_copper: None,
            pad_stack: None,
            corner_radius_nm: 0,
            drill_nm: None,
            plated_slot: None,
            machining: Vec::new(),
            process: None,
            castellated: false,
            finished_hole: None,
        })
        .collect();
    d.validate().unwrap();
    let key = d.key();
    let d = Arc::new(d);
    let unconnected: Vec<_> = (3..=128).map(|n| n.to_string()).collect();
    for i in 0..count {
        run(s, crate::PLACE_RESISTOR, json!({"x_nm":50_000_000 + i * 10_000_000,"y_nm":100_000_000})).unwrap();
        let mut p = s.project().unwrap().clone();
        let component = format!("component-{}", p.components.keys().next_back().unwrap());
        Arc::make_mut(&mut p.board).definitions.insert(key.clone(), d.clone());
        s.project = Some(Arc::new(p));
        run(
            s,
            crate::ASSIGN_FOOTPRINT,
            json!({"component":component,"library":key.0,"definition":key.1,"definition_revision":key.2,
            "mapping":{"1":"1","2":"2"},"unconnected_pads":unconnected}),
        )
        .unwrap();
        if s.project().unwrap().board.baseline.is_some() {
            let report = prepare(s);
            run(s, eco::APPLY_UPDATE, json!({"plan_token":report["plan_token"]})).unwrap();
        }
        run(s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":50_000_000,"y_nm":100_000_000 + i * 1_000_000})).unwrap();
    }
}

/// A direct public removal has no added-copper job and must not pay the old all-X sweep
/// during final preparation. Bound the actual walk, not just surviving pair emissions.
#[test]
fn a_net_locality_remote_delete_bounds_final_pad_walk() {
    let mut s = Session::default();
    run(&mut s, "project.new", json!({"create_board":true})).unwrap();
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    add_pad_columns(&mut s, 32);
    let layer = copper_layers(&s)[0];
    route(&mut s, layer, &[Point { x_nm: -50_000_000, y_nm: -50_000_000 }, Point { x_nm: -49_000_000, y_nm: -50_000_000 }]).unwrap();
    let remote = view(&s).tracks()[0].id;
    let reference = pick(&mut s, 0, "pad.center", Some("1"));
    add(&mut s, "horizontal", origin(), reference);
    let saved = bytes(&s);
    s.open_snapshot(crate::persistence::decode_documents(&saved).unwrap());
    assert_eq!(bytes(&s), saved);
    let before = s.snapshot().unwrap();
    let lands = crate::board::track::lands(view(&s));
    let n = lands.len();
    assert_eq!(n, 32 * 128);
    let mut bounds: Vec<_> = lands.iter().map(|land| land.contour().bounds()).collect();
    bounds.sort_by(|a, b| a[1].total_cmp(&b[1]));
    assert!(bounds.iter().all(|b| b[0] == bounds[0][0] && b[2] == bounds[0][2]));
    assert!(bounds.windows(2).all(|b| b[0][3] < b[1][1]));
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    let revision = s.revision();
    let (result, ops) = trace_final_pads(|| run(&mut s, crate::DELETE_TRACKS, json!({"tracks":[remote]})));
    result.unwrap();
    assert!(
        ops.iter().any(|op| matches!(op, Op::FinalPadWork { pads, units, candidates: 0, contacts: 0 }
        if *pads == n && (2*n..=32*n).contains(units))),
        "{ops:?}"
    );
    assert!(ops.iter().any(|op| matches!(op, Op::VanishedCandidates { removed: 1, queries: 128, candidates: 0 })), "{ops:?}");
    assert!(!ops.iter().any(|op| matches!(op, Op::Marked { .. })));
    assert_eq!(ops.iter().filter(|op| matches!(op, Op::Publish(super::RelationStage::Outer))).count(), 1);
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(observer.0.lock().unwrap().len(), 1);
    assert!(view(&s).tracks().is_empty());
    assert_eq!(s.project().unwrap().board.footprints(), before.board.footprints());
    assert_eq!(s.project().unwrap().board.relations, before.board.relations);
}

/// The same indexed final pass must retain true direct pad contact even after the last
/// track disappears. A short on that physically marked two-land island is not approvable.
#[test]
fn a_net_locality_final_pad_walk_keeps_native_direct_contact() {
    let mut s = bridged_split_with(Bridge::Pads, |s, at| {
        let layer = copper_layers(s)[0];
        route(s, layer, &[at, Point { x_nm: at.x_nm, y_nm: at.y_nm + 2_000_000 }]).unwrap();
    });
    add_pad_columns(&mut s, 1);
    let branch = view(&s).tracks()[0].id;
    let violations = shorts(&s, 0);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].items.len(), 3);
    let named: Vec<_> = violations[0].items.iter().filter_map(|item| item.split_once(':')).collect();
    assert_eq!(named.len(), 2);
    let index = view(&s).footprints().position(|f| f.id == named[0].0).unwrap();
    let reference = pick(&mut s, index, "fp.origin", None);
    add(&mut s, "aligned", origin(), reference);
    let saved = bytes(&s);
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    let (error, ops) = trace_final_pads(|| unchanged(&mut s, |s| run(s, crate::DELETE_TRACKS, json!({"tracks":[branch]}))));
    assert_eq!(error.details()["reason"], "affected_short");
    assert!(
        ops.iter().any(|op| matches!(op, Op::FinalPadWork { pads: 134, units, candidates, contacts }
        if *units > *candidates && *candidates >= *contacts && *contacts >= 1)),
        "{ops:?}"
    );
    assert!(
        ops.iter().any(|op| matches!(op, Op::Marked { nodes, physical:true, electrical:false }
        if nodes.len() == 2 && named.iter().all(|&(fp, pad)| nodes.contains(&Key::Land(fp.into(),pad.into()))))),
        "{ops:?}"
    );
    assert!(ops.iter().any(|op| matches!(op, Op::VanishedCandidates { removed: 1, candidates: 1, .. })));
    assert!(observer.0.lock().unwrap().is_empty());
    assert_eq!(bytes(&s), saved);
}

/// A track merge publishes its worker's candidate directly, so the shared detached preparation
/// must run the relation island check. Absorbing a stacked duplicate is a deletion-only merge
/// with no native contact phase; the vanished copy still marks the shorted island that holds a
/// relation's footprint, so the merge is refused without editing, through the command and the
/// native job. Without the relation the same merge publishes once.
#[test]
fn a_net_locality_track_merge_of_duplicate_on_shorted_relation_island_is_refused() {
    for related in [true, false] {
        let mut s = bridged_split_with(Bridge::Pads, |s, at| {
            let layer = copper_layers(s)[0];
            let branch = [at, Point { x_nm: at.x_nm, y_nm: at.y_nm + 2_000_000 }];
            route(s, layer, &branch).unwrap();
            route(s, layer, &branch).unwrap();
        });
        let tracks: Vec<_> = view(&s).tracks().iter().map(|track| track.id).collect();
        assert_eq!(tracks.len(), 2);
        let violations = shorts(&s, 0);
        assert_eq!(violations.len(), 1);
        if related {
            let named: Vec<_> = violations[0].items.iter().filter_map(|item| item.split_once(':')).collect();
            let index = view(&s).footprints().position(|f| f.id == named[0].0).unwrap();
            let reference = pick(&mut s, index, "fp.origin", None);
            add(&mut s, "aligned", origin(), reference);
        }
        let board = view(&s).target.board;
        let saved = bytes(&s);
        let revision = s.revision();
        let observer: Arc<Observe> = Arc::default();
        s.observe_edits(Some(observer.clone()));
        if related {
            let params = json!({"board":board,"tracks":tracks,"expected_revision":revision});
            let mut job = s.prepare_copper_edit(crate::MERGE_TRACKS, &params).unwrap();
            while !job.step(1024) {}
            let error = job.take_result().err().unwrap();
            assert_eq!(error.details()["reason"], "affected_short", "{error:?}");
            let (error, ops) = trace(|| unchanged(&mut s, |s| run(s, crate::MERGE_TRACKS, json!({"board":board,"tracks":tracks}))));
            assert_eq!(error.details()["reason"], "affected_short", "{error:?}");
            assert!(ops.iter().any(|op| matches!(op, Op::VerifyReferences)), "{ops:?}");
            assert!(ops.iter().any(|op| matches!(op, Op::Marked { physical: true, .. })), "{ops:?}");
            assert!(!ops.iter().any(|op| matches!(op, Op::Publish(_))), "{ops:?}");
            assert!(observer.0.lock().unwrap().is_empty());
            assert_eq!(bytes(&s), saved);
        } else {
            let result = run(&mut s, crate::MERGE_TRACKS, json!({"board":board,"tracks":tracks})).unwrap();
            assert_eq!(result["merge_tracks"]["removed"].as_array().unwrap().len(), 1, "{result}");
            assert_eq!(result["merge_tracks"]["reshaped"], json!([]), "deletion only: {result}");
            assert_eq!(s.revision(), revision + 1);
            assert_eq!(view(&s).tracks().len(), 1);
            assert_eq!(observer.0.lock().unwrap().len(), 1);
        }
    }
}

/// Verify a native ECO pad move refuses with `affected_short` when lands collide and succeeds cleanly when kept clear.
#[test]
fn a_net_locality_native_eco_changed_land_short_and_clean_control() {
    for touches in [false, true] {
        let mut s = routed_fixture();
        let i = fp(&s, 1);
        let p = s.project().unwrap();
        let f = &p.board.footprints()[i];
        let id = f.id;
        let component = f.component;
        let (other, _) = pad(&s, i, "1");
        let mut def = p.board.definitions[&f.key().unwrap()].as_ref().clone();
        let sibling = def.pads.iter().find(|p| p.number == "1").unwrap().center;
        let moved = def.pads.iter_mut().find(|p| p.number == "2").unwrap();
        moved.center = Point { x_nm: sibling.x_nm, y_nm: sibling.y_nm + if touches { 0 } else { 3_000_000 } };
        def.revision += 1;
        let (library, name, revision) = def.key();
        let reference = pick(&mut s, i, "fp.origin", None);
        add(&mut s, "horizontal", origin(), reference);
        // Install only the fixture-owned definition; mapping and desired intent still pass through native assignment.
        // Include untouched native copper, not a geometry-only board with an empty track table.
        let front = copper_layers(&s)[0];
        route(&mut s, front, &[Point { x_nm: 30_000_000, y_nm: 30_000_000 }, Point { x_nm: 31_000_000, y_nm: 30_000_000 }]).unwrap();
        let before = s.snapshot().unwrap();
        let mut p = before.as_ref().clone();
        Arc::make_mut(&mut p.board).definitions.insert(def.key(), Arc::new(def));
        s.project = Some(Arc::new(p));
        run(&mut s, crate::ASSIGN_FOOTPRINT, json!({"component":format!("component-{component}"),"library":library,"definition":name,"definition_revision":revision,"mapping":{"1":"2","2":"1"}})).unwrap();
        let action = |s: &mut Session| run(s, eco::PREVIEW_UPDATE, json!({}));
        if touches {
            let (err, ops) = trace(|| unchanged(&mut s, action));
            assert_eq!(err.details()["reason"], "affected_short");
            assert!(ops.iter().any(|op| matches!(op, Op::Marked {nodes,physical:true,electrical:false} if nodes.contains(&Key::Land(other.clone(), "1".into())) && nodes.contains(&Key::Land(other.clone(), "2".into())))));

            // An unrelated missing package must not hide the choices needed to defer the short.
            run(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":60_000_000,"y_nm":0})).unwrap();
            for args in [json!({}), json!({"exclude_changes":[]})] {
                let report = &run(&mut s, eco::PREVIEW_UPDATE, args).unwrap()["board_update_preview"];
                let choices = report["change_choices"].as_array().unwrap();
                let blocked = &choices.iter().find(|row| row["blocked_by"].is_number()).unwrap()["id"];
                let token = &report["plan_token"];
                let refusal = unchanged(&mut s, |s| run(s, eco::APPLY_UPDATE, json!({"plan_token":token})));
                assert_eq!(refusal.to_string(), err.to_string());
                let explicit = unchanged(&mut s, |s| run(s, eco::PREVIEW_UPDATE, json!({"exclude_changes":[blocked]})));
                assert_eq!(explicit.details()["reason"], "affected_short");
                assert_eq!(s.board_update_report().unwrap(), *report);
            }
        } else {
            let (r, ops) = trace(|| action(&mut s).unwrap());
            assert!(ops.iter().any(|op| matches!(op, Op::Marked { physical: true, .. })));
            let r = &r["board_update_preview"];
            let remap = &r["relation_detail"]["remaps"][0]["id"];
            run(&mut s, eco::APPLY_UPDATE, json!({"plan_token":r["plan_token"],"accept_loss":[],"confirm_remaps":[remap]})).unwrap();
            assert_eq!(s.project().unwrap().board.footprints()[i].id, id);
            assert!(shorts(&s, 0).is_empty());
        }
        assert_eq!(s.project().unwrap().board.tracks, before.board.tracks);
        assert_eq!(s.project().unwrap().board.vias, before.board.vias);
    }
}

/// Insert `count` deterministic, disjoint off-board tracks in canonical ascending ID order so
/// copper-edit preparation and relation checking run on large track tables without unrelated shorts.
fn seed_disjoint_tracks(s: &mut Session, count: usize) -> uuid::Uuid {
    let layer = copper_layers(s)[0];
    let mut project = s.project().unwrap().clone();
    let tracks = &mut Arc::make_mut(&mut project.board).tracks;
    tracks.reserve(count);
    for i in 0..count {
        let row = (i / 256) as i64;
        let col = (i % 256) as i64;
        let x0 = 30_000_000 + col * 1_000_000;
        let y = 30_000_000 + row * 1_000_000;
        tracks.push(crate::board::track::Track {
            id: uuid::Uuid::from_u128(0x1000_0000_0000_0000_0000_0000_0000_0001 + i as u128),
            locked: false,
            layer,
            width_nm: 200_000,
            start: Point { x_nm: x0, y_nm: y },
            end: Point { x_nm: x0 + 500_000, y_nm: y },
        });
    }
    tracks.sort_by_key(|track| track.id);
    let target = tracks[0].id;
    s.open_snapshot(Arc::new(project));
    target
}

/// Deleting a remote track on a board whose only relation names a removed footprint runs shared
/// candidate preparation and publishes once, but walks no routed or pad contacts: no final island
/// can hold a land of a named footprint. A surviving named footprint keeps the contact walk.
#[test]
fn a_net_locality_lost_only_relation_skips_the_contact_walk() {
    for lost in [false, true] {
        let mut s = routed_fixture();
        let named = fp(&s, 1);
        let reference = pick(&mut s, named, "fp.origin", None);
        add(&mut s, "horizontal", origin(), reference);
        if lost {
            let id = s.project().unwrap().board.footprints()[named].id;
            let preview = reviewed(&mut s, crate::board::clipboard::DELETE, json!({"items":{"footprints":[format!("footprint-{id}")]}}));
            run(&mut s, APPLY, decision(&preview)).unwrap();
            assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "lost");
        }
        let target = seed_disjoint_tracks(&mut s, 4);
        let relations = s.project().unwrap().board.relations.clone();
        let revision = s.revision();
        let (result, ops) = trace_final_pads(|| run(&mut s, crate::DELETE_TRACKS, json!({"tracks":[target]})));
        result.unwrap();
        assert_eq!(ops.iter().any(|op| matches!(op, Op::FinalPadWork { .. })), !lost, "{ops:?}");
        assert_eq!(ops.iter().filter(|op| matches!(op, Op::Publish(super::RelationStage::Outer))).count(), 1, "{ops:?}");
        assert_eq!(s.revision(), revision + 1);
        assert!(view(&s).tracks().iter().all(|track| track.id != target));
        assert_eq!(s.project().unwrap().board.relations, relations);
    }
}

/// Ordinary copper edits (`pcb.move_tracks`, `pcb.add_tracks`, `pcb.delete_tracks`) must finalize
/// relation island checks on the budgeted worker job rather than rebuilding full-board islands on
/// `commit_copper_edit`. Cancellation, stale commits, and `affected_short` refusals stay atomic.
#[test]
fn a_net_locality_copper_commit_has_zero_island_builds_and_refusal_is_atomic() {
    let mut s = routed_fixture();
    let fp1 = fp(&s, 1);
    let reference = pick(&mut s, fp1, "fp.origin", None);
    add(&mut s, "horizontal", origin(), reference);
    let target = seed_disjoint_tracks(&mut s, 512);
    let board = view(&s).target.board;
    let layer = copper_layers(&s)[0];
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));

    // 1. Budgeted step + drop cancellation leaves all session state untouched.
    let saved = bytes(&s);
    let before_rev = s.revision();
    let before_ptr = s.snapshot().unwrap();
    let move_params = json!({"board":board,"tracks":[target],"dx_nm":100_000,"dy_nm":0,"expected_revision":before_rev});
    {
        let mut canceled = s.prepare_copper_edit(crate::MOVE_TRACKS, &move_params).unwrap();
        assert!(!canceled.step(16), "small budget must yield before completing a 512-track job");
    }
    assert!(Arc::ptr_eq(&before_ptr, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), before_rev);
    assert_eq!(bytes(&s), saved);
    assert!(observer.0.lock().unwrap().is_empty());

    // 2. MOVE_TRACKS: budgeted worker finishes finalization; commit_copper_edit only publishes.
    let mut job = s.prepare_copper_edit(crate::MOVE_TRACKS, &move_params).unwrap();
    let mut steps = 0usize;
    while !job.step(64) {
        steps += 1;
    }
    assert!(steps > 1, "worker preparation should execute across multiple bounded steps");
    let prepared = job.take_result().unwrap().unwrap();
    let (commit_result, ops) = trace_final_pads(|| s.commit_copper_edit(prepared));
    assert_eq!(commit_result.unwrap(), before_rev + 1);
    assert!(!ops.iter().any(|op| matches!(op, Op::FinalPadWork { .. })), "commit must not rebuild islands: {ops:?}");
    assert!(!ops.iter().any(|op| matches!(op, Op::Prepare(_) | Op::VerifyReferences | Op::Marked { .. })), "{ops:?}");
    assert_eq!(ops.iter().filter(|op| matches!(op, Op::Publish(super::RelationStage::Outer))).count(), 1, "{ops:?}");
    assert_eq!(observer.0.lock().unwrap().len(), 1);

    // 3. ADD_TRACKS: commit_copper_edit also performs zero island builds or relation verification.
    let add_params = json!({
        "board": board,
        "layer": layer,
        "width_nm": 200_000,
        "points": [{"x_nm": 20_000_000, "y_nm": 20_000_000}, {"x_nm": 20_500_000, "y_nm": 20_000_000}],
        "expected_revision": s.revision(),
    });
    let mut job = s.prepare_copper_edit(crate::ADD_TRACKS, &add_params).unwrap();
    while !job.step(64) {}
    let prepared = job.take_result().unwrap().unwrap();
    let (commit_result, ops) = trace_final_pads(|| s.commit_copper_edit(prepared));
    assert_eq!(commit_result.unwrap(), before_rev + 2);
    assert!(!ops.iter().any(|op| matches!(op, Op::FinalPadWork { .. })), "commit must not rebuild islands: {ops:?}");
    assert!(!ops.iter().any(|op| matches!(op, Op::Prepare(_) | Op::VerifyReferences | Op::Marked { .. })), "{ops:?}");
    assert_eq!(ops.iter().filter(|op| matches!(op, Op::Publish(super::RelationStage::Outer))).count(), 1, "{ops:?}");

    // 4. Stale prepared edit is refused atomically without mutating state or notifying observer.
    let stale_params = json!({"board":board,"tracks":[target],"dx_nm":100_000,"dy_nm":0,"expected_revision":s.revision()});
    let mut stale_job = s.prepare_copper_edit(crate::MOVE_TRACKS, &stale_params).unwrap();
    while !stale_job.step(usize::MAX) {}
    let stale_prepared = stale_job.take_result().unwrap().unwrap();
    let nudge_params = json!({"board":board,"tracks":[target],"dx_nm":50_000,"dy_nm":0,"expected_revision":s.revision()});
    run(&mut s, crate::MOVE_TRACKS, nudge_params).unwrap();
    let saved_after_nudge = bytes(&s);
    let rev_after_nudge = s.revision();
    let ptr_after_nudge = s.snapshot().unwrap();
    let obs_before = observer.0.lock().unwrap().len();
    let err = s.commit_copper_edit(stale_prepared).unwrap_err();
    assert!(err.to_string().contains("stale"), "{err}");
    assert!(Arc::ptr_eq(&ptr_after_nudge, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), rev_after_nudge);
    assert_eq!(bytes(&s), saved_after_nudge);
    assert_eq!(observer.0.lock().unwrap().len(), obs_before);

    // 5. Worker-side affected_short refusal on MOVE_TRACKS (detaching from a shorted relation
    // island, clear of native short checks) and DELETE_TRACKS is atomic; without a relation,
    // the same MOVE_TRACKS succeeds.
    for related in [true, false] {
        let mut shorted = bridged_split_with(Bridge::Pads, |s, at| {
            let layer = copper_layers(s)[0];
            route(s, layer, &[at, Point { x_nm: at.x_nm, y_nm: at.y_nm + 2_000_000 }]).unwrap();
        });
        let violations = shorts(&shorted, 0);
        assert_eq!(violations.len(), 1);
        if related {
            let named: Vec<_> = violations[0].items.iter().filter_map(|item| item.split_once(':')).collect();
            let index = view(&shorted).footprints().position(|f| f.id == named[0].0).unwrap();
            let reference = pick(&mut shorted, index, "fp.origin", None);
            add(&mut shorted, "aligned", origin(), reference);
        }
        let track_id = view(&shorted).tracks()[0].id;
        let sboard = view(&shorted).target.board;
        let ssaved = bytes(&shorted);
        let srev = shorted.revision();
        let sptr = shorted.snapshot().unwrap();
        let sobs: Arc<Observe> = Arc::default();
        shorted.observe_edits(Some(sobs.clone()));

        let mut move_job = shorted
            .prepare_copper_edit(
                crate::MOVE_TRACKS,
                &json!({"board":sboard,"tracks":[track_id],"dx_nm":50_000_000,"dy_nm":50_000_000,"expected_revision":srev}),
            )
            .unwrap();
        while !move_job.step(16) {}
        if related {
            let err = move_job.take_result().err().unwrap();
            assert_eq!(err.details()["reason"], "affected_short", "{err:?}");
            assert!(Arc::ptr_eq(&sptr, &shorted.snapshot().unwrap()));
            assert_eq!(shorted.revision(), srev);
            assert_eq!(bytes(&shorted), ssaved);
            assert!(sobs.0.lock().unwrap().is_empty());

            let mut del_job =
                shorted.prepare_copper_edit(crate::DELETE_TRACKS, &json!({"board":sboard,"tracks":[track_id],"expected_revision":srev})).unwrap();
            while !del_job.step(16) {}
            let err = del_job.take_result().err().unwrap();
            assert_eq!(err.details()["reason"], "affected_short", "{err:?}");
            assert!(Arc::ptr_eq(&sptr, &shorted.snapshot().unwrap()));
            assert_eq!(shorted.revision(), srev);
            assert_eq!(bytes(&shorted), ssaved);
            assert!(sobs.0.lock().unwrap().is_empty());
        } else {
            let prepared = move_job.take_result().unwrap().unwrap();
            assert_eq!(shorted.commit_copper_edit(prepared).unwrap(), srev + 1);
            assert_eq!(sobs.0.lock().unwrap().len(), 1);
        }
    }
}

/// Prepare and commit one ordinary track move with or without a relation present, and require the
/// editor-thread commit to publish once without rebuilding islands or preparing relations. Uses
/// 65,536 tracks in release builds (for scale benchmarking) and 512 tracks in debug builds.
/// Returns the prepare and commit wall times in milliseconds.
fn scale_copper_edit(with_relation: bool) -> (f64, f64) {
    #[cfg(not(debug_assertions))]
    const TRACKS: usize = 65_536;
    #[cfg(debug_assertions)]
    const TRACKS: usize = 512;

    let mut s = routed_fixture();
    if with_relation {
        let fp1 = fp(&s, 1);
        let reference = pick(&mut s, fp1, "fp.origin", None);
        add(&mut s, "horizontal", origin(), reference);
    }
    let target = seed_disjoint_tracks(&mut s, TRACKS);
    let board = view(&s).target.board;
    let params = json!({"board":board,"tracks":[target],"dx_nm":100_000,"dy_nm":0,"expected_revision":s.revision()});

    let t0 = std::time::Instant::now();
    let mut job = s.prepare_copper_edit(crate::MOVE_TRACKS, &params).unwrap();
    while !job.step(usize::MAX) {}
    let prepared = job.take_result().unwrap().unwrap();
    let prepare_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = std::time::Instant::now();
    let (commit_result, ops) = trace_final_pads(|| s.commit_copper_edit(prepared));
    let commit_ms = t1.elapsed().as_secs_f64() * 1000.0;
    commit_result.unwrap();

    assert!(!ops.iter().any(|op| matches!(op, Op::FinalPadWork { .. })), "commit must not rebuild islands: {ops:?}");
    assert!(!ops.iter().any(|op| matches!(op, Op::Prepare(_) | Op::VerifyReferences)), "{ops:?}");
    assert_eq!(ops.iter().filter(|op| matches!(op, Op::Publish(super::RelationStage::Outer))).count(), 1, "{ops:?}");

    let mode = if with_relation { "one_relation" } else { "no_relation" };
    println!("BENCH_65K tracks={TRACKS} mode={mode} prepare_ms={prepare_ms:.3} commit_ms={commit_ms:.3} total_ms={:.3}", prepare_ms + commit_ms);
    (prepare_ms, commit_ms)
}

/// At scale, one ordinary track move commits with a single publish and no relation preparation,
/// with and without a relation present. Wall time is measured only by the ignored timing run below.
#[test]
fn a_net_locality_scale_65k_copper_edit_bench() {
    for with_relation in [false, true] {
        scale_copper_edit(with_relation);
    }
}

/// Controlled performance run of the same edits: the editor-thread commit stays under 50 ms.
/// Run in release on an otherwise idle machine:
/// `cargo test --release -p pcbcraft-engine a_net_locality_scale_65k_copper_edit_timing -- --ignored`.
#[test]
#[ignore = "controlled release timing run; a descheduled test thread can exceed the wall-clock limit"]
fn a_net_locality_scale_65k_copper_edit_timing() {
    for with_relation in [false, true] {
        let (_, commit_ms) = scale_copper_edit(with_relation);
        assert!(commit_ms < 50.0, "editor-thread commit took {commit_ms:.3} ms (relation present: {with_relation})");
    }
}

/// Metadata-only copper edits (`pcb.set_copper_locked` on tracks or vias, and `pcb.set_test_point`
/// on vias or pads) must commit on a pre-existing shorted relation island without marking physical
/// or electrical changes, while physical move/delete of the same track or via still refuses with
/// `affected_short`.
#[test]
fn a_net_locality_metadata_only_copper_edits_commit_in_shorted_relation_island() {
    use crate::board::test_points::Sides;

    let mut s = bridged_split_with(Bridge::Pads, |s, at| {
        let layer = copper_layers(s)[0];
        let end = Point { x_nm: at.x_nm, y_nm: at.y_nm + 2_000_000 };
        route(s, layer, &[at, end]).unwrap();
        run(s, crate::ADD_VIA, json!({"at": end})).unwrap();
    });
    let track_id = view(&s).tracks()[0].id;
    let via_id = view(&s).vias()[0].id;
    let violations = shorts(&s, 0);
    assert_eq!(violations.len(), 1);
    let named: Vec<(String, String)> =
        violations[0].items.iter().filter_map(|item| item.split_once(':').map(|(fp, pad)| (fp.into(), pad.into()))).collect();
    assert_eq!(named.len(), 2);
    let copper = view(&s).copper().unwrap();
    let island = copper.pads[&(named[0].0.clone(), named[0].1.clone())];
    assert_eq!(copper.tracks[&track_id], island);
    assert_eq!(copper.vias[&via_id], island);

    let fp_index = view(&s).footprints().position(|f| f.id == named[0].0).unwrap();
    let reference = pick(&mut s, fp_index, "fp.origin", None);
    add(&mut s, "aligned", origin(), reference);
    let board = view(&s).target.board;

    // 1. Track lock and unlock commit via the fast path with zero island builds or markings.
    for locked in [true, false] {
        let rev = s.revision();
        let (res, ops) = trace_final_pads(|| run(&mut s, crate::SET_COPPER_LOCKED, json!({"board":board,"tracks":[track_id],"locked":locked})));
        res.unwrap();
        assert_eq!(s.revision(), rev + 1);
        assert_eq!(view(&s).tracks()[0].locked, locked);
        assert!(!ops.iter().any(|op| matches!(op, Op::Marked { .. } | Op::FinalPadWork { .. })), "{ops:?}");
    }

    // 2. Via lock and unlock commit via the fast path with zero island builds or markings.
    for locked in [true, false] {
        let rev = s.revision();
        let (res, ops) = trace_final_pads(|| run(&mut s, crate::SET_COPPER_LOCKED, json!({"board":board,"vias":[via_id],"locked":locked})));
        res.unwrap();
        assert_eq!(s.revision(), rev + 1);
        assert_eq!(view(&s).vias()[0].locked, locked);
        assert!(!ops.iter().any(|op| matches!(op, Op::Marked { .. } | Op::FinalPadWork { .. })), "{ops:?}");
    }

    // The bulk property edit locks both in one step, and never as an affected short.
    for locked in [true, false] {
        let rev = s.revision();
        run(&mut s, crate::SET_PROPERTY, json!({"board":board,"ids":[track_id,via_id],"property":"locked","value":locked})).unwrap();
        assert_eq!(s.revision(), rev + 1);
        assert_eq!((view(&s).tracks()[0].locked, view(&s).vias()[0].locked), (locked, locked));
    }

    // 3. Via test-point set and clear commit via the fast path with zero island builds or markings.
    for (sides, expected) in [(json!("top"), Some(Sides::Top)), (json!(null), None)] {
        let rev = s.revision();
        let (res, ops) = trace_final_pads(|| {
            run(&mut s, crate::SET_TEST_POINT, json!({"board":board,"target":{"kind":"via","via":via_id},"purpose":"assembly","sides":sides}))
        });
        res.unwrap();
        assert_eq!(s.revision(), rev + 1);
        assert_eq!(view(&s).vias()[0].test_points.assembly, expected);
        assert!(!ops.iter().any(|op| matches!(op, Op::Marked { .. } | Op::FinalPadWork { .. })), "{ops:?}");
    }

    // 4. Pad test-point set and clear on the shorted footprint also commit without marking.
    for sides in [json!("top"), json!(null)] {
        let rev = s.revision();
        let (res, ops) = trace_final_pads(|| {
            run(
                &mut s,
                crate::SET_TEST_POINT,
                json!({"board":board,"target":{"kind":"pad","footprint":named[0].0,"pad":named[0].1},"purpose":"fabrication","sides":sides}),
            )
        });
        res.unwrap();
        assert_eq!(s.revision(), rev + 1);
        assert!(!ops.iter().any(|op| matches!(op, Op::Marked { .. } | Op::FinalPadWork { .. })), "{ops:?}");
    }

    // 5. Physical move and delete on the same track and via still refuse atomically with affected_short.
    for (cmd, params) in [
        (crate::MOVE_TRACKS, json!({"board":board,"tracks":[track_id],"dx_nm":50_000_000,"dy_nm":50_000_000})),
        (crate::DELETE_TRACKS, json!({"board":board,"tracks":[track_id]})),
        (crate::MOVE_TRACKS, json!({"board":board,"vias":[via_id],"dx_nm":50_000_000,"dy_nm":50_000_000})),
        (crate::DELETE_TRACKS, json!({"board":board,"vias":[via_id]})),
    ] {
        let (err, ops) = trace(|| unchanged(&mut s, |s| run(s, cmd, params.clone())));
        assert_eq!(err.details()["reason"], "affected_short", "{cmd}: {err:?}");
        assert!(ops.iter().any(|op| matches!(op, Op::Marked { physical: true, .. })), "{cmd}: {ops:?}");
    }
    assert_eq!(shorts(&s, 0)[0].items, violations[0].items);
}

/// Polygon pad contour comparison must inspect full vertices rather than the inline anchor core:
/// - expanding a polygon pad while preserving `points[0]` and `stroke_nm` into another net via ECO
///   must refuse atomically with `affected_short` (while a clear expansion succeeds);
/// - replacing a circle with a polygon whose `points[0]` equals the circle center and `stroke_nm`
///   equals the circle diameter must refuse atomically with `affected_short`;
/// - shrinking a polygon pad to detach from a pre-existing shorted relation island via
///   `pcb.set_pad_properties` while preserving `points[0]` and `stroke_nm` must record vanished
///   copper and refuse atomically with `affected_short`.
#[test]
fn a_net_locality_polygon_pad_same_anchor_refuses_affected_short() {
    use crate::board::{definition::PadShape, geometry::Contour};

    let pt = |x_nm, y_nm| Point { x_nm, y_nm };
    // Direct contour-comparison invariants for polygons, circles, and symmetric rotations.
    let poly_a = Contour::polygon([pt(-200_000, -200_000), pt(200_000, -200_000), pt(0, 200_000)].into(), 200_000);
    let poly_a_shifted = Contour::polygon([pt(200_000, -200_000), pt(0, 200_000), pt(-200_000, -200_000)].into(), 200_000);
    let poly_a_reversed = Contour::polygon([pt(0, 200_000), pt(200_000, -200_000), pt(-200_000, -200_000)].into(), 200_000);
    let poly_b = Contour::polygon([pt(-200_000, -200_000), pt(1_200_000, -200_000), pt(0, 200_000)].into(), 200_000);
    let circle_at_p0 = Contour::capsule(pt(-200_000, -200_000), pt(-200_000, -200_000), 100_000.0);
    assert!(super::islands::same_land_contour(&poly_a, &poly_a));
    assert!(super::islands::same_land_contour(&poly_a, &poly_a_shifted));
    assert!(super::islands::same_land_contour(&poly_a, &poly_a_reversed));
    assert!(!super::islands::same_land_contour(&poly_a, &poly_b));
    assert!(!super::islands::same_land_contour(&circle_at_p0, &poly_a));
    assert!(!super::islands::same_land_contour(&poly_a, &circle_at_p0));

    // 1. ECO polygon-to-polygon expansion preserving `points[0]` and `stroke_nm`:
    //    shorting revision refuses atomically; clear revision commits cleanly.
    {
        let mut s = routed_fixture();
        let i = fp(&s, 1);
        let f = &s.project().unwrap().board.footprints()[i];
        let component = f.component;
        let (fp_id, _) = pad(&s, i, "1");
        let base_def = s.project().unwrap().board.definitions[&f.key().unwrap()].as_ref().clone();

        let install_rev = |s: &mut Session, rev_offset: u32, points: [Point; 3]| {
            let mut def = base_def.clone();
            def.format = crate::board::definition::POLYGON_PAD_FORMAT.into();
            def.revision += rev_offset;
            let p1 = def.pads.iter_mut().find(|p| p.number == "1").unwrap();
            p1.corner_radius_nm = 0;
            p1.shape = PadShape::Polygon { points: points.into(), stroke_nm: 0 };
            p1.update_polygon_envelope();
            assert!(p1.valid(), "polygon fixture must satisfy native pad validation");
            assert!(def.validate().is_ok(), "polygon definition must validate: {:?}", def.validate());
            let (library, name, revision) = def.key();
            let mut p = s.project().unwrap().clone();
            Arc::make_mut(&mut p.board).definitions.insert(def.key(), Arc::new(def));
            s.project = Some(Arc::new(p));
            run(
                s,
                crate::ASSIGN_FOOTPRINT,
                json!({"component":format!("component-{component}"),"library":library,"definition":name,"definition_revision":revision,"mapping":{"1":"2","2":"1"}}),
            )
            .unwrap();
        };

        // Install initial clear polygon pad on `fp(&s, 1)` pad "1" before adding the relation.
        install_rev(&mut s, 1, [pt(-200_000, -200_000), pt(200_000, -200_000), pt(0, 200_000)]);
        // Without relations the board update applies lazily, so no checked candidate is retained.
        let init_report = prepare(&mut s);
        run(&mut s, eco::APPLY_UPDATE, json!({"plan_token": init_report["plan_token"]})).unwrap();
        assert!(shorts(&s, 0).is_empty());

        let reference = pick(&mut s, i, "fp.origin", None);
        add(&mut s, "horizontal", origin(), reference);

        // Expand `points[1]` into pad "2" while keeping `points[0]` and `stroke_nm = 0` identical.
        install_rev(&mut s, 2, [pt(-200_000, -200_000), pt(1_200_000, -200_000), pt(0, 200_000)]);
        let saved = bytes(&s);
        let (err, ops) = trace(|| unchanged(&mut s, |s| run(s, eco::PREVIEW_UPDATE, json!({}))));
        assert_eq!(err.details()["reason"], "affected_short", "{err:?}");
        assert_eq!(bytes(&s), saved);
        assert!(shorts(&s, 0).is_empty());
        let marked = ops.iter().any(|op| {
            matches!(
                op,
                Op::Marked { nodes, physical: true, electrical: false }
                    if nodes.contains(&Key::Land(fp_id.clone(), "1".into())) && nodes.contains(&Key::Land(fp_id.clone(), "2".into()))
            )
        });
        assert!(marked, "{ops:?}");

        // Clean control: expanding `points[1]` slightly while remaining clear of pad "2" succeeds.
        install_rev(&mut s, 3, [pt(-200_000, -200_000), pt(300_000, -200_000), pt(0, 200_000)]);
        let (r, ops) = trace(|| run(&mut s, eco::PREVIEW_UPDATE, json!({})).unwrap());
        assert!(ops.iter().any(|op| matches!(op, Op::Marked { physical: true, .. })), "{ops:?}");
        let preview = &r["board_update_preview"];
        let remap = &preview["relation_detail"]["remaps"][0]["id"];
        run(&mut s, eco::APPLY_UPDATE, json!({"plan_token": preview["plan_token"], "accept_loss": [], "confirm_remaps": [remap]})).unwrap();
        assert!(shorts(&s, 0).is_empty());
    }

    // 2. ECO Circle-to-Polygon edit where `points[0]` equals the circle center and `stroke_nm`
    //    equals the circle diameter must refuse atomically with `affected_short`.
    {
        let mut s = routed_fixture();
        let i = fp(&s, 1);
        let f = &s.project().unwrap().board.footprints()[i];
        let component = f.component;
        let (fp_id, _) = pad(&s, i, "1");
        let base_def = s.project().unwrap().board.definitions[&f.key().unwrap()].as_ref().clone();

        let mut circle_def = base_def.clone();
        circle_def.revision += 1;
        let p1 = circle_def.pads.iter_mut().find(|p| p.number == "1").unwrap();
        p1.shape = PadShape::Circle;
        p1.width_nm = 200_000;
        p1.height_nm = 200_000;
        p1.corner_radius_nm = 0;
        assert!(p1.valid());
        assert!(circle_def.validate().is_ok(), "circle definition must validate: {:?}", circle_def.validate());
        let (library, name, circle_rev) = circle_def.key();
        let mut p = s.project().unwrap().clone();
        Arc::make_mut(&mut p.board).definitions.insert(circle_def.key(), Arc::new(circle_def));
        s.project = Some(Arc::new(p));
        run(
            &mut s,
            crate::ASSIGN_FOOTPRINT,
            json!({"component":format!("component-{component}"),"library":library,"definition":name,"definition_revision":circle_rev,"mapping":{"1":"2","2":"1"}}),
        )
        .unwrap();
        // Without relations the board update applies lazily, so no checked candidate is retained.
        let init_report = prepare(&mut s);
        run(&mut s, eco::APPLY_UPDATE, json!({"plan_token": init_report["plan_token"]})).unwrap();
        assert!(shorts(&s, 0).is_empty());

        let reference = pick(&mut s, i, "fp.origin", None);
        add(&mut s, "horizontal", origin(), reference);

        let mut poly_def = base_def;
        poly_def.format = crate::board::definition::POLYGON_PAD_FORMAT.into();
        poly_def.revision += 2;
        let p1 = poly_def.pads.iter_mut().find(|p| p.number == "1").unwrap();
        p1.corner_radius_nm = 0;
        p1.shape = PadShape::Polygon { points: [pt(0, 0), pt(1_000_000, -100_000), pt(1_000_000, 100_000)].into(), stroke_nm: 200_000 };
        p1.update_polygon_envelope();
        assert!(p1.valid());
        assert!(poly_def.validate().is_ok(), "polygon definition must validate: {:?}", poly_def.validate());
        let (library, name, poly_rev) = poly_def.key();
        let mut p = s.project().unwrap().clone();
        Arc::make_mut(&mut p.board).definitions.insert(poly_def.key(), Arc::new(poly_def));
        s.project = Some(Arc::new(p));
        run(
            &mut s,
            crate::ASSIGN_FOOTPRINT,
            json!({"component":format!("component-{component}"),"library":library,"definition":name,"definition_revision":poly_rev,"mapping":{"1":"2","2":"1"}}),
        )
        .unwrap();

        let saved = bytes(&s);
        let (err, ops) = trace(|| unchanged(&mut s, |s| run(s, eco::PREVIEW_UPDATE, json!({}))));
        assert_eq!(err.details()["reason"], "affected_short", "{err:?}");
        assert_eq!(bytes(&s), saved);
        assert!(shorts(&s, 0).is_empty());
        let marked = ops.iter().any(|op| {
            matches!(
                op,
                Op::Marked { nodes, physical: true, electrical: false }
                    if nodes.contains(&Key::Land(fp_id.clone(), "1".into())) && nodes.contains(&Key::Land(fp_id.clone(), "2".into()))
            )
        });
        assert!(marked, "{ops:?}");
    }

    // 3. Shrinking a polygon pad via `pcb.set_pad_properties` to detach from a pre-existing
    //    shorted relation island while keeping `points[0]` and `stroke_nm` identical must mark
    //    the old polygon vanished and refuse atomically with `affected_short`.
    {
        let mut s = bridged_split_with(Bridge::Track, |s, _at| {
            let f0_idx = fp(s, 0);
            let f1_idx = fp(s, 1);
            let f0_id = view(s).footprints().nth(f0_idx).unwrap().id;
            let f1_pos = view(s).footprints().nth(f1_idx).unwrap().position;
            // Place `fp(0)` 700_000 nm above `fp(1)` so `fp(0):2` sits above `fp(1):2` (both on ACCEPTED)
            // and clear of the bridge track at `y = f1_pos.y_nm`.
            run(s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":f0_id,"x_nm":f1_pos.x_nm,"y_nm":f1_pos.y_nm + 700_000,"rotation":0})).unwrap();
            let mut poly_pad = view(s).pad_properties(&f0_id, "2").unwrap().default.clone();
            poly_pad.corner_radius_nm = 0;
            poly_pad.shape = PadShape::Polygon { points: [pt(0, 200_000), pt(-200_000, -450_000), pt(200_000, -450_000)].into(), stroke_nm: 0 };
            poly_pad.update_polygon_envelope();
            assert!(poly_pad.valid());
            run(s, SET_PAD_PROPERTIES, json!({"footprint":f0_id,"pad":"2","properties":poly_pad})).unwrap();
        });
        let f0_idx = fp(&s, 0);
        let f1_idx = fp(&s, 1);
        let f0_id = view(&s).footprints().nth(f0_idx).unwrap().id;
        let f1_id = view(&s).footprints().nth(f1_idx).unwrap().id;
        let initial_shorts = shorts(&s, 0);
        assert_eq!(initial_shorts.len(), 1);
        assert!(initial_shorts[0].items.contains(&format!("{f0_id}:2")), "{initial_shorts:?}");
        assert!(initial_shorts[0].items.contains(&format!("{f1_id}:2")), "{initial_shorts:?}");
        assert!(initial_shorts[0].items.contains(&format!("{f1_id}:1")), "{initial_shorts:?}");

        let reference = pick(&mut s, f1_idx, "fp.origin", None);
        add(&mut s, "horizontal", origin(), reference);

        // Shrink `fp(0):2` clear of `fp(1):2` while preserving `points[0]` and `stroke_nm = 0`.
        let mut shrunk_pad = view(&s).pad_properties(&f0_id, "2").unwrap().default.clone();
        shrunk_pad.corner_radius_nm = 0;
        shrunk_pad.shape = PadShape::Polygon { points: [pt(0, 200_000), pt(-200_000, -200_000), pt(200_000, -200_000)].into(), stroke_nm: 0 };
        shrunk_pad.update_polygon_envelope();
        assert!(shrunk_pad.valid());

        let saved = bytes(&s);
        let (err, ops) = trace(|| unchanged(&mut s, |s| run(s, SET_PAD_PROPERTIES, json!({"footprint":f0_id,"pad":"2","properties":shrunk_pad}))));
        assert_eq!(err.details()["reason"], "affected_short", "{err:?}");
        assert_eq!(bytes(&s), saved);
        let marked = ops.iter().any(|op| {
            matches!(
                op,
                Op::Marked { nodes, physical: true, electrical: false }
                    if nodes.contains(&Key::Land(f1_id.clone(), "1".into())) && nodes.contains(&Key::Land(f1_id.clone(), "2".into()))
            )
        });
        assert!(marked, "{ops:?}");
    }
}

/// A verified net tie may join its two intended nets by direct pad contact. Relation island
/// checks on the budgeted copper job and on the synchronous command omit that tie edge, as the
/// copper short checks do, so routing onto a tie pad is not an affected short. Without the tie
/// declaration the same touching pads still refuse atomically on both paths.
#[test]
fn a_net_locality_direct_net_tie_contact_is_not_an_affected_short() {
    use crate::board::{
        definition::{PadShape, USER_ARTWORK_FORMAT},
        pad_groups::Group,
    };
    for (tied, prepared) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut s = routed_fixture();
        // The second resistor has both pads on distinct intended nets.
        let index = fp(&s, 1);
        let mut project = s.snapshot().unwrap();
        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        let key = board.footprints()[index].key().unwrap();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        // Both cases use the footprint format that can declare net ties.
        definition.format = USER_ARTWORK_FORMAT.to_owned();
        if tied {
            definition.net_ties = vec![Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
        }
        let first = definition.pads.iter().position(|pad| pad.number == "1").unwrap();
        let second = definition.pads.iter().position(|pad| pad.number == "2").unwrap();
        let lead = &mut definition.pads[first];
        (lead.rotation, lead.shape, lead.corner_radius_nm) = (0, PadShape::Rectangle, 0);
        assert!(lead.width_nm > 120_000, "the route must stay clear of the second pad");
        // Overlap the second pad by 10 um toward the footprint origin.
        let step = if lead.center.x_nm > 0 { 10_000 - lead.width_nm } else { lead.width_nm - 10_000 };
        let mut touching = lead.clone();
        touching.number = definition.pads[second].number.clone();
        touching.center.x_nm += step;
        definition.pads[second] = touching;
        s.open_snapshot(project);
        // Only contact matters here, so clearance between the touching pads is not checked.
        let mut rules = view(&s).effective_rules().values;
        rules.clearance_nm = 0;
        let board = view(&s).target.board;
        run(&mut s, crate::SET_RULES, json!({"board":board,"rules":rules})).unwrap();

        let reference = pick(&mut s, index, "pad.center", Some("1"));
        add(&mut s, "horizontal", origin(), reference);
        let ((_, p1), (_, p2)) = (pad(&s, index, "1"), pad(&s, index, "2"));
        let nets: Vec<_> = view(&s).footprints().nth(index).unwrap().pads.iter().map(|pad| pad.net_membership).collect();
        assert!(nets.iter().all(Option::is_some) && nets[0] != nets[1], "the tie joins two intended nets: {nets:?}");
        // Route away from the second pad, so the track touches the first pad only.
        let end = Point { x_nm: p1.x_nm + 2 * (p1.x_nm - p2.x_nm), y_nm: p1.y_nm + 2 * (p1.y_nm - p2.y_nm) };
        let params = json!({"layer":copper_layers(&s)[0],"width_nm":100_000,"points":[p1,end],"expected_revision":s.revision()});
        let (revision, tracks) = (s.revision(), view(&s).tracks().len());
        let attempt = |s: &mut Session| -> Result<Value, crate::CommandError> {
            if prepared {
                let mut job = s.prepare_copper_edit(crate::ADD_TRACKS, &params)?;
                while !job.step(64) {}
                let edit = job.take_result()?.expect("a finished job holds its result");
                s.commit_copper_edit(edit).map(Value::from)
            } else {
                s.execute(crate::ADD_TRACKS, &params)
            }
        };
        if tied {
            attempt(&mut s).unwrap();
            assert_eq!(s.revision(), revision + 1);
            assert_eq!(view(&s).tracks().len(), tracks + 1);
        } else {
            let error = unchanged(&mut s, attempt);
            assert_eq!(error.details()["reason"], "affected_short", "{error:?}");
        }
    }
}

/// On a standalone board a track can carry its own board-local net. A relation island whose
/// second net comes only from such a track is shorted for relation checks, as it is for the
/// copper short check. Deleting a branch of that island refuses atomically through the relation
/// preview, the command and the budgeted copper job; with the track clear of the pad the same
/// delete applies.
#[test]
fn a_net_locality_board_local_track_net_is_an_affected_short() {
    const SOURCE: &str = r#"(kicad_pcb (version 20260206)
        (footprint "Original:Test" (layer "F.Cu") (at 10 10) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 0.8 0.8) (layers "F.Cu") (net "alpha")))
        (segment (start 13 10) (end 16 10) (width 0.25) (layer "F.Cu") (net "beta"))
        (segment (start 16 10) (end 16 14) (width 0.25) (layer "F.Cu") (net "beta")))"#;
    for (touches, path) in [(true, 0), (true, 1), (true, 2), (false, 0), (false, 1), (false, 2)] {
        let mut project = crate::kicad_import::board::import_standalone("Standalone", SOURCE, &mut |_| None).unwrap().project;
        let target = project.board_target().unwrap();
        let center = project.board_view(target).unwrap().footprints().next().unwrap().pads[0].center;
        if touches {
            // Import refuses connected copper on two nets, so the stored track is joined to the pad afterwards.
            let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
            let track = board.tracks.iter_mut().find(|track| track.start.y_nm == track.end.y_nm).unwrap();
            let distance = |p: Point| (p.x_nm - center.x_nm).abs() + (p.y_nm - center.y_nm).abs();
            let end = if distance(track.start) < distance(track.end) { &mut track.start } else { &mut track.end };
            *end = center;
        }
        let mut s = Session::default();
        s.open_snapshot(project);
        assert_eq!(shorts(&s, 0).len(), usize::from(touches), "the copper short check reads the board-local track net");
        let reference = pick(&mut s, 0, "pad.center", Some("1"));
        add(&mut s, "horizontal", origin(), reference);
        let branch = view(&s).tracks().iter().find(|track| track.start.x_nm == track.end.x_nm).unwrap().id;
        let board = view(&s).target.board;
        let (saved, revision) = (bytes(&s), s.revision());
        let attempt = |s: &mut Session| -> Result<Value, crate::CommandError> {
            match path {
                0 => run(s, PREVIEW, json!({"intent":{"command":"pcb.delete_items","params":{"items":{"tracks":[branch]}}}})),
                1 => run(s, crate::DELETE_TRACKS, json!({"board":board,"tracks":[branch]})),
                _ => {
                    let mut job =
                        s.prepare_copper_edit(crate::DELETE_TRACKS, &json!({"board":board,"tracks":[branch],"expected_revision":s.revision()}))?;
                    while !job.step(16) {}
                    let edit = job.take_result()?.expect("a finished job holds its result");
                    s.commit_copper_edit(edit).map(Value::from)
                }
            }
        };
        if touches {
            let error = unchanged(&mut s, attempt);
            assert_eq!(error.details()["reason"], "affected_short", "path {path}: {error:?}");
            let details = error.details();
            let mut nets: Vec<_> = details["rows"]["nets"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
            nets.sort_unstable();
            assert_eq!(nets, ["alpha", "beta"], "path {path}");
            assert_eq!(bytes(&s), saved);
        } else {
            let result = attempt(&mut s).unwrap();
            if path == 0 {
                run(&mut s, super::commands::APPLY, super::tests::decision(&result["relation_preview"])).unwrap();
            }
            assert!(s.revision() > revision, "path {path}");
            assert_eq!(view(&s).tracks().len(), 1, "path {path}");
            assert!(shorts(&s, 0).is_empty());
        }
    }
}

/// The lands and logical groups an arc-board `pcb.add_tracks` job forwards to relation
/// finalization: the budgeted mixed walk in lands, tracks, vias, arcs order, joined by direct
/// pad contacts, exactly as `preparation::arc_contacts` builds them.
fn arc_job_contacts(project: &crate::Project) -> (Vec<crate::board::track::Land>, Vec<Vec<usize>>) {
    use crate::board::{arc::geometry::ArcGeometry, pad_groups::DirectPadTies, track};
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let lands = track::lands(view);
    let arcs: Vec<_> = view.arc_tracks().iter().map(ArcGeometry::from_track).collect::<Result<_, _>>().unwrap();
    let items = track::CopperItems { lands: &lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
    let mut builder = track::IslandBuilder::with_arc_geometries(items, &arcs);
    while !builder.step(usize::MAX) {}
    let (copper, members) = builder.finish_with_arcs(items);
    let groups = track::with_logical_pad_contacts(&lands, &copper, members, &DirectPadTies::capture(view));
    (lands, groups)
}

/// On an arc board with a placed-footprint relation, the budgeted `pcb.add_tracks` job forwards
/// its arc-aware lands and groups, so relation finalization runs no second, unbudgeted island
/// walk. The forwarded groups give the same relation result as the rebuild, accepted and
/// refused, and groups that omit the arc nodes are ignored in favour of the rebuild.
#[test]
fn an_arc_board_route_reuses_its_budgeted_contacts_for_relation_islands() {
    use super::islands::{Contacts, check_with};
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};
    use std::collections::BTreeSet;

    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let board = view(&s).target.board;
    let fp0 = pick(&mut s, 0, "fp.origin", None);
    add(&mut s, "horizontal", origin(), fp0);
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    let distant = ArcTrack {
        id: uuid::Uuid::from_u128(0xa400),
        layer,
        width_nm: 200_000,
        center: at(2_000_000, 45_000_000),
        start: at(2_000_000, 44_000_000),
        end: at(2_000_000, 46_000_000),
        direction: Direction::Clockwise,
    };
    run(&mut s, SET_ARCS, json!({"board":board,"arcs":[distant]})).unwrap();
    let before = s.snapshot().unwrap();
    let revision = s.revision();

    // The job's own budgeted walk is the only island build: finalization rebuilds nothing.
    let params = json!({"board":board,"layer":layer,"width_nm":200_000,
        "points":[at(20_000_000, 20_000_000), at(20_500_000, 20_000_000)],"expected_revision":revision});
    let preparation = s.copper_preparation(view(&s).target).unwrap();
    let mut job = s.prepare_interactive_route_with(&preparation, &params).unwrap();
    let (prepared, ops) = trace_final_pads(|| {
        while !job.step(64) {}
        job.take_result().unwrap().unwrap()
    });
    assert!(ops.contains(&Op::VerifyReferences), "relations are finalized in the job: {ops:?}");
    assert!(!ops.iter().any(|op| matches!(op, Op::FinalPadWork { .. })), "no second island walk: {ops:?}");
    s.commit_copper_edit(prepared).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(view(&s).arc_tracks(), [distant]);
    let after = s.snapshot().unwrap();

    let p = s.project().unwrap();
    let bodies = BTreeSet::from([format!("footprint-{}", p.board.footprints()[0].id)]);
    // A surviving arc bridging the relation footprint's pad to another net's pad shorts its island.
    let fps: Vec<_> = view(&s).footprints().collect();
    let pad_a = fps[0].pads.iter().find(|pad| pad.net_membership.is_some()).unwrap();
    let pad_b =
        fps.iter().flat_map(|f| f.pads.iter()).find(|pad| pad.net_membership.is_some() && pad.net_membership != pad_a.net_membership).unwrap();
    let (pa, pb) = (pad_a.center, pad_b.center);
    let bridge = ArcTrack {
        id: uuid::Uuid::from_u128(0xa401),
        layer,
        width_nm: 250_000,
        center: at((pa.x_nm + pb.x_nm) / 2, (pa.y_nm + pb.y_nm) / 2),
        start: pa,
        end: pb,
        direction: Direction::Clockwise,
    };
    let mut bridged = (*after).clone();
    Arc::make_mut(&mut bridged.board).arcs.push(bridge);

    for (previous, candidate, refused) in [(&*before, &*after, false), (&*after, &bridged, true)] {
        let (rebuilt, ops) = trace_final_pads(|| check_with(previous, candidate, &bodies, None));
        assert!(ops.iter().any(|op| matches!(op, Op::FinalPadWork { .. })), "{ops:?}");
        assert_eq!(rebuilt.is_err(), refused, "{rebuilt:?}");
        if let Err(error) = &rebuilt {
            assert_eq!(error.details()["reason"], "affected_short", "{error:?}");
        }

        let (lands, groups) = arc_job_contacts(candidate);
        let (reused, ops) = trace_final_pads(|| check_with(previous, candidate, &bodies, Some(Contacts { lands: &lands, groups: &groups })));
        assert!(!ops.iter().any(|op| matches!(op, Op::FinalPadWork { .. })), "{ops:?}");
        assert_eq!(reused, rebuilt);

        // Straight-only groups leave out the arc nodes, so they are not reused.
        let view = candidate.board_view(candidate.board_target().unwrap()).unwrap();
        let ties = crate::board::pad_groups::DirectPadTies::capture(view);
        let straight = crate::board::track::IslandBuilder::complete(&lands, view.tracks(), view.vias(), Some(&ties)).finish_members();
        let (ignored, ops) = trace_final_pads(|| check_with(previous, candidate, &bodies, Some(Contacts { lands: &lands, groups: &straight })));
        assert!(ops.iter().any(|op| matches!(op, Op::FinalPadWork { .. })), "{ops:?}");
        assert_eq!(ignored, rebuilt);
    }
}

/// A rename that would separate touching live pads must fail in both edit and Save As paths.
#[test]
fn project_rename_refuses_a_new_short_in_a_relation_island() {
    let mut s = bridged_split(Bridge::Pads);
    s.apply("project.rename", &json!({"name":"Before"})).unwrap();
    let reported = shorts(&s, 0);
    let pads: Vec<_> = reported[0].items.iter().filter_map(|item| item.split_once(':')).collect();
    assert_eq!(pads.len(), 2);
    for ((id, pad_number), name) in pads.iter().zip(["${PROJECTNAME}", "Before"]) {
        let p = s.project().unwrap();
        let (component, terminal) = p.board.component_pin_for(crate::board::Pad::parse(id, pad_number).unwrap()).unwrap();
        let pin = p
            .all_symbols()
            .find(|symbol| symbol.component == component)
            .unwrap()
            .terminals()
            .into_iter()
            .find(|pin| pin.number() == terminal)
            .unwrap();
        let at = p.terminal_position(pin).unwrap();
        run(&mut s, crate::net_labels::ADD, json!({"name":name,"style":"global","x_nm":at.x_nm,"y_nm":at.y_nm})).unwrap();
    }
    // Remove the accepted snapshot in the test fixture to exercise the live-pad fallback.
    let mut live = (*s.snapshot().unwrap()).clone();
    Arc::make_mut(&mut live.board).baseline = None;
    s.open_snapshot(Arc::new(live));
    let index = view(&s).footprints().position(|footprint| footprint.id == pads[0].0).unwrap();
    let reference = pick(&mut s, index, "fp.origin", None);
    add(&mut s, "aligned", origin(), reference);
    let before = s.snapshot().unwrap();
    let error = s.apply("project.rename", &json!({"name":"After"})).unwrap_err();
    assert_eq!(error.details()["reason"], "affected_short", "{error:?}");
    let error = before.renamed("After").unwrap_err();
    assert_eq!(error.details()["reason"], "affected_short", "{error:?}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}
