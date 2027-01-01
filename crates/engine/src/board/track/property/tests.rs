//! `pcb.set_property` over command-built copper: one undo step, whole refusals, matching previews.
use super::super::tests::{copper_layers, route, routed_fixture, view};
use super::*;
use crate::persistence::encode_documents;
use std::sync::Arc;

/// Three tracks and two vias far from every pad.
fn fixture() -> (Session, Vec<Uuid>, Vec<Uuid>) {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let p = |x_nm| Point { x_nm, y_nm: 30_000_000 };
    route(&mut s, front, &[p(0), p(2_000_000), p(4_000_000), p(6_000_000)]).unwrap();
    for x_nm in [0, 10_000_000] {
        let at = Point { x_nm, y_nm: 40_000_000 };
        s.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    }
    let tracks = view(&s).tracks().iter().map(|track| track.id).collect();
    let vias = view(&s).vias().iter().map(|via| via.id).collect();
    (s, tracks, vias)
}

/// The arguments of one edit at the current revision.
fn args(s: &Session, ids: &[Uuid], property: &str, value: impl Into<Value>) -> Value {
    let value: Value = value.into();
    json!({"ids":ids,"property":property,"value":value,"expected_revision":s.revision()})
}

/// Preview an edit, apply it, and check that both report the same changes and counts and that only the
/// applied edit publishes, as one revision. Returns the changes.
fn set(s: &mut Session, ids: &[Uuid], property: &str, value: impl Into<Value>) -> Value {
    let mut params = args(s, ids, property, value);
    let (before, revision) = (s.snapshot().unwrap(), s.revision());
    params["dry_run"] = json!(true);
    let preview = s.execute(SET_PROPERTY, &params).unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!((s.revision(), &preview["revision"]), (revision, &json!(revision)));
    params["dry_run"] = json!(false);
    let applied = s.execute(SET_PROPERTY, &params).unwrap();
    assert_eq!((s.revision(), &applied["revision"]), (revision + 1, &json!(revision + 1)));
    let report = |dry_run| json!({"board":view(s).target.board,"property":property,"changes":applied["set_property"]["changes"],"dry_run":dry_run});
    assert_eq!(preview["set_property"], report(true));
    assert_eq!(applied["set_property"], report(false));
    let changed = applied["set_property"]["changes"].as_array().unwrap().len();
    let counts = json!({"matched":ids.len(),"changed":changed,"already_ok":ids.len()-changed,"refused":0});
    assert_eq!(preview["property_edit"], counts);
    assert_eq!(applied["property_edit"], counts);
    applied["set_property"]["changes"].clone()
}

/// Preview and apply refuse an edit with the same message, leaving everything alone.
fn refused(s: &mut Session, ids: &[Uuid], property: &str, value: impl Into<Value>) -> String {
    let params = args(s, ids, property, value);
    refused_with(s, params)
}

/// [`refused`] for complete arguments, such as a stale revision.
fn refused_with(s: &mut Session, mut params: Value) -> String {
    let (before, revision, history) = (s.snapshot().unwrap(), s.revision(), (s.undo.len(), s.redo.len()));
    let messages = [true, false].map(|dry_run| {
        params["dry_run"] = json!(dry_run);
        let error = s.execute(SET_PROPERTY, &params).unwrap_err().to_string();
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{error}");
        assert_eq!((s.revision(), (s.undo.len(), s.redo.len())), (revision, history), "{error}");
        error
    });
    assert_eq!(messages[0], messages[1]);
    messages[0].clone()
}

