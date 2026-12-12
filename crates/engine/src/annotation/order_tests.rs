use super::*;
use crate::{PLACE_RESISTOR, SET_SYMBOL_FIELDS, schematic::GRID_NM, sheets::CREATE_SHEET};

/// Make a new flat sheet through the shared command and return its inspected address.
fn sheet(session: &mut Session, name: &str) -> Uuid {
    session.apply(CREATE_SHEET, &json!({"name":name,"expected_revision":session.revision()})).unwrap();
    session.project().unwrap().sheets().last().unwrap().target.id()
}

/// Return a native placement ID created through the shared command.
fn place(session: &mut Session, sheet: Uuid, x: i64, y: i64) -> String {
    session.apply(PLACE_RESISTOR, &json!({"sheet":sheet,"x_nm":x,"y_nm":y,"expected_revision":session.revision()})).unwrap();
    session.project().unwrap().all_symbols().max_by_key(|unit| unit.ordinal).unwrap().id()
}

/// Omitted and empty options both group nearby positions into a row, and the token for an
/// omitted-options preview applies the same proposals.
#[test]
fn annotation_omitted_options_use_default_order() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let first = session.project().unwrap().sheet_target().id();
    let left = place(&mut session, first, 0, 100_000);
    let right = place(&mut session, first, 8 * GRID_NM, 0);
    session
        .apply(SET_SYMBOL_FIELDS, &json!({"sheet":first,"symbol":left,"reference":"R?","value":"fixture","expected_revision":session.revision()}))
        .unwrap();
    let explicit_defaults = session.execute(PREVIEW, &json!({"options":{}})).unwrap();
    let defaults = session.execute(PREVIEW, &json!({})).unwrap();
    assert_eq!(defaults["annotation_preview"], explicit_defaults["annotation_preview"]);
    let rows = defaults["annotation_preview"]["rows"].as_array().unwrap();
    assert_eq!(rows[0]["symbol"], left);
    assert_eq!(rows[1]["symbol"], right);
    assert_eq!(rows[0]["at"], json!({"x_nm":0,"y_nm":100_000}));
    assert_eq!(rows[0]["proposed"], "R1");
    session.apply(APPLY, &json!({"token":defaults["token"]})).unwrap();
    assert_eq!(session.project().unwrap().components().next().unwrap().reference(), "R1");
}

/// Horizontal and vertical default labels use their physical anchors, not their part centers.
/// The mirrored quarter-turn transforms a literal anchor before sorting or reporting it.
#[test]
fn annotation_designator_anchor_uses_automatic_and_transformed_offsets() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let first = session.project().unwrap().sheet_target().id();
    let vertical = place(&mut session, first, 0, 0);
    session.apply(crate::ROTATE_SYMBOL, &json!({"symbol":vertical,"expected_revision":session.revision()})).unwrap();
    let horizontal = place(&mut session, first, 8 * GRID_NM, 0);
    let explicit = place(&mut session, first, 16 * GRID_NM, 0);
    session.apply(crate::MIRROR_SYMBOL, &json!({"symbol":explicit,"axis":"horizontal","expected_revision":session.revision()})).unwrap();
    session.apply(crate::ROTATE_SYMBOL, &json!({"symbol":explicit,"expected_revision":session.revision()})).unwrap();
    let layout = crate::schematic::fields::Layout { offset: Some(Point { x_nm: -3 * GRID_NM, y_nm: 2 * GRID_NM }), ..Default::default() };
    session
        .apply(
            SET_SYMBOL_FIELDS,
            &json!({"symbol":explicit,"reference":"R3","value":"fixture","field_layout":{"reference":layout},"expected_revision":session.revision()}),
        )
        .unwrap();
    for (origin, expected) in [
        ("part_center", [(&vertical, 0, 0), (&horizontal, 8 * GRID_NM, 0), (&explicit, 16 * GRID_NM, 0)]),
        ("designator", [(&explicit, 18 * GRID_NM, -3 * GRID_NM), (&horizontal, 8 * GRID_NM, -1_651_000), (&vertical, 1_651_000, -GRID_NM / 4)]),
    ] {
        let preview = session.execute(PREVIEW, &json!({"options":{"origin":origin}})).unwrap();
        let rows = preview["annotation_preview"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), expected.len());
        for (row, (symbol, x, y)) in rows.iter().zip(expected) {
            assert_eq!(row["symbol"].as_str(), Some(symbol.as_str()), "{origin}");
            assert_eq!(row["at"], json!({"x_nm":x,"y_nm":y}), "{origin} {symbol}");
        }
    }
}

