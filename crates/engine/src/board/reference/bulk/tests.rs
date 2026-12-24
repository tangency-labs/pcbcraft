use super::*;
use crate::{
    board::{
        reference::SET_REFERENCE_TEXT,
        track::tests::{routed_fixture, view},
    },
    persistence::encode_documents,
    schematic::Point,
};

/// Submit one bulk edit for `footprints` against the current revision, like the Properties panel.
fn bulk(session: &mut Session, footprints: &[String], mut edit: Value) -> Result<u64, CommandError> {
    edit["board"] = json!(view(session).target.board);
    edit["footprints"] = json!(footprints);
    edit["expected_revision"] = json!(session.revision());
    session.apply(SET_REFERENCE_SETTINGS, &edit)
}

/// Give one footprint its own overrides, and optionally its own position, with the single-footprint command.
fn single(session: &mut Session, footprint: &str, appearance: Value, offset: Option<Value>) {
    let mut params = json!({"footprint":footprint,"appearance":appearance,"expected_revision":session.revision()});
    if let Some(offset) = offset {
        params["offset"] = offset;
    }
    session.apply(SET_REFERENCE_TEXT, &params).unwrap();
}

/// Every placed footprint ID of the fixture, in board order.
fn ids(session: &Session) -> Vec<String> {
    view(session).footprints().map(|footprint| footprint.id.clone()).collect()
}

/// One footprint's saved overrides and reference position.
fn local(session: &Session, id: &str) -> (Option<Text>, Point) {
    let footprint = view(session).footprint(id).unwrap();
    (footprint.reference_text.clone(), footprint.reference_offset)
}

/// The saved project, to prove that a refusal or an Undo left every byte alone.
fn saved(session: &Session) -> crate::persistence::Documents {
    encode_documents(session.snapshot().unwrap()).unwrap()
}

/// One request restyles footprints that differ, keeps each position and printed text, and one Undo restores all of them.
#[test]
fn one_edit_changes_only_the_touched_setting_and_undoes_in_one_step() {
    let mut session = routed_fixture();
    let ids = ids(&session);
    assert!(ids.len() >= 2);
    single(
        &mut session,
        &ids[0],
        json!({"text":"Power input","size":{"height_nm":1_500_000,"stroke_width_nm":150_000},"rotation":90}),
        Some(json!({"x_nm":500_000,"y_nm":-250_000})),
    );
    single(&mut session, &ids[1], json!({"font":"pcbcraft-technical-1","visible":false}), None);
    let before = saved(&session);
    let old: Vec<_> = ids.iter().map(|id| local(&session, id)).collect();
    assert_eq!(old[0].1, Point { x_nm: 500_000, y_nm: -250_000 });

    bulk(&mut session, &ids, json!({"set":{"font":"pcbcraft-stroke-1"}})).unwrap();

    for (id, (text, offset)) in ids.iter().zip(&old) {
        let expected = Text { font: Some("pcbcraft-stroke-1".into()), ..text.clone().unwrap_or_default() };
        assert_eq!(local(&session, id), (Some(expected), *offset), "{id}");
    }
    assert_eq!(view(&session).footprint(&ids[0]).unwrap().reference_appearance.text, "Power input");
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(saved(&session), before);
}

/// Height and stroke width change separately: each footprint keeps the half the request did not name.
#[test]
fn height_and_stroke_width_change_separately() {
    let mut session = routed_fixture();
    let ids = ids(&session);
    let board = view(&session).silkscreen();
    single(&mut session, &ids[0], json!({"size":{"height_nm":1_500_000,"stroke_width_nm":120_000}}), None);

    bulk(&mut session, &ids, json!({"set":{"height_nm":2_000_000}})).unwrap();
    assert_eq!(local(&session, &ids[0]).0.unwrap().size, Some(Size { height_nm: 2_000_000, stroke_width_nm: 120_000 }));
    assert_eq!(local(&session, &ids[1]).0.unwrap().size, Some(Size { height_nm: 2_000_000, stroke_width_nm: board.stroke_width_nm }));

    bulk(&mut session, &ids, json!({"set":{"stroke_width_nm":100_000}})).unwrap();
    for id in &ids {
        assert_eq!(local(&session, id).0.unwrap().size, Some(Size { height_nm: 2_000_000, stroke_width_nm: 100_000 }));
    }
}

/// Reset removes the override of one setting or of all shared settings, and never the printed text.
#[test]
fn reset_restores_inheritance_for_one_setting_or_all() {
    let mut session = routed_fixture();
    let ids = ids(&session);
    let original = saved(&session);
    single(&mut session, &ids[1], json!({"font":"pcbcraft-stroke-1"}), None);
    let words = json!({"text":"Power input","font":"pcbcraft-stroke-1","size":{"height_nm":1_500_000,"stroke_width_nm":150_000},"rotation":90,"align":"start","visible":false});
    single(&mut session, &ids[0], words, None);

    bulk(&mut session, &ids, json!({"reset":["font"]})).unwrap();
    assert_eq!(local(&session, &ids[1]).0, None);
    let kept = local(&session, &ids[0]).0.unwrap();
    assert_eq!((kept.font.as_deref(), kept.rotation, kept.visible), (None, Some(90), Some(false)));
    assert!(kept.size.is_some() && kept.align.is_some());

    bulk(&mut session, &ids, json!({"reset":["visible","font","size","rotation","align"]})).unwrap();
    assert_eq!(local(&session, &ids[0]).0, Some(Text { text: Some("Power input".into()), ..Default::default() }));

    single(&mut session, &ids[0], Value::Null, None);
    assert_eq!(saved(&session), original, "a reset leaves no trace in the saved board");
}