#[test]
fn one_width_over_many_tracks_is_one_undo_step() {
    let (mut s, tracks, _) = fixture();
    let before = s.snapshot().unwrap();
    let changes = set(&mut s, &tracks[..2], "width_nm", 400_000);
    let expected: Vec<_> = tracks[..2].iter().map(|id| json!({"id":id,"old":DEFAULT_WIDTH_NM,"new":400_000})).collect();
    assert_eq!(changes, json!(expected));
    let widths: Vec<_> = view(&s).tracks().iter().map(|track| track.width_nm).collect();
    assert_eq!(widths, [400_000, 400_000, DEFAULT_WIDTH_NM]);
    let after = s.snapshot().unwrap();
    s.execute("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&before, &s.snapshot().unwrap());
    s.execute("edit.redo", &json!({})).unwrap();
    crate::assert_same_content(&after, &s.snapshot().unwrap());

    // The command for tracks alone makes the same board.
    s.execute("edit.undo", &json!({})).unwrap();
    s.apply(SET_TRACK_WIDTH, &json!({"tracks":&tracks[..2],"width_nm":400_000,"expected_revision":s.revision()})).unwrap();
    crate::assert_same_content(&after, &s.snapshot().unwrap());

    // Only the track that differs is reported, and an edit that changes nothing is not an edit.
    let changes = set(&mut s, &tracks, "width_nm", 400_000);
    assert_eq!(changes, json!([{"id":tracks[2],"old":DEFAULT_WIDTH_NM,"new":400_000}]));
    let (revision, undo) = (s.revision(), s.undo.len());
    let same = s.execute(SET_PROPERTY, &args(&s, &tracks, "width_nm", 400_000)).unwrap();
    assert_eq!((&same["revision"], &same["set_property"]["changes"]), (&json!(revision), &json!([])));
    assert_eq!(same["property_edit"], json!({"matched":3,"changed":0,"already_ok":3,"refused":0}));
    assert_eq!((s.revision(), s.undo.len()), (revision, undo));
}

/// `max_objects` counts every selected object, including those already at the value. Preview and
/// apply refuse a selection above the cap without editing any of it, and accept one equal to the
/// cap with the same counts. A repeat that changes nothing, or a refusal, keeps the Redo history.
#[test]
fn property_cap_counts_the_whole_selection_and_repeats_preserve_redo() {
    let (mut s, tracks, vias) = fixture();
    let ids = [&tracks[..], &vias[..]].concat();
    set(&mut s, &[tracks[0], vias[0]], "locked", true);
    let mut params = args(&s, &ids, "locked", true);
    let (before, revision, undo) = (s.snapshot().unwrap(), s.revision(), s.undo.len());
    for dry_run in [true, false] {
        params["dry_run"] = json!(dry_run);
        for cap in [0, 4] {
            params["max_objects"] = json!(cap);
            let error = s.execute(SET_PROPERTY, &params).unwrap_err();
            assert_eq!(error.code(), crate::error_codes::ErrorCode::CapExceeded);
            assert_eq!(error.details(), json!({"matched":5,"changed":0,"already_ok":0,"refused":5,"max_objects":cap}));
            assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
            assert_eq!((s.revision(), s.undo.len()), (revision, undo));
        }
        params["max_objects"] = json!(5);
        let result = s.execute(SET_PROPERTY, &params).unwrap();
        assert_eq!(result["property_edit"], json!({"matched":5,"changed":3,"already_ok":2,"refused":0}));
        assert_eq!(result["set_property"]["changes"].as_array().unwrap().len(), 3);
    }
    assert_eq!((s.revision(), s.undo.len()), (revision + 1, undo + 1));
    set(&mut s, &ids, "locked", false);
    s.execute("edit.undo", &json!({})).unwrap();
    let (locked, revision, redo) = (s.snapshot().unwrap(), s.revision(), s.redo.len());
    params["expected_revision"] = json!(revision);
    params["max_objects"] = json!(65_536);
    let same = s.execute_without_inspection(SET_PROPERTY, &params).unwrap();
    assert_eq!(same["property_edit"], json!({"matched":5,"changed":0,"already_ok":5,"refused":0}));
    params["max_objects"] = json!(4);
    assert_eq!(s.execute(SET_PROPERTY, &params).unwrap_err().details()["refused"], 5);
    assert!(Arc::ptr_eq(&locked, &s.snapshot().unwrap()));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision, undo + 1, redo));
    s.execute("edit.redo", &json!({})).unwrap();
    assert!(view(&s).tracks().iter().all(|track| !track.locked));
}

