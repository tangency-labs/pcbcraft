use super::*;
use crate::board::track::tests::{copper_layers, route, routed_fixture, view};
use crate::persistence::encode_documents;

/// A routed detour between the first airwire's pads, and the horizontal middle segment's ID
/// with its two ends.
fn detoured() -> (Session, Uuid, Point, Point) {
    let mut s = routed_fixture();
    let line = view(&s).ratsnest().unwrap().lines[0].clone();
    let (from, to) = (line.from.position, line.to.position);
    let y_nm = from.y_nm.max(to.y_nm) + 2_000_000;
    let (a, b) = (Point { x_nm: from.x_nm, y_nm }, Point { x_nm: to.x_nm, y_nm });
    let front = copper_layers(&s)[0];
    route(&mut s, front, &[from, a, b, to]).unwrap();
    let middle = view(&s).tracks().iter().find(|t| (t.start, t.end) == (a, b)).unwrap().id;
    (s, middle, a, b)
}

/// A five-segment detour bulging away from the pads between `a` and `b` on one horizontal line.
fn meander(a: Point, b: Point) -> Vec<Point> {
    let step = (b.x_nm - a.x_nm) / 3;
    let up = |x_nm, y_nm| Point { x_nm, y_nm };
    vec![
        a,
        up(a.x_nm + step, a.y_nm),
        up(a.x_nm + step, a.y_nm + 1_000_000),
        up(a.x_nm + 2 * step, a.y_nm + 1_000_000),
        up(a.x_nm + 2 * step, a.y_nm),
        b,
    ]
}

/// Run the command and return its report, or the refusal text.
fn replace(s: &mut Session, params: Value) -> Result<Value, String> {
    let mut params = params;
    params["expected_revision"] = json!(s.revision());
    s.execute(REPLACE_TRACK_PATH, &params).map_err(|error| error.to_string())
}

/// A one-segment run becomes a five-segment meander between the same ends in one undo step:
/// the airwire stays cleared, one Undo restores the original bytes and one Redo reapplies it.
#[test]
fn a_meander_replaces_a_one_segment_run_in_one_undo_step() {
    let (mut s, middle, a, b) = detoured();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let airwires = view(&s).ratsnest().unwrap().lines.len();
    let revision = s.revision();
    let reply = replace(&mut s, json!({"tracks":[middle],"points":meander(a, b)})).unwrap();
    assert_eq!(s.revision(), revision + 1, "one replacement is one edit");
    let report = &reply["replace_track_path"];
    assert_eq!(reply["revision"], json!(s.revision()));
    assert_eq!(report["removed"], json!([middle]));
    assert_eq!(report["dry_run"], json!(false));
    assert_eq!(report["width_nm"], json!(DEFAULT_WIDTH_NM));
    let added: Vec<Uuid> = serde_json::from_value(report["added"].clone()).unwrap();
    assert_eq!(added.len(), 5);
    let points = meander(a, b);
    for (id, pair) in added.iter().zip(points.windows(2)) {
        let track = view(&s).tracks().iter().find(|t| t.id == *id).cloned().unwrap();
        assert_eq!((track.start, track.end, track.width_nm), (pair[0], pair[1], DEFAULT_WIDTH_NM), "added IDs follow the path");
    }
    assert_eq!(view(&s).tracks().len(), 7);
    assert_eq!(view(&s).ratsnest().unwrap().lines.len(), airwires, "the pads stay joined");
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before, "one Undo restores the original run");
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// A dry run reports the replacement without changing the board, and a whole run named in any
/// order can be replaced by a path drawn from its other end.
#[test]
fn a_dry_run_changes_nothing_and_a_whole_run_reverses() {
    let (mut s, middle, a, b) = detoured();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let reply = replace(&mut s, json!({"tracks":[middle],"points":meander(a, b),"dry_run":true})).unwrap();
    assert_eq!((reply["replace_track_path"]["dry_run"].clone(), reply["replace_track_path"]["segments"].clone()), (json!(true), json!(5)));
    assert_eq!(reply["replace_track_path"]["added"], json!([]));
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    let run: Vec<Uuid> = view(&s).tracks().iter().map(|t| t.id).collect();
    let ends: Vec<Point> = view(&s).tracks().iter().flat_map(|t| [t.start, t.end]).filter(|p| *p != a && *p != b).collect();
    let (from, to) = (ends[0], ends[1]);
    let y_nm = a.y_nm + 3_000_000;
    let path = [to, Point { x_nm: to.x_nm, y_nm }, Point { x_nm: from.x_nm, y_nm }, from];
    let reply = replace(&mut s, json!({"tracks":run,"points":path})).unwrap();
    assert_eq!(reply["replace_track_path"]["removed"].as_array().unwrap().len(), 3);
    assert_eq!(view(&s).tracks().len(), 3);
    assert!(view(&s).tracks().iter().all(|t| !run.contains(&t.id)));
}