/// The four commands follow explicit fixture sequences, with designator anchors mirrored across
/// each row relative to the centers. Four pages share project numbering apart from page three.
#[test]
fn annotation_orders_and_origins_with_page_numbering() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let first = session.project().unwrap().sheet_target().id();
    let second = sheet(&mut session, "Second");
    let third = sheet(&mut session, "Third");
    let fourth = sheet(&mut session, "Fourth");
    let spacing = 8 * GRID_NM;
    let mut symbols = Vec::new();
    for (i, (x, y)) in [(0, 0), (spacing, 100_000), (0, spacing), (spacing, spacing)].into_iter().enumerate() {
        let symbol = place(&mut session, first, x, y);
        let layout =
            crate::schematic::fields::Layout { offset: Some(Point { x_nm: if x == 0 { spacing } else { -spacing }, y_nm: 0 }), ..Default::default() };
        session.apply(SET_SYMBOL_FIELDS, &json!({"sheet":first,"symbol":symbol,"reference":format!("R{}",i+1),"value":"fixture", "field_layout":{"reference":layout},"expected_revision":session.revision()})).unwrap();
        symbols.push(symbol);
    }
    place(&mut session, second, 0, 0);
    place(&mut session, third, 0, 0);
    place(&mut session, third, spacing, 0);
    place(&mut session, fourth, 0, 0);
    for (order, centers, labels) in [
        ("across_then_down", [0, 1, 2, 3], [1, 0, 3, 2]),
        ("across_then_up", [2, 3, 0, 1], [3, 2, 1, 0]),
        ("up_then_across", [2, 0, 3, 1], [3, 1, 2, 0]),
        ("down_then_across", [0, 2, 1, 3], [1, 3, 0, 2]),
    ] {
        for (origin, expected) in [("part_center", centers), ("designator", labels)] {
            let preview = session
                .execute(
                    PREVIEW,
                    &json!({"options":{"order":order,"origin":origin,"renumber_unlocked":true,
                "sheets":{(third.to_string()):{"start":300,"suffix":"_B"}}}}),
                )
                .unwrap();
            let rows = preview["annotation_preview"]["rows"].as_array().unwrap();
            assert_eq!(preview["annotation_preview"]["errors"], json!([]), "{order} {origin}");
            for (row, expected) in rows.iter().zip(expected) {
                assert_eq!(row["symbol"], symbols[expected], "{order} {origin}");
            }
            assert_eq!(
                rows.iter().map(|row| row["proposed"].as_str().unwrap()).collect::<Vec<_>>(),
                ["R1", "R2", "R3", "R4", "R5", "R300_B", "R301_B", "R6"]
            );
        }
    }
    let plain =
        session.execute(PREVIEW, &json!({"sheet":third,"options":{"renumber_unlocked":true,"sheets":{(third.to_string()):{"start":300}}}})).unwrap();
    let rows = plain["annotation_preview"]["rows"].as_array().unwrap();
    assert_eq!(rows.iter().map(|row| row["proposed"].as_str().unwrap()).collect::<Vec<_>>(), ["R300", "R301"]);

    let reviewed =
        session.execute(PREVIEW, &json!({"options":{"renumber_unlocked":true,"sheets":{(third.to_string()):{"start":300,"suffix":"_B"}}}})).unwrap();
    session.apply(APPLY, &json!({"token":reviewed["token"]})).unwrap();
    let updated: Vec<_> = session
        .project()
        .unwrap()
        .components()
        .filter(|part| part.reference().ends_with("_B"))
        .map(|part| (part.reference(), part.reference_number))
        .collect();
    assert_eq!(updated, [("R300_B", 6), ("R301_B", 7)]);
}