/// A malformed `max_objects` is refused. A duplicate, unsuitable or unknown ID and a stale revision
/// are each reported as such even when the selection also exceeds the cap. The cap in turn is
/// reported before the lock check that would refuse the resize. Every refusal leaves the session alone.
#[test]
fn property_cap_validates_selection_and_revision_before_refusing_a_resize() {
    let (mut s, tracks, vias) = fixture();
    set(&mut s, &tracks, "locked", true);
    let mut params = args(&s, &tracks, "width_nm", 400_000);
    for cap in [json!(-1), json!(65_537), json!(1.5), json!("3"), json!(true), Value::Null] {
        params["max_objects"] = cap;
        assert!(refused_with(&mut s, params.clone()).contains("max_objects"));
    }
    params["max_objects"] = json!(0);
    assert!(refused_with(&mut s, params.clone()).contains("exceeding max_objects"));
    for (id, message) in [(tracks[0], "unique"), (vias[0], "is a via"), (Uuid::from_u128(7), "not a straight track")] {
        params["ids"] = json!([tracks[0], id]);
        assert!(refused_with(&mut s, params.clone()).contains(message));
        assert_eq!(s.execute(SET_PROPERTY, &params).unwrap_err().details(), json!({}));
    }
    params["ids"] = json!(tracks);
    params["expected_revision"] = json!(s.revision() - 1);
    assert!(refused_with(&mut s, params).contains("project changed"));
}

#[test]
fn without_inspection_keeps_the_property_report_for_preview_and_apply() {
    let (mut s, tracks, _) = fixture();
    let mut params = args(&s, &tracks, "width_nm", 400_000);
    let (before, revision, undo) = (s.snapshot().unwrap(), s.revision(), s.undo.len());
    params["dry_run"] = json!(true);
    let mut expected = s.execute(SET_PROPERTY, &params).unwrap();
    assert_eq!(s.execute_without_inspection(SET_PROPERTY, &params).unwrap(), expected);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!((s.revision(), s.undo.len()), (revision, undo));

    params["dry_run"] = json!(false);
    expected["revision"] = json!(revision + 1);
    expected["set_property"]["dry_run"] = json!(false);
    assert_eq!(s.execute_without_inspection(SET_PROPERTY, &params).unwrap(), expected);
    assert_eq!((s.revision(), s.undo.len()), (revision + 1, undo + 1));
}

#[test]
fn a_via_size_keeps_the_other_size() {
    let (mut s, _, vias) = fixture();
    set(&mut s, &vias, "diameter_nm", 800_000);
    set(&mut s, &vias[..1], "drill_nm", 400_000);
    let sizes: Vec<_> = view(&s).vias().iter().map(|via| (via.diameter_nm, via.drill_nm)).collect();
    assert_eq!(sizes, [(800_000, 400_000), (800_000, 300_000)]);
    // The first via's drill does not fit the new diameter, so neither via changes.
    let error = refused(&mut s, &[vias[1], vias[0]], "diameter_nm", 400_000);
    assert!(error.contains(&vias[0].to_string()) && error.contains("smaller than its diameter"), "{error}");
}

#[test]
fn locked_covers_tracks_and_vias_and_guards_their_sizes() {
    let (mut s, tracks, vias) = fixture();
    let all = [&tracks[..], &vias[..]].concat();
    assert_eq!(set(&mut s, &all, "locked", true).as_array().unwrap().len(), all.len());
    assert!(view(&s).tracks().iter().all(|track| track.locked) && view(&s).vias().iter().all(|via| via.locked));
    assert!(refused(&mut s, &tracks, "width_nm", 400_000).contains("is locked"));
    assert!(refused(&mut s, &vias, "drill_nm", 200_000).contains("is locked"));
    let revision = s.revision();
    s.execute(SET_PROPERTY, &args(&s, &tracks, "width_nm", DEFAULT_WIDTH_NM)).unwrap();
    assert_eq!(s.revision(), revision, "a locked track may keep its width");
    set(&mut s, &all, "locked", false);
    set(&mut s, &tracks, "width_nm", 400_000);
}