/// Tracks that share no end, a path that misses a free end, a locked segment and a run of mixed
/// widths without `width_nm` are each refused with the board unchanged and a reason.
#[test]
fn invalid_runs_and_paths_are_refused_whole() {
    let (mut s, middle, a, b) = detoured();
    let outer: Vec<Uuid> = view(&s).tracks().iter().map(|t| t.id).filter(|id| *id != middle).collect();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let error = replace(&mut s, json!({"tracks":outer,"points":[a, b]})).unwrap_err();
    assert!(error.contains("one connected run"), "{error}");
    let mut off = meander(a, b);
    off.last_mut().unwrap().x_nm += 1;
    let error = replace(&mut s, json!({"tracks":[middle],"points":off})).unwrap_err();
    assert!(error.contains("free ends"), "{error}");
    assert_eq!((s.revision(), encode_documents(s.snapshot().unwrap()).unwrap()), (revision, before));

    let board = view(&s).target.board;
    let all: Vec<Uuid> = view(&s).tracks().iter().map(|t| t.id).collect();
    s.apply(SET_TRACK_WIDTH, &json!({"tracks":[middle],"width_nm":300_000,"expected_revision":s.revision()})).unwrap();
    let ends: Vec<Point> = view(&s).tracks().iter().flat_map(|t| [t.start, t.end]).filter(|p| *p != a && *p != b).collect();
    let error = replace(&mut s, json!({"tracks":all,"points":[ends[0], a, b, ends[1]]})).unwrap_err();
    assert!(error.contains("width_nm"), "{error}");
    s.apply(SET_COPPER_LOCKED, &json!({"board":board,"tracks":[middle],"locked":true,"expected_revision":s.revision()})).unwrap();
    let locked = encode_documents(s.snapshot().unwrap()).unwrap();
    let error = replace(&mut s, json!({"tracks":[middle],"points":meander(a, b)})).unwrap_err();
    assert!(error.contains("locked"), "{error}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), locked);
}

/// A new path that reaches a pad on another net is refused as a short, with the old run kept.
#[test]
fn a_path_into_another_net_is_refused_and_keeps_the_run() {
    let (mut s, middle, a, b) = detoured();
    let line = view(&s).ratsnest().unwrap().lines[0].clone();
    let pads = || view(&s).footprints().flat_map(|f| f.pads.into_iter());
    let net = pads().find(|p| p.center == line.from.position).and_then(|p| p.net).expect("the routed pad's net");
    let other = pads().find(|p| p.net.is_some() && p.net != Some(net.clone())).expect("a pad on another net").center;
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let error = replace(&mut s, json!({"tracks":[middle],"points":[a, Point { x_nm: other.x_nm, y_nm: a.y_nm }, other, b]})).unwrap_err();
    assert!(error.contains("connect nets"), "{error}");
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// A spur whose end only reaches the run's copper off its centre line stays connected at the
/// run's own width; a narrower replacement along the same line would drop it and is refused,
/// naming the spur, with the board unchanged.
#[test]
fn a_narrower_path_that_drops_a_contact_is_refused() {
    let (mut s, middle, a, b) = detoured();
    let front = copper_layers(&s)[0];
    let x_nm = (a.x_nm + b.x_nm) / 2;
    // 150 µm from the run's centre line: inside 125 µm + 50 µm, outside 50 µm + 50 µm.
    let spur = [Point { x_nm, y_nm: a.y_nm + 150_000 }, Point { x_nm, y_nm: a.y_nm + 1_000_000 }];
    s.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":spur,"expected_revision":s.revision()})).unwrap();
    let spur = view(&s).tracks().iter().find(|t| t.start == spur[0]).unwrap().id;
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let error = replace(&mut s, json!({"tracks":[middle],"points":[a, b],"width_nm":100_000})).unwrap_err();
    assert!(error.contains(&format!("track {spur}")), "{error}");
    assert_eq!((s.revision(), encode_documents(s.snapshot().unwrap()).unwrap()), (revision, before));
    let reply = replace(&mut s, json!({"tracks":[middle],"points":[a, b]})).unwrap();
    assert_eq!(reply["replace_track_path"]["removed"], json!([middle]));
    assert_eq!(s.revision(), revision + 1);
}

/// A dry run passes the same shared transaction preparation as an applied replacement before
/// it discards the candidate, and still changes nothing.
#[test]
fn a_dry_run_runs_the_transaction_checks() {
    let (mut s, middle, a, b) = detoured();
    let revision = s.revision();
    let before = crate::pin_functions::FULL_PREPARATIONS.get();
    replace(&mut s, json!({"tracks":[middle],"points":meander(a, b),"dry_run":true})).unwrap();
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), before + 1, "the dry run prepared the transaction");
    assert_eq!(s.revision(), revision);
}