/// A numbered preview cannot apply by revision alone. Renumbering respects a lock while two
/// sheets may request the same number with distinct suffixes. Existing archive formats roundtrip.
#[test]
fn annotation_suffixed_renumber_retains_locks_and_token_authority() {
    use crate::persistence::{decode_packed, encode_packed};

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let first = session.project().unwrap().sheet_target().id();
    let second = sheet(&mut session, "Second");
    let locked = place(&mut session, first, 0, 0);
    place(&mut session, first, 8 * GRID_NM, 0);
    place(&mut session, second, 0, 0);
    session.apply(SET_SYMBOL_FIELDS, &json!({"sheet":first,"symbol":locked,"reference":"R1","value":"fixture","designator_locked":true,"expected_revision":session.revision()})).unwrap();
    let before = encode_packed(session.snapshot().unwrap()).unwrap();
    session.open_snapshot(decode_packed(&before).unwrap().project);
    let revision = session.revision();
    let preview = session
        .execute(
            PREVIEW,
            &json!({"expected_revision":revision,"options":{"renumber_unlocked":true,"sheets":{
                (first.to_string()):{"start":300,"suffix":"_A"}, (second.to_string()):{"start":300,"suffix":"_B"}
            }}}),
        )
        .unwrap();
    assert_eq!(preview["revision"], revision);
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    let rows = preview["annotation_preview"]["rows"].as_array().unwrap();
    assert_eq!(rows.iter().map(|row| row["proposed"].as_str().unwrap()).collect::<Vec<_>>(), ["R1", "R300_A", "R300_B"]);
    assert_eq!(rows[0]["locked"], true);
    assert!(matches!(session.apply(APPLY, &json!({"token":preview["revision"]})), Err(CommandError::InvalidParams(_))));
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_packed(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.apply(APPLY, &json!({"token":preview["token"]})).unwrap(), revision + 1);
    let after = encode_packed(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_packed(decode_packed(&after).unwrap().project).unwrap(), after);
    let numbers: Vec<_> = session.project().unwrap().components().map(|part| part.reference_number).collect();
    assert_eq!(numbers, [1, 2, 3]);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_packed(session.snapshot().unwrap()).unwrap(), before);
}

/// Explicit starts beat every automatic cursor. A kept literal or a competing explicit claim
/// still blocks Apply. Distinct suffixes can keep the same numeric start on both sheets.
#[test]
fn annotation_explicit_start_precedes_automatic_allocation() {
    for (first_numbering, locked, second_suffix, proposals, collision) in [
        (None, false, "", ["R2", "R1"], false),
        (Some(json!({"suffix":""})), false, "", ["R2", "R1"], false),
        (None, true, "", ["R1", "R2"], true),
        (Some(json!({"start":1})), false, "", ["R1", "R2"], true),
        (Some(json!({"start":1})), false, "_B", ["R1", "R1_B"], false),
    ] {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let first = session.project().unwrap().sheet_target().id();
        let second = sheet(&mut session, "Second");
        let kept = place(&mut session, first, 0, 0);
        place(&mut session, second, 0, 0);
        if locked {
            session.apply(SET_SYMBOL_FIELDS, &json!({"sheet":first,"symbol":kept,"reference":"R1","value":"fixture","designator_locked":true,"expected_revision":session.revision()})).unwrap();
        }
        let mut options = json!({"renumber_unlocked":true,"sheets":{(second.to_string()):{"start":1,"suffix":second_suffix}}});
        if let Some(first_numbering) = first_numbering {
            options["sheets"][first.to_string()] = first_numbering;
        }
        let revision = session.revision();
        let preview = session.execute(PREVIEW, &json!({"options":options})).unwrap();
        let report = &preview["annotation_preview"];
        let rows = report["rows"].as_array().unwrap();
        assert_eq!(rows.iter().map(|row| row["proposed"].as_str().unwrap()).collect::<Vec<_>>(), proposals);
        let apply = session.apply(APPLY, &json!({"token":preview["token"]}));
        if collision {
            assert_eq!(report["errors"][0]["code"], "start_collision");
            assert_eq!(report["errors"][0]["reference"], "R1");
            assert_eq!(report["errors"][0]["sheet"], json!(second));
            assert!(matches!(apply, Err(CommandError::Unavailable(_))));
            assert_eq!(session.revision(), revision);
        } else {
            assert_eq!(report["errors"], json!([]));
            assert_eq!(apply.unwrap(), revision + 1);
            assert_eq!(session.project().unwrap().components().map(PartInstance::reference).collect::<Vec<_>>(), proposals);
        }
    }
}