/// One footprint that cannot take the result refuses the whole edit, and the refusal names it and only it.
#[test]
fn a_refusal_names_each_invalid_footprint_and_changes_nothing() {
    let mut session = routed_fixture();
    let ids = ids(&session);
    single(&mut session, &ids[0], json!({"size":{"height_nm":1_000_000,"stroke_width_nm":400_000}}), None);
    let reference = view(&session).footprint(&ids[0]).unwrap().reference.into_owned();
    let (before, revision) = (saved(&session), session.revision());

    let refusal = bulk(&mut session, &ids, json!({"set":{"height_nm":500_000}})).unwrap_err().to_string();
    assert!(refusal.contains(&format!("{reference} ({})", ids[0])), "{refusal}");
    assert!(!refusal.contains(&format!("({})", ids[1])), "{refusal}");
    assert_eq!((saved(&session), session.revision()), (before.clone(), revision));

    let mut unknown = ids.clone();
    unknown.push("footprint-999999".into());
    let refusal = bulk(&mut session, &unknown, json!({"set":{"visible":false}})).unwrap_err().to_string();
    assert!(refusal.contains("footprint-999999"), "{refusal}");

    for edit in [
        json!({}),
        json!({"set":{}}),
        json!({"set":null}),
        json!({"reset":[]}),
        json!({"reset":["font","font"]}),
        json!({"reset":["text"]}),
        json!({"set":{"text":"Local"}}),
        json!({"set":{"font":"unknown"}}),
        json!({"set":{"font":null}}),
        json!({"set":{"rotation":360}}),
        json!({"set":{"height_nm":0}}),
        json!({"set":{"height_nm":1_000_000,"stroke_width_nm":600_000}}),
        json!({"set":{"font":"pcbcraft-stroke-1"},"reset":["font"]}),
        json!({"set":{"stroke_width_nm":100_000},"reset":["size"]}),
    ] {
        assert!(bulk(&mut session, &ids, edit.clone()).is_err(), "{edit}");
    }
    assert!(bulk(&mut session, &[], json!({"set":{"visible":false}})).is_err());
    let stale = json!({"footprints":ids,"set":{"visible":false},"expected_revision":revision - 1});
    assert!(session.apply(SET_REFERENCE_SETTINGS, &stale).is_err());
    assert_eq!((saved(&session), session.revision()), (before, revision));
}

/// A footprint whose definition prints no reference stays that way under a style edit; only visibility adds ink.
#[test]
fn missing_lettering_stays_missing_unless_visibility_changes() {
    let mut session = routed_fixture();
    // Model a pinned native definition from before generated references, as the single-footprint test does.
    let mut project = (*session.snapshot().unwrap()).clone();
    let key = project.board.footprints()[0].key().unwrap();
    let board = Arc::make_mut(&mut project.board);
    Arc::make_mut(board.definitions.get_mut(&key).unwrap()).reference = None;
    session.open_snapshot(Arc::new(project));
    let ids = ids(&session);
    let bare: Vec<_> = view(&session).footprints().filter(|footprint| !footprint.physical_reference).map(|footprint| footprint.id.clone()).collect();
    assert!(!bare.is_empty());
    let inked = |session: &Session, id: &str| {
        let footprint = view(session).footprint(id).unwrap();
        (footprint.physical_reference, footprint.graphics.iter().any(|graphic| graphic.reference))
    };

    bulk(&mut session, &ids, json!({"set":{"font":"pcbcraft-technical-1","height_nm":1_200_000}})).unwrap();
    for id in &bare {
        assert_eq!(inked(&session, id), (false, false), "{id}");
    }
    bulk(&mut session, &ids, json!({"set":{"visible":true}})).unwrap();
    for id in &bare {
        assert_eq!(inked(&session, id), (true, true), "{id}");
    }
    bulk(&mut session, &ids, json!({"reset":["visible"]})).unwrap();
    for id in &bare {
        assert_eq!(inked(&session, id), (false, false), "{id}");
    }
}

/// A request that every footprint already satisfies is accepted and adds no undo step.
#[test]
fn an_edit_that_changes_nothing_adds_no_undo_step() {
    let mut session = routed_fixture();
    let ids = ids(&session);
    let revision = session.revision();
    bulk(&mut session, &ids, json!({"reset":["visible","font","size","rotation","align"]})).unwrap();
    assert_eq!(session.revision(), revision);
    bulk(&mut session, &ids, json!({"set":{"visible":false}})).unwrap();
    let revision = session.revision();
    bulk(&mut session, &ids, json!({"set":{"visible":false}})).unwrap();
    assert_eq!(session.revision(), revision);
}