#[test]
fn locks_preserve_active_teardrops_and_undo_together() {
    use crate::board::teardrop::{Record, tests::regeneration::checked_site};

    let (mut s, intent) = checked_site();
    let ids = [intent.track, intent.via];
    let original = intent.derive(view(&s)).unwrap();
    let before = s.snapshot().unwrap();
    let stale = args(&s, &ids, "locked", true);
    refused(&mut s, &[intent.track, Uuid::from_u128(7)], "locked", true);
    refused(&mut s, &ids, "locked", 100_000);
    let undo = s.undo.len();
    assert_eq!(set(&mut s, &ids, "locked", true).as_array().unwrap().len(), 2);
    assert_eq!(s.undo.len(), undo + 1);
    assert!(view(&s).tracks()[0].locked && view(&s).vias()[0].locked);
    assert_eq!(view(&s).teardrops(), &[Record::from(intent)]);
    assert_eq!(intent.derive(view(&s)), Ok(original));
    refused_with(&mut s, stale);
    let revision = s.revision();
    let same = s.execute(SET_PROPERTY, &args(&s, &ids, "locked", true)).unwrap();
    assert_eq!(same["set_property"]["changes"], json!([]));
    assert_eq!((s.revision(), s.undo.len()), (revision, undo + 1));
    s.execute("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&before, &s.snapshot().unwrap());
    s.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(set(&mut s, &ids, "locked", false).as_array().unwrap().len(), 2);
    crate::assert_same_content(&before, &s.snapshot().unwrap());
}

#[test]
fn an_unfit_id_value_or_revision_changes_nothing() {
    let (mut s, tracks, vias) = fixture();
    let unknown = Uuid::from_u128(7);
    for (ids, property, value, named) in [
        (vec![tracks[0], vias[0]], "width_nm", json!(400_000), format!("{} is a via, which has no `width_nm`", vias[0])),
        (vec![vias[0], tracks[0]], "drill_nm", json!(200_000), format!("{} is a track, which has no `drill_nm`", tracks[0])),
        (vec![tracks[0], unknown], "width_nm", json!(400_000), format!("{unknown} is not a straight track or via")),
        (vec![tracks[0]], "width_nm", json!(true), "integer number of nanometers".into()),
        (vec![tracks[0]], "locked", json!(400_000), "true or false".into()),
        (vec![tracks[0]], "width_nm", json!(MIN_WIDTH_NM - 1), "10000 to 10000000 nanometers".into()),
        (vec![tracks[0]], "width_nm", json!(MAX_WIDTH_NM + 1), "10000 to 10000000 nanometers".into()),
        (vec![tracks[0]], "width_nm", json!("400000"), "10000 to 10000000 nanometers".into()),
        (vec![tracks[0]], "layer", json!(400_000), "must be width_nm".into()),
        (vec![vias[0]], "drill_nm", json!(MIN_VIA_DRILL_NM - 1), vias[0].to_string()),
        (vec![tracks[0], tracks[0]], "width_nm", json!(400_000), "unique".into()),
        (vec![], "width_nm", json!(400_000), "unique".into()),
    ] {
        let error = refused(&mut s, &ids, property, value);
        assert!(error.contains(&named), "{error}");
    }
    let mut stale = args(&s, &tracks, "width_nm", 400_000);
    stale["expected_revision"] = json!(s.revision() - 1);
    refused_with(&mut s, stale);
    let mut elsewhere = args(&s, &tracks, "width_nm", 400_000);
    elsewhere["board"] = json!(unknown);
    refused_with(&mut s, elsewhere);
}

/// A thin track passes between the two lands of a 0402 on different nets. Widened, its copper
/// reaches both, so the whole edit is refused, including the track that had room.
#[test]
fn a_width_that_joins_two_nets_refuses_the_whole_edit() {
    let (mut s, tracks, _) = fixture();
    let front = copper_layers(&s)[0];
    let (a, b) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.pads[0].center, f.pads[1].center)
    };
    let x = (a.x_nm + b.x_nm) / 2;
    let ends = [Point { x_nm: x, y_nm: a.y_nm - 2_000_000 }, Point { x_nm: x, y_nm: a.y_nm + 2_000_000 }];
    s.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":ends,"expected_revision":s.revision()})).unwrap();
    let thin = view(&s).tracks().iter().find(|track| track.start.x_nm == x && track.end.x_nm == x).unwrap().id;
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let error = refused(&mut s, &[tracks[0], thin], "width_nm", 600_000);
    assert!(error.contains("would connect nets"), "{error}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}

/// The arguments of one query-driven edit at the current revision.
fn query_args(s: &Session, query: &str, property: &str, value: impl Into<Value>) -> Value {
    let value: Value = value.into();
    json!({"query":query,"property":property,"value":value,"expected_revision":s.revision()})
}

/// Preview and apply refuse a query-driven edit with the same message, leaving everything alone.
fn refused_query(s: &mut Session, query: &str, property: &str, value: impl Into<Value>) -> String {
    let params = query_args(s, query, property, value);
    refused_with(s, params)
}

/// Preview and apply a query-driven edit, checking report parity, counts, and single-step revision.
fn set_query(s: &mut Session, query: &str, property: &str, value: impl Into<Value>, expected_matched: usize) -> Value {
    let mut params = query_args(s, query, property, value);
    let (before, revision) = (s.snapshot().unwrap(), s.revision());
    params["dry_run"] = json!(true);
    let preview = s.execute(SET_PROPERTY, &params).unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!((s.revision(), &preview["revision"]), (revision, &json!(revision)));
    params["dry_run"] = json!(false);
    let applied = s.execute(SET_PROPERTY, &params).unwrap();
    assert_eq!((s.revision(), &applied["revision"]), (revision + 1, &json!(revision + 1)));
    let report = |dry_run| json!({"board":view(s).target.board,"property":property,"changes":applied["set_property"]["changes"],"dry_run":dry_run});
    assert_eq!(preview["set_property"], report(true));
    assert_eq!(applied["set_property"], report(false));
    let changed = applied["set_property"]["changes"].as_array().unwrap().len();
    let counts = json!({"matched":expected_matched,"changed":changed,"already_ok":expected_matched-changed,"refused":0});
    assert_eq!(preview["property_edit"], counts);
    assert_eq!(applied["property_edit"], counts);
    applied["set_property"]["changes"].clone()
}

#[test]
fn query_selects_tracks_and_vias_by_layer_and_kind_in_one_undo_step() {
    let (mut s, front_tracks, vias) = fixture();
    let [front, back]: [Uuid; 2] = copper_layers(&s).try_into().unwrap();
    let p = |x_nm| Point { x_nm, y_nm: 35_000_000 };
    route(&mut s, back, &[p(0), p(2_000_000)]).unwrap();
    let back_track = view(&s).tracks().iter().find(|t| t.layer == back).unwrap().id;
    let layer_name = |id| view(&s).layers().into_iter().find(|layer| layer.id == id).unwrap().name;
    let front_query = format!("kind = \"track\" and layer = {}", json!(layer_name(front)));

    let before = s.snapshot().unwrap();
    let changes = set_query(&mut s, &front_query, "width_nm", 400_000, front_tracks.len());
    let changed_ids: BTreeSet<_> = changes.as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap().to_owned()).collect();
    let expected_ids: BTreeSet<_> = front_tracks.iter().map(Uuid::to_string).collect();
    assert_eq!(changed_ids, expected_ids);
    assert_eq!(view(&s).tracks().iter().find(|t| t.id == back_track).unwrap().width_nm, DEFAULT_WIDTH_NM);

    let after = s.snapshot().unwrap();
    s.execute("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&before, &s.snapshot().unwrap());
    s.execute("edit.redo", &json!({})).unwrap();
    crate::assert_same_content(&after, &s.snapshot().unwrap());

    // Repeating the same query edit is a no-op with accurate counts and untouched history.
    let (revision, undo, redo) = (s.revision(), s.undo.len(), s.redo.len());
    let repeat = s.execute(SET_PROPERTY, &query_args(&s, &front_query, "width_nm", 400_000)).unwrap();
    assert_eq!(repeat["property_edit"], json!({"matched":3,"changed":0,"already_ok":3,"refused":0}));
    assert_eq!(repeat["set_property"]["changes"], json!([]));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision, undo, redo));

    // Querying vias edits via sizes, and querying both tracks and vias edits `locked`.
    set_query(&mut s, "kind = \"via\"", "diameter_nm", 800_000, vias.len());
    assert!(view(&s).vias().iter().all(|v| v.diameter_nm == 800_000 && v.drill_nm == 300_000));
    set_query(&mut s, "kind = \"track\" or kind = \"via\"", "locked", true, front_tracks.len() + 1 + vias.len());
    assert!(view(&s).tracks().iter().all(|t| t.locked) && view(&s).vias().iter().all(|v| v.locked));
}