/// The highest permitted displayed start must not raise the internal allocation watermark,
/// even after reopening. Ordinary placement still skips occupied displayed names.
#[test]
fn annotation_maximum_start_keeps_same_prefix_placement_available() {
    use crate::persistence::{decode_packed, encode_packed};

    for (suffix, keep_other) in [("", false), ("_B", false), ("_B", true)] {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let first = session.project().unwrap().sheet_target().id();
        place(&mut session, first, 0, 0);
        let other = keep_other.then(|| place(&mut session, first, 8 * GRID_NM, 0));
        if let Some(symbol) = &other {
            session.apply(SET_SYMBOL_FIELDS, &json!({"sheet":first,"symbol":symbol,"reference":"R2","value":"fixture","designator_locked":true,"expected_revision":session.revision()})).unwrap();
        }
        let preview = session
            .execute(
                PREVIEW,
                &json!({"options":{"renumber_unlocked":true,"sheets":{(first.to_string()):{"start":MAX_REFERENCE_NUMBER,"suffix":suffix}}}}),
            )
            .unwrap();
        let highest = format!("R{MAX_REFERENCE_NUMBER}{suffix}");
        assert_eq!(preview["annotation_preview"]["rows"][0]["proposed"], highest);
        session.apply(APPLY, &json!({"token":preview["token"]})).unwrap();
        if let Some(symbol) = &other {
            session
                .apply(
                    SET_SYMBOL_FIELDS,
                    &json!({"sheet":first,"symbol":symbol,"reference":"R3","value":"fixture","expected_revision":session.revision()}),
                )
                .unwrap();
        }
        let packed = encode_packed(session.snapshot().unwrap()).unwrap();
        session.open_snapshot(decode_packed(&packed).unwrap().project);
        place(&mut session, first, 16 * GRID_NM, 0);
        let project = session.project().unwrap();
        let top = project.components().next().unwrap();
        assert_eq!((top.reference(), top.reference_number), (highest.as_str(), 1));
        let expected = if keep_other { ("R4", 4) } else { ("R2", 2) };
        let last = project.components().last().unwrap();
        assert_eq!((last.reference(), last.reference_number), expected);
        let after = encode_packed(session.snapshot().unwrap()).unwrap();
        assert_eq!(encode_packed(decode_packed(&after).unwrap().project).unwrap(), after);
    }
}