/// A dry run prepared with via inspection publishes nothing, so committing it with inspection is
/// refused rather than returning the provisional replacement tracks as board contents, while the
/// same replacement applied for real returns its inspection.
#[test]
fn a_dry_run_refuses_prepared_via_inspection() {
    let (mut s, middle, a, b) = detoured();
    let prepare = |s: &Session, dry_run: bool| {
        let params = json!({"tracks":[middle],"points":meander(a, b),"dry_run":dry_run,"expected_revision":s.revision()});
        let mut job = s.prepare_copper_edit(REPLACE_TRACK_PATH, &params).unwrap().with_via_inspection();
        while !job.step(32) {}
        job.take_result().unwrap().unwrap()
    };
    let state = |s: &Session| (s.revision(), s.undo.len(), s.redo.len(), encode_documents(s.snapshot().unwrap()).unwrap());
    let before = state(&s);
    let preview = prepare(&s, true);
    assert!(!preview.is_effectful());
    let error = s.commit_copper_edit_with_via_inspection(preview).unwrap_err();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::Unavailable);
    assert!(error.to_string().contains("via inspection was not prepared"), "{error}");
    assert_eq!(state(&s), before, "the refused preview changed nothing");

    let applied = prepare(&s, false);
    assert!(applied.is_effectful());
    let result = s.commit_copper_edit_with_via_inspection(applied).unwrap();
    assert_eq!(s.revision(), before.0 + 1);
    assert_eq!(result, s.inspect());
}