#[test]
fn query_net_selection_matches_query_board_objects_and_evaluate() {
    let mut s = routed_fixture();
    let [front, back]: [Uuid; 2] = copper_layers(&s).try_into().unwrap();
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let accepted = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == "ACCEPTED").unwrap();
    let target_net = json!({"kind":"derived","anchor":accepted["anchor"]});
    let at = Point { x_nm: -30_000_000, y_nm: -30_000_000 };
    s.apply(ADD_VIA, &json!({"at":at,"target":target_net,"expected_revision":s.revision()})).unwrap();
    route(&mut s, front, &[at, Point { x_nm: -27_000_000, y_nm: -30_000_000 }]).unwrap();
    route(&mut s, back, &[at, Point { x_nm: -32_000_000, y_nm: -30_000_000 }]).unwrap();
    route(&mut s, front, &[Point { x_nm: 0, y_nm: 30_000_000 }, Point { x_nm: 2_000_000, y_nm: 30_000_000 }]).unwrap();

    let board_target = view(&s).target;
    let net_query = "kind = \"track\" and net = \"ACCEPTED\"";
    let via_session = s.query_board_objects(board_target, net_query).unwrap().objects;
    let via_evaluate = query::evaluate(s.snapshot().unwrap().as_ref(), board_target, net_query).unwrap();
    assert_eq!(via_evaluate, via_session);
    assert_eq!(via_session.len(), 2);

    let changes = set_query(&mut s, net_query, "width_nm", 350_000, via_session.len());
    let changed_ids: Vec<_> = changes.as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap().to_owned()).collect();
    let expected_ids: Vec<_> = via_session.iter().map(|m| m.id.to_string()).collect();
    assert_eq!(changed_ids, expected_ids);
}

