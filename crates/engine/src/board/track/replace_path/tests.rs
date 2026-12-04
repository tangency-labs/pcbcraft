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