/// Dry runs and refusals leave the revision, board and Undo/Redo history unchanged; a
/// successful replacement adds exactly one Undo step and clears Redo.
#[test]
fn dry_runs_and_refusals_keep_revision_and_history() {
    let (mut s, middle, a, b) = detoured();
    s.apply("edit.undo", &json!({})).unwrap();
    s.apply("edit.redo", &json!({})).unwrap();
    let state = |s: &Session| (s.revision(), s.undo.len(), s.redo.len(), encode_documents(s.snapshot().unwrap()).unwrap());
    let before = state(&s);
    replace(&mut s, json!({"tracks":[middle],"points":meander(a, b),"dry_run":true})).unwrap();
    assert_eq!(state(&s), before, "a dry run");
    let mut off = meander(a, b);
    off.last_mut().unwrap().x_nm += 1;
    for dry_run in [false, true] {
        replace(&mut s, json!({"tracks":[middle],"points":off,"dry_run":dry_run})).unwrap_err();
        assert_eq!(state(&s), before, "a refused path, dry run {dry_run}");
    }
    s.apply("edit.undo", &json!({})).unwrap();
    let undone = state(&s);
    assert_eq!(undone.2, 1, "one redo step to discard");
    replace(&mut s, json!({"tracks":[middle],"points":meander(a, b),"dry_run":true})).unwrap_err();
    assert_eq!(state(&s), undone, "a dry run refused on the undone board");
    s.apply("edit.redo", &json!({})).unwrap();
    let redone = state(&s);
    assert_eq!((redone.1, redone.2, &redone.3), (before.1, 0, &before.3), "the refusal kept the Redo step");
    // An unrelated edit, undone, leaves the run in place with one Redo step to keep or clear.
    let x_nm = (a.x_nm + b.x_nm) / 2;
    let spur = [Point { x_nm, y_nm: a.y_nm + 150_000 }, Point { x_nm, y_nm: a.y_nm + 1_000_000 }];
    s.apply(ADD_TRACKS, &json!({"layer":copper_layers(&s)[0],"width_nm":100_000,"points":spur,"expected_revision":s.revision()})).unwrap();
    s.apply("edit.undo", &json!({})).unwrap();
    let pending = state(&s);
    assert_eq!((pending.1, pending.2, &pending.3), (before.1, 1, &before.3), "the run is back with one Redo step");
    replace(&mut s, json!({"tracks":[middle],"points":meander(a, b),"dry_run":true})).unwrap();
    assert_eq!(state(&s), pending, "a successful dry run keeps the Redo step");
    replace(&mut s, json!({"tracks":[middle],"points":meander(a, b)})).unwrap();
    let after = state(&s);
    assert_eq!((after.0, after.1, after.2), (pending.0 + 1, pending.1 + 1, 0), "one Undo step, and Redo is cleared");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(state(&s).3, before.3, "one Undo restores the run");
}

/// The contact check runs in units of the copper job's budget: one unit per board item at
/// least, so a budget of one yields many times, and it reaches the same answer as one step.
#[test]
fn the_contact_check_yields_within_the_budget() {
    let (mut s, middle, a, b) = detoured();
    let front = copper_layers(&s)[0];
    let x_nm = (a.x_nm + b.x_nm) / 2;
    let spur = [Point { x_nm, y_nm: a.y_nm + 150_000 }, Point { x_nm, y_nm: a.y_nm + 1_000_000 }];
    s.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":spur,"expected_revision":s.revision()})).unwrap();
    let project = s.snapshot().unwrap();
    let board = view(&s);
    let lands = lands_from_footprints(board.footprints());
    let check = |width_nm: i64, budget: usize| -> (Result<(), String>, usize) {
        let mut tracks = project.board.tracks.clone();
        let params = json!({"tracks":[middle],"points":[a, b],"width_nm":width_nm});
        let mut check = super::replace(&project, &mut tracks, &params, &mut BTreeSet::new()).unwrap().contacts;
        let mut steps = 1;
        loop {
            match check.step(board, &lands, budget) {
                Ok(true) => return (Ok(()), steps),
                Ok(false) => steps += 1,
                Err(error) => return (Err(error.to_string()), steps),
            }
        }
    };
    let items = board.tracks().len() + board.vias().len() + lands.len();
    let (kept, steps) = check(DEFAULT_WIDTH_NM, 1);
    assert_eq!(kept, Ok(()));
    assert!(steps > items, "{steps} steps for {items} items");
    assert_eq!(check(DEFAULT_WIDTH_NM, usize::MAX), (Ok(()), 1));
    let (lost, steps) = check(100_000, 1);
    assert!(lost.as_ref().is_err_and(|error| error.contains("track ")), "{lost:?}");
    assert!(steps > items, "{steps} steps for {items} items");
    assert_eq!(check(100_000, usize::MAX).0, lost);
}