#[test]
fn query_refuses_unsupported_kinds_with_counts_and_allows_supported_kinds_on_arc_board() {
    let (mut s, tracks, vias) = fixture();
    let front = copper_layers(&s)[0];
    let mut project = s.snapshot().unwrap().as_ref().clone();
    Arc::make_mut(&mut project.board).arcs.push(crate::board::arc::ArcTrack {
        id: Uuid::from_u128(0xabc1),
        layer: front,
        width_nm: DEFAULT_WIDTH_NM,
        center: Point { x_nm: 20_000_000, y_nm: 40_000_000 },
        start: Point { x_nm: 22_000_000, y_nm: 40_000_000 },
        end: Point { x_nm: 20_000_000, y_nm: 42_000_000 },
        direction: crate::board::arc::Direction::Clockwise,
    });
    s.open_snapshot(Arc::new(project));

    let width_err = refused_query(&mut s, "true", "width_nm", 400_000);
    assert!(width_err.contains("1 arc and 2 vias") && width_err.contains("kind = \"track\""), "{width_err}");

    let dia_err = refused_query(&mut s, "true", "diameter_nm", 800_000);
    assert!(dia_err.contains("3 tracks and 1 arc") && dia_err.contains("kind = \"via\""), "{dia_err}");

    let lock_err = refused_query(&mut s, "true", "locked", true);
    assert!(lock_err.contains("1 arc") && lock_err.contains("kind != \"arc\""), "{lock_err}");

    // Narrowing to supported kinds succeeds even though an arc exists on the board.
    set_query(&mut s, "kind = \"track\"", "width_nm", 400_000, tracks.len());
    assert!(view(&s).tracks().iter().all(|t| t.width_nm == 400_000));
    set_query(&mut s, "kind != \"arc\"", "locked", true, tracks.len() + vias.len());
    assert!(view(&s).tracks().iter().all(|t| t.locked) && view(&s).vias().iter().all(|v| v.locked));
}

