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