/// An item whose box meets many run segments but whose copper touches none is tested one
/// segment per budget unit: with a budget of one, each step runs at most one exact shape test,
/// and the probe resumes until every candidate has missed.
#[test]
fn a_probe_over_many_segments_resumes_across_steps() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let front = copper_layers(&s)[0];
    let points: Vec<Point> = (0..=10).map(|i| Point { x_nm: 2_000_000 + i * 1_000_000, y_nm: (i % 2) * 200_000 }).collect();
    route(&mut s, front, &points).unwrap();
    let run: Vec<Uuid> = view(&s).tracks().iter().map(|t| t.id).collect();
    // A shallow diagonal whose box covers the whole zigzag while its copper stays above it.
    let diagonal = [Point { x_nm: 0, y_nm: 100_000 }, Point { x_nm: 12_000_000, y_nm: 3_000_000 }];
    s.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":diagonal,"expected_revision":s.revision()})).unwrap();
    let project = s.snapshot().unwrap();
    let board = view(&s);
    let lands = lands_from_footprints(board.footprints());
    let mut tracks = project.board.tracks.clone();
    let params = json!({"tracks":run,"points":points});
    let mut check = super::replace(&project, &mut tracks, &params, &mut BTreeSet::new()).unwrap().contacts;
    let mut widest = 0;
    loop {
        let before = check.probe.as_ref().map(|probe| probe.next);
        let done = check.step(board, &lands, 1).unwrap();
        if let (Some(before), Some(probe)) = (before, check.probe.as_ref()) {
            assert!(probe.next <= before + 1, "one exact test per unit of budget");
        }
        widest = widest.max(check.probe.as_ref().map_or(0, |probe| probe.candidates.len()));
        if done {
            break;
        }
    }
    assert_eq!(widest, 10, "the diagonal's box meets every run segment");
    assert!(check.contacts.is_empty(), "the diagonal never touches the run");
}

/// In a pair replacement each run keeps only the contacts its own old tracks touched: a spur on
/// the first track is lost when only the second track's new path reaches it, naming the spur,
/// and kept when the first track's own new path still touches it.
#[test]
fn each_run_of_a_pair_replacement_keeps_only_its_own_contacts() {
    const MM: i64 = 1_000_000;
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let front = copper_layers(&s)[0];
    let at = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    route(&mut s, front, &[at(0, 0), at(6 * MM, 0)]).unwrap();
    route(&mut s, front, &[at(0, 2 * MM), at(6 * MM, 2 * MM)]).unwrap();
    // A spur whose end lies within the first track's copper, just off its centre line.
    route(&mut s, front, &[at(3 * MM, -100_000), at(3 * MM, -MM)]).unwrap();
    let id = |s: &Session, start: Point| view(s).tracks().iter().find(|t| t.start == start).unwrap().id;
    let (first, second, spur) = (id(&s, at(0, 0)), id(&s, at(0, 2 * MM)), id(&s, at(3 * MM, -100_000)));
    let project = s.snapshot().unwrap();
    let board = view(&s);
    let lands = lands_from_footprints(board.footprints());
    // The second track's new path dips down onto the spur's end in both cases.
    let dip = [at(0, 2 * MM), at(3 * MM, 2 * MM), at(3 * MM, 0), at(6 * MM, 2 * MM)];
    let check = |first_path: &[Point]| -> Result<(), String> {
        let mut tracks = project.board.tracks.clone();
        let params = json!({"runs":[{"tracks":[first],"points":first_path},{"tracks":[second],"points":dip}]});
        let mut check = super::replace(&project, &mut tracks, &params, &mut BTreeSet::new()).map_err(|error| error.to_string())?.contacts;
        while !check.step(board, &lands, usize::MAX).map_err(|error| error.to_string())? {}
        Ok(())
    };
    let around = [at(0, 0), at(MM, 0), at(MM, MM), at(5 * MM, MM), at(5 * MM, 0), at(6 * MM, 0)];
    let error = check(&around).unwrap_err();
    assert!(error.contains(&format!("track {spur}")), "{error}");
    assert_eq!(check(&[at(0, 0), at(6 * MM, 0)]), Ok(()));
}

/// A bare two-layer board with one two-segment run on front copper, returning the run's IDs
/// in path order and the front layer.
fn bare_run() -> (Session, Vec<Uuid>, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let front = copper_layers(&s)[0];
    let points = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 3_000_000, y_nm: 0 }, Point { x_nm: 6_000_000, y_nm: 0 }];
    route(&mut s, front, &points).unwrap();
    let ids = points.windows(2).map(|pair| view(&s).tracks().iter().find(|t| t.start == pair[0]).unwrap().id).collect();
    (s, ids, front)
}