/// An explicit start is checked against references outside scope; blocked previews cannot apply.
#[test]
fn annotation_explicit_start_collision_and_invalid_overrides_are_reported() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let first = session.project().unwrap().sheet_target().id();
    let second = sheet(&mut session, "Second");
    place(&mut session, first, 0, 0);
    place(&mut session, second, 0, 0);
    let preview =
        session.execute(PREVIEW, &json!({"sheet":second,"options":{"renumber_unlocked":true,"sheets":{(second.to_string()):{"start":1}}}})).unwrap();
    assert_eq!(preview["annotation_preview"]["errors"][0]["code"], "start_collision");
    assert_eq!(preview["annotation_preview"]["errors"][0]["reference"], "R1");
    assert!(
        matches!(session.apply(APPLY, &json!({"token":preview["token"]})), Err(CommandError::Unavailable(message)) if message.contains("preview errors"))
    );
    assert_eq!(options::schema()["properties"]["sheets"]["propertyNames"], json!({"format":"uuid"}));
    let sheet_key = second.to_string();
    let uppercase = sheet_key.to_ascii_uppercase();
    let dup_lower = "83412461-db36-4d54-914c-1df106a102b6";
    let dup_upper = "83412461-DB36-4D54-914C-1DF106A102B6";
    let dup_mixed = "83412461-Db36-4d54-914C-1df106a102b6";
    let simple = second.simple().to_string();
    let simple_upper = simple.to_ascii_uppercase();
    let braced = second.braced().to_string();
    let urn = second.urn().to_string();
    let misplaced = "83412461db36-4d54-914c-1df106a102b6-";
    let range_error = format!("annotation start must be between 1 and {MAX_REFERENCE_NUMBER}");
    for (invalid, expected) in [
        (json!(null), "annotation options must be an object"),
        (json!([]), "annotation options must be an object"),
        (json!({"sheets":[]}), "annotation sheet overrides must be an object"),
        (json!({"sheets":{(sheet_key.clone()):[300,"_B"]}}), "invalid sheet numbering override"),
        (json!({"sheets":{(sheet_key.clone()):[null,"_B"]}}), "invalid sheet numbering override"),
        (json!({"sheets":{(sheet_key.clone()):{"start":null}}}), "invalid sheet numbering override"),
        (json!({"sheets":{(dup_lower):{"start":300},(dup_upper):{"start":400}}}), "duplicate annotation sheet UUID"),
        (json!({"sheets":{(dup_lower):{"start":0},(dup_mixed):{"start":400}}}), "duplicate annotation sheet UUID"),
        (json!({"sheets":{(simple.clone()):{"start":300}}}), "expected hyphenated UUID"),
        (json!({"sheets":{(simple_upper.clone()):{"start":300}}}), "expected hyphenated UUID"),
        (json!({"sheets":{(braced.clone()):{"start":300}}}), "expected hyphenated UUID"),
        (json!({"sheets":{(urn.clone()):{"start":300}}}), "expected hyphenated UUID"),
        (json!({"sheets":{(misplaced):{"start":300}}}), "expected hyphenated UUID"),
        (json!({"sheets":{"not-a-uuid":{"start":300}}}), "invalid annotation sheet UUID `not-a-uuid`"),
        (json!({"order":"first"}), "invalid annotation options:"),
        (json!({"sheets":{(sheet_key.clone()):{"start":0}}}), range_error.as_str()),
        (json!({"sheets":{(sheet_key.clone()):{"start":MAX_REFERENCE_NUMBER + 1}}}), range_error.as_str()),
        (json!({"sheets":{(sheet_key.clone()):{"suffix":"A B"}}}), "a reference can't contain spaces"),
    ] {
        let Err(CommandError::InvalidParams(message)) = session.execute(PREVIEW, &json!({"options":invalid})) else {
            panic!("options {invalid} should fail with InvalidParams");
        };
        assert!(message.contains(expected), "options {invalid}: expected `{expected}`, got `{message}`");
    }
    let is_hyphenated_uuid = |text: &str| {
        text.len() == 36
            && text.bytes().enumerate().all(|(i, byte)| if matches!(i, 8 | 13 | 18 | 23) { byte == b'-' } else { byte.is_ascii_hexdigit() })
    };
    for key in [
        dup_lower,
        dup_upper,
        dup_mixed,
        simple.as_str(),
        simple_upper.as_str(),
        braced.as_str(),
        urn.as_str(),
        misplaced,
        "83412461-db36-4d54-914c-1df106a102b",
        "83412461-db36-4d54-914c-1df106a102b60",
        "83412461-db36-4d54-914c-1df106a102bg",
    ] {
        assert_eq!(options::parse(&json!({"sheets":{(key):{}}})).is_ok(), is_hyphenated_uuid(key), "{key}");
    }
    for key in [sheet_key, uppercase] {
        let valid = session
            .execute(PREVIEW, &json!({"sheet":second,"options":{"renumber_unlocked":true,"sheets":{(key):{"start":300,"suffix":"_B"}}}}))
            .unwrap();
        assert_eq!(valid["annotation_preview"]["rows"][0]["proposed"], "R300_B");
    }
    let foreign = Uuid::nil().to_string();
    assert!(
        matches!(session.execute(PREVIEW, &json!({"options":{"sheets":{(foreign):{}}}})), Err(CommandError::NotFound(message)) if message.contains("unknown annotation sheet"))
    );
    assert!(
        matches!(session.execute(PREVIEW, &json!({"sheet":second,"options":{"sheets":{(first.to_string()):{}}}})), Err(CommandError::InvalidParams(message)) if message.contains("outside preview scope"))
    );
}

/// Time only the 2,000-part proposal, not fixture construction. Run on the reference host
/// outside the normal test suite; the assertion is not a portable performance guarantee.
#[test]
#[ignore = "performance reference host only"]
fn annotation_preview_2000_part_budget() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let first = session.project().unwrap().sheet_target().id();
    for i in 0..2000 {
        place(&mut session, first, (i % 50) * GRID_NM * 6, (i / 50) * GRID_NM * 6);
    }
    let start = std::time::Instant::now();
    let preview = session.execute(PREVIEW, &json!({"options":{"renumber_unlocked":true,"order":"up_then_across"}})).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    assert_eq!(preview["annotation_preview"]["rows"].as_array().unwrap().len(), 2000);
    println!("2,000-part annotation preview: {elapsed:?}");
    assert!(elapsed < std::time::Duration::from_secs(2), "annotation took {elapsed:?}");
}