/// With no matches, preview and apply report zero counts and preserve revision and undo/redo
/// history, but still reject a value of the wrong type.
#[test]
fn query_zero_matches_is_noop_and_preserves_redo_while_rejecting_bad_values() {
    let (mut s, tracks, _) = fixture();
    let back = copper_layers(&s)[1];
    let back_name = view(&s).layers().into_iter().find(|layer| layer.id == back).unwrap().name;
    let empty_query = format!("kind = \"track\" and layer = {}", json!(back_name));

    // Create a redo entry so we verify zero-match query leaves undo and redo intact.
    set(&mut s, &tracks[..1], "width_nm", 350_000);
    s.execute("edit.undo", &json!({})).unwrap();
    let (before, revision, undo, redo) = (s.snapshot().unwrap(), s.revision(), s.undo.len(), s.redo.len());

    for dry_run in [true, false] {
        let mut params = query_args(&s, &empty_query, "width_nm", 400_000);
        params["dry_run"] = json!(dry_run);
        params["max_objects"] = json!(0);
        let reply = s.execute(SET_PROPERTY, &params).unwrap();
        assert_eq!(reply["revision"], json!(revision));
        assert_eq!(reply["set_property"]["changes"], json!([]));
        assert_eq!(reply["set_property"]["dry_run"], json!(dry_run));
        assert_eq!(reply["property_edit"], json!({"matched":0,"changed":0,"already_ok":0,"refused":0}));
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision, undo, redo));
    }

    // Wrong value type for the property must still fail even when the query matches nothing.
    assert!(refused_query(&mut s, &empty_query, "width_nm", true).contains("integer number of nanometers"));
    assert!(refused_query(&mut s, &empty_query, "locked", 400_000).contains("true or false"));
    s.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(view(&s).tracks()[0].width_nm, 350_000);
}