/// Give `assigned` tracks one board-authored net, as a KiCad import does.
fn assign_local_net(s: &mut Session, assigned: &[Uuid]) {
    use crate::board::local_nets::{LocalNets, Row};
    let mut project = (*s.snapshot().unwrap()).clone();
    let mut rows = vec![Row::Net { id: 1, name: "SIG".into() }];
    rows.extend(assigned.iter().map(|&object| Row::Copper { object, net: 1 }));
    let nets = LocalNets::from_rows(rows, &project.board).unwrap();
    std::sync::Arc::make_mut(&mut project.board).local_nets = std::sync::Arc::new(nets);
    s.open_snapshot(std::sync::Arc::new(project));
}

/// A run whose segments all carry one board-authored net passes it to every new segment and
/// drops the old rows; Undo restores the original assignment.
#[test]
fn a_shared_authored_net_follows_the_new_path() {
    let (mut s, run, _) = bare_run();
    assign_local_net(&mut s, &run);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let a = Point { x_nm: 0, y_nm: 0 };
    let b = Point { x_nm: 6_000_000, y_nm: 0 };
    let reply = replace(&mut s, json!({"tracks":run,"points":meander(a, b)})).unwrap();
    let added: Vec<Uuid> = serde_json::from_value(reply["replace_track_path"]["added"].clone()).unwrap();
    let nets = &s.project().unwrap().board.local_nets;
    let net = nets.copper(added[0]).expect("the new path keeps the authored net");
    assert!(added.iter().all(|id| nets.copper(*id) == Some(net)));
    assert!(run.iter().all(|id| nets.copper(*id).is_none()), "the removed run's rows are dropped");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// A run with an assigned and an unassigned segment is refused, also on a dry run.
#[test]
fn a_run_of_mixed_authored_nets_is_refused() {
    let (mut s, run, _) = bare_run();
    assign_local_net(&mut s, &run[..1]);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 3_000_000, y_nm: 1_000_000 }, Point { x_nm: 6_000_000, y_nm: 0 }];
    for dry_run in [true, false] {
        let error = replace(&mut s, json!({"tracks":run,"points":path,"dry_run":dry_run})).unwrap_err();
        assert!(error.contains("mixes board net assignments"), "{error}");
    }
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// A plated pad whose back land is larger than its front land: a run touching the front land
/// can move to the back, where the back land still touches it, and a run reaching only the
/// back land cannot move to the front.
#[test]
fn a_touched_pad_is_checked_on_the_destination_layer() {
    use crate::board::{padstack::tests::route_edit_fixture, view::CopperLayers};
    let mut s = route_edit_fixture();
    let footprint = view(&s).footprints().next().unwrap();
    let (footprint_id, pad, other) = (footprint.id.clone(), footprint.pads[0].clone(), footprint.pads[1].center);
    let Some(CopperLayers::Resolved { layers, .. }) = &pad.copper_layers else { panic!("expected physical layers") };
    let (front, back) = (layers[0], *layers.last().unwrap());
    let (center, number) = (pad.center, pad.number.clone());
    let step =
        |n: i64| Point { x_nm: center.x_nm + n * (center.x_nm - other.x_nm).signum(), y_nm: center.y_nm + n * (center.y_nm - other.y_nm).signum() };
    let width = 100_000;
    let points = [step(700_000), step(3_000_000)];
    s.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":width,"points":points,"expected_revision":s.revision()})).unwrap();
    let run = view(&s).tracks()[0].id;
    let reply = replace(&mut s, json!({"tracks":[run],"points":points,"layer":back})).unwrap();
    let moved: Vec<Uuid> = serde_json::from_value(reply["replace_track_path"]["added"].clone()).unwrap();

    let far = [step(1_100_000), step(3_000_000)];
    s.apply(DELETE_TRACKS, &json!({"tracks":moved,"expected_revision":s.revision()})).unwrap();
    s.apply(ADD_TRACKS, &json!({"layer":back,"width_nm":width,"points":far,"expected_revision":s.revision()})).unwrap();
    let run = view(&s).tracks()[0].id;
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let error = replace(&mut s, json!({"tracks":[run],"points":far,"layer":front})).unwrap_err();
    assert!(error.contains(&format!("pad {number} of {footprint_id}")), "{error}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Both straight-only and arc-bearing boards preserve midpoint via contacts. Circular
/// contacts use their analytic sweep; a detour that keeps every contact remains undoable.
#[test]
fn circular_path_replacement_preserves_vias_and_arc_contacts() {
    for variant in 0..3 {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        let target = view(&s).target;
        let layer = copper_layers(&s)[0];
        let a = Point { x_nm: -2_000_000, y_nm: 0 };
        let b = Point { x_nm: 2_000_000, y_nm: 0 };
        s.apply(ADD_TRACKS, &json!({"layer":layer,"points":[a,b],"width_nm":250_000,"expected_revision":s.revision()})).unwrap();
        if variant != 2 {
            s.apply(ADD_VIA, &json!({"at":Point{x_nm:0,y_nm:0},"expected_revision":s.revision()})).unwrap();
        }
        let track = view(&s).tracks()[0].id;
        if variant > 0 {
            let x = if variant == 1 { 10_000_000 } else { 0 };
            s.apply(crate::board::arc::SET_ARCS,&json!({"board":target.board,"arcs":[{"id":Uuid::from_u128(77),"layer":layer,"width_nm":250_000,"center":Point{x_nm:x,y_nm:1_000_000},"start":Point{x_nm:x,y_nm:0},"end":Point{x_nm:x+1_000_000,y_nm:1_000_000},"direction":"clockwise"}],"expected_revision":s.revision()})).unwrap();
        }
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let bad = json!({"board":target.board,"tracks":[track],"points":[a,Point{x_nm:-2_000_000,y_nm:-2_000_000},Point{x_nm:2_000_000,y_nm:-2_000_000},b]});
        let error = replace(&mut s, bad).unwrap_err();
        assert!(error.contains("no longer touch"), "{error}");
        assert!(error.contains(if variant == 2 { "track" } else { "via" }), "{error}");
        assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
        let good = json!({"board":target.board,"tracks":[track],"points":[a,Point{x_nm:-1_000_000,y_nm:-1_000_000},Point{x_nm:0,y_nm:0},Point{x_nm:1_000_000,y_nm:-1_000_000},b]});
        replace(&mut s, good).unwrap();
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    }
}

/// Curved pieces become circular tracks, which do not count against the limit of straight ones: on
/// a board with every straight track it can hold, one is replaced by a straight and two arcs, and
/// not by two straights and an arc.
#[test]
fn curved_pieces_do_not_count_as_straight_tracks() {
    let (s, middle, a, b) = detoured();
    let project = s.project().unwrap();
    let mut full = view(&s).tracks().to_vec();
    let spare = full[0].clone();
    full.extend((full.len()..MAX_TRACKS).map(|id| Track { id: Uuid::from_u128(id as u128 + 1), ..spare.clone() }));
    full.sort_by_key(|track| track.id);
    let along = |x_nm| Point { x_nm: a.x_nm + (b.x_nm - a.x_nm).signum() * x_nm, y_nm: a.y_nm };
    let points = [a, along(1_000_000), along(2_000_000), b];
    let arc = |segment: usize| json!({"segment":segment,"center":along(segment as i64 * 1_000_000 + 500_000),"direction":"clockwise"});
    for (arcs, fits) in [(json!([arc(0), arc(1)]), true), (json!([arc(0)]), false)] {
        let mut tracks = full.clone();
        let params = json!({"tracks":[middle],"points":points,"arcs":arcs});
        let replaced = replace_run(project, &mut tracks, &params, true, &mut BTreeSet::new());
        if fits {
            assert_eq!(replaced.unwrap().arcs.len(), 2);
            assert_eq!(tracks.len(), MAX_TRACKS);
        } else {
            assert!(replaced.err().unwrap().to_string().contains("tracks"), "one straight too many");
            assert_eq!(tracks.len(), MAX_TRACKS, "a refusal changes nothing");
        }
    }
}