/// Discovery describes the same setting values as the single-footprint appearance.
#[test]
fn discovery_lists_the_settings_and_resets() {
    let schema = Settings::schema();
    let names: BTreeSet<_> = schema["properties"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(names, BTreeSet::from(["align", "font", "height_nm", "rotation", "stroke_width_nm", "visible"]));
    assert_eq!(schema["properties"]["font"], Text::schema()["properties"]["font"]);
    assert_eq!(Settings::reset_schema()["items"]["enum"], json!(["visible", "font", "size", "rotation", "align"]));
}

/// A refusal names every footprint, however many there are: each unknown ID, and each footprint
/// that cannot take the result together with its reason. Nothing is cut or counted.
#[test]
fn a_refusal_names_every_footprint_however_many() {
    let mut session = routed_fixture();
    let ids = ids(&session);
    for id in &ids {
        single(&mut session, id, json!({"size":{"height_nm":1_000_000,"stroke_width_nm":400_000}}), None);
    }
    let (before, revision) = (saved(&session), session.revision());

    let unknown: Vec<String> = (1..=19).map(|index| format!("footprint-{}", 900_000 + index)).collect();
    let refusal = bulk(&mut session, &unknown, json!({"set":{"visible":false}})).unwrap_err().to_string();
    for id in &unknown {
        assert!(refusal.contains(id.as_str()), "{id} is missing: {refusal}");
    }
    assert!(!refusal.contains("more"), "{refusal}");

    let refusal = bulk(&mut session, &ids, json!({"set":{"height_nm":500_000}})).unwrap_err().to_string();
    for id in &ids {
        let reference = view(&session).footprint(id).unwrap().reference.into_owned();
        assert!(refusal.contains(&format!("{reference} ({id}): Text height must be positive")), "{id} is missing: {refusal}");
    }
    assert_eq!((saved(&session), session.revision()), (before, revision));

    let entries: Vec<String> = (1..=17).map(|index| format!("R{index} (footprint-{index}): reason {index}")).collect();
    let message = named(entries.clone());
    for entry in &entries {
        assert!(message.contains(entry.as_str()), "{entry} is missing: {message}");
    }
    assert!(!message.contains("more"), "{message}");
}

/// The published schema states the rules the handler enforces: an edit needs `set` or `reset`,
/// and no setting may be in both. Height or stroke width in `set` collides with `size` in `reset`.
/// The committed snapshot says the same.
#[test]
fn the_schema_requires_an_edit_and_keeps_set_and_reset_apart() {
    let params = crate::command(SET_REFERENCE_SETTINGS).unwrap().to_json()["params"].clone();
    assert_eq!(params["anyOf"], json!([{"required":["set"]},{"required":["reset"]}]));
    let overlaps = params["not"]["anyOf"].as_array().cloned().unwrap_or_default();
    assert!(overlaps.iter().all(|rule| rule["required"] == json!(["set", "reset"])));
    let pairs: Vec<(Value, Value)> =
        overlaps.iter().map(|rule| (rule["properties"]["reset"]["contains"]["const"].clone(), rule["properties"]["set"]["anyOf"].clone())).collect();
    let one = |name: &str| json!([{"required":[name]}]);
    assert_eq!(
        pairs,
        [
            (json!("visible"), one("visible")),
            (json!("font"), one("font")),
            (json!("size"), json!([{"required":["height_nm"]},{"required":["stroke_width_nm"]}])),
            (json!("rotation"), one("rotation")),
            (json!("align"), one("align")),
        ]
    );
    let snapshot: Value = serde_json::from_str(include_str!("../../../../../../docs/schemas/command-contracts.json")).unwrap();
    let contract = &snapshot["commands"][SET_REFERENCE_SETTINGS]["params"];
    assert_eq!((&contract["anyOf"], &contract["not"]), (&params["anyOf"], &params["not"]));
}

/// A request with an unknown ID and a footprint that cannot take the result names both in one
/// refusal, so the caller does not find the second problem only after fixing the first.
#[test]
fn a_refusal_names_unknown_and_invalid_footprints_together() {
    let mut session = routed_fixture();
    let ids = ids(&session);
    single(&mut session, &ids[0], json!({"size":{"height_nm":1_000_000,"stroke_width_nm":400_000}}), None);
    let reference = view(&session).footprint(&ids[0]).unwrap().reference.into_owned();
    let (before, revision) = (saved(&session), session.revision());
    let mut mixed = ids.clone();
    mixed.push("footprint-999999".into());

    let error = bulk(&mut session, &mixed, json!({"set":{"height_nm":500_000}})).unwrap_err();
    assert!(matches!(error, CommandError::NotFound(_)), "{error:?}");
    let refusal = error.to_string();
    assert!(refusal.contains("unknown footprint ID: footprint-999999"), "{refusal}");
    assert!(refusal.contains(&format!("{reference} ({}): Text height must be positive", ids[0])), "{refusal}");
    assert!(!refusal.contains(&format!("({})", ids[1])), "{refusal}");
    assert_eq!((saved(&session), session.revision()), (before, revision));
}