#[test]
fn query_validation_offsets_byte_limit_cap_revision_and_board() {
    let (mut s, tracks, _) = fixture();
    let revision = s.revision();

    // Both `ids` and `query`, or neither, are refused.
    let both = json!({"ids":tracks,"query":"kind = \"track\"","property":"width_nm","value":400_000,"expected_revision":revision});
    assert!(refused_with(&mut s, both).contains("either `ids` or `query`"));
    let neither = json!({"property":"width_nm","value":400_000,"expected_revision":revision});
    assert!(refused_with(&mut s, neither).contains("either `ids` or `query`"));

    // Syntax and semantic errors keep zero-based UTF-8 byte offsets (including multibyte text).
    let syntax = refused_query(&mut s, "kind = @", "width_nm", 400_000);
    assert!(syntax.contains("byte 7"), "{syntax}");
    let multibyte = refused_query(&mut s, "net = \"電源\" and )", "width_nm", 400_000);
    assert!(multibyte.contains("byte 19"), "{multibyte}");
    let unknown_layer = refused_query(&mut s, "layer = \"Missing\"", "width_nm", 400_000);
    assert!(unknown_layer.contains("byte 0"), "{unknown_layer}");

    // UTF-8 byte cap (16,384 bytes) enforced before tokenization, even when char count is smaller.
    let too_long_ascii = " ".repeat(crate::query::MAX_QUERY_BYTES + 1);
    assert!(refused_query(&mut s, &too_long_ascii, "width_nm", 400_000).contains("16384 UTF-8 bytes"));
    let too_long_multibyte = "電".repeat(5_462); // 5462 chars < 16384, but 16386 UTF-8 bytes > 16384
    assert!(too_long_multibyte.chars().count() < crate::query::MAX_QUERY_BYTES);
    assert!(too_long_multibyte.len() > crate::query::MAX_QUERY_BYTES);
    assert!(refused_query(&mut s, &too_long_multibyte, "width_nm", 400_000).contains("16384 UTF-8 bytes"));

    // Exact 16,384-byte query is accepted.
    let exact_query = format!("{}{}", " ".repeat(crate::query::MAX_QUERY_BYTES - "kind = \"track\"".len()), "kind = \"track\"");
    assert_eq!(exact_query.len(), crate::query::MAX_QUERY_BYTES);
    let mut exact_params = query_args(&s, &exact_query, "width_nm", 400_000);
    exact_params["dry_run"] = json!(true);
    assert_eq!(s.execute(SET_PROPERTY, &exact_params).unwrap()["property_edit"]["matched"], 3);

    // `max_objects` applies to query matches identically to `ids`.
    let mut capped = query_args(&s, "kind = \"track\"", "width_nm", 400_000);
    capped["max_objects"] = json!(2);
    let err = s.execute(SET_PROPERTY, &capped).unwrap_err();
    assert_eq!(err.code(), crate::error_codes::ErrorCode::CapExceeded);
    assert_eq!(err.details(), json!({"matched":3,"changed":0,"already_ok":0,"refused":3,"max_objects":2}));
    assert!(refused_with(&mut s, capped).contains("exceeding max_objects"));

    // Stale revision fails before query evaluation even when the query is malformed.
    let mut stale = query_args(&s, "kind = @", "width_nm", 400_000);
    stale["expected_revision"] = json!(revision - 1);
    let stale_err = s.execute(SET_PROPERTY, &stale).unwrap_err();
    assert_eq!(stale_err.code(), crate::error_codes::ErrorCode::StaleRevision);

    // Unknown board UUID is refused cleanly.
    let mut unknown_board = query_args(&s, "kind = \"track\"", "width_nm", 400_000);
    unknown_board["board"] = json!(Uuid::from_u128(7));
    assert!(refused_with(&mut s, unknown_board).contains("board"));
}

/// Active teardrops make both width and lock queries unavailable. Unsupported pad geometry
/// also blocks a track width query, even though the query does not select pads.
#[test]
fn query_refuses_teardrops_and_unsupported_pad_geometry() {
    use crate::board::{
        compound_pad::{Anchor, CompoundPad},
        definition::PadShape,
        teardrop::{UNSUPPORTED, tests::regeneration::checked_site},
    };

    let (mut s, _) = checked_site();
    for (property, value) in [("width_nm", json!(120_000)), ("locked", json!(true))] {
        let params = query_args(&s, "kind = \"track\"", property, value);
        let err = s.execute(SET_PROPERTY, &params).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::Unavailable);
        assert_eq!(refused_with(&mut s, params), UNSUPPORTED);
    }

    let (mut s, _, _) = fixture();
    let mut project = s.snapshot().unwrap().as_ref().clone();
    {
        let board = Arc::make_mut(&mut project.board);
        let key = board.footprints()[0].key().unwrap();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.pads[0].shape = PadShape::Compound {
            geometry: Arc::new(CompoundPad { anchor: Anchor::Rectangle, primitives: Vec::new() }),
            offset_nm: 0,
            paste_anchor_height_nm: None,
        };
    }
    s.open_snapshot(Arc::new(project));
    let params = query_args(&s, "kind = \"track\"", "width_nm", 400_000);
    let err = s.execute(SET_PROPERTY, &params).unwrap_err();
    assert_eq!(err.code(), crate::error_codes::ErrorCode::Unavailable);
    assert!(refused_with(&mut s, params).contains("unsupported"));
}
