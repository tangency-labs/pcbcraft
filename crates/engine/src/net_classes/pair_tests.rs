//! Class-to-class minimum clearance: one class names another class and the spacing between
//! their copper. Entries only tighten the pair result and never change either class alone.
use super::*;
use crate::{
    CommandError, Session,
    persistence::{ENTRY_POINT, decode_documents, decode_packed, encode_documents, encode_packed},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Start with no physical board, as class authoring must work during schematic capture.
fn schematic() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session
}

/// Submit edits through the same revision-checked catalog used by GUI/MCP.
fn edit(session: &mut Session, command: &str, mut params: Value) -> Result<u64, CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params)
}

/// Capture a newly allocated identity by comparing catalogs, without relying on vector order/names.
fn create(session: &mut Session, name: &str, rules: Value) -> Uuid {
    let before: BTreeSet<_> = session.project().unwrap().net_classes().definitions.iter().map(|class| class.id).collect();
    edit(session, CREATE, json!({"name":name,"rules":rules})).unwrap();
    session.project().unwrap().net_classes().definitions.iter().find(|class| !before.contains(&class.id)).unwrap().id
}

/// Both native document representations reopen exactly, with IDs, revisions and entries unchanged.
fn round_trip(session: &Session) {
    let project = session.snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(project.net_classes(), reopened.net_classes());
    assert_eq!(documents, encode_documents(reopened).unwrap());
    let archive = encode_packed(project).unwrap();
    assert_eq!(archive, encode_packed(decode_packed(&archive).unwrap().project).unwrap());
}

/// One class-to-class entry as command/storage JSON, keyed by the other class's text.
fn to(other: impl ToString, value: i64) -> Value {
    entry(other, json!(value))
}

/// One class-to-class entry with an arbitrary JSON value for schema/runtime boundary tests.
fn entry(other: impl ToString, value: Value) -> Value {
    let mut entries = serde_json::Map::new();
    entries.insert(other.to_string(), value);
    Value::Object(entries)
}

/// Multiple class-to-class entries in one JSON object for alias/duplicate boundary tests.
fn entries_of(pairs: &[(&str, Value)]) -> Value {
    let mut entries = serde_json::Map::new();
    for (key, value) in pairs {
        entries.insert((*key).to_owned(), value.clone());
    }
    Value::Object(entries)
}

/// The fixture: Mains needs 1.5 mm and SELV 0.2 mm on their own, Mains-to-SELV needs 6 mm.
fn mains_and_selv(session: &mut Session) -> (Uuid, Uuid) {
    let mains = create(session, "Mains", json!({"clearance_nm":1_500_000}));
    let selv = create(session, "SELV", json!({"clearance_nm":200_000}));
    edit(session, UPDATE, json!({"class":mains,"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":to(selv, 6_000_000)})).unwrap();
    (mains, selv)
}

/// The named pair resolves to 6 mm in either order; each class alone and with itself is unchanged.
#[test]
fn class_to_class_clearance_tightens_only_the_named_pair() {
    let mut session = schematic();
    let (mains, selv) = mains_and_selv(&mut session);
    let project = session.project().unwrap();
    let pair = project.resolve_class_clearance(&[mains], &[selv], None).unwrap();
    assert_eq!(pair.clearance_nm, 6_000_000);
    assert_eq!(pair.class_pairs, vec![ClassPairContribution { rule: mains, revision: 2, other: selv, value_nm: 6_000_000 }]);
    assert!(pair.conflicts.is_empty());
    assert_eq!(pair, project.resolve_class_clearance(&[selv], &[mains], None).unwrap());
    for (left, right, expected) in
        [(vec![mains], vec![mains], 1_500_000), (vec![selv], vec![selv], 200_000), (vec![mains], vec![], 1_500_000), (vec![selv], vec![], 200_000)]
    {
        let result = project.resolve_class_clearance(&left, &right, None).unwrap();
        assert_eq!(result.clearance_nm, expected);
        assert!(result.class_pairs.is_empty());
        assert!(json!(result).get("class_pairs").is_none());
    }
    assert_eq!(project.resolve_net_classes(&[mains], None).unwrap().values[&Property::ClearanceNm], Some(1_500_000));
    // An object in both classes still meets SELV copper at the pair spacing.
    assert_eq!(project.resolve_class_clearance(&[mains, selv], &[selv], None).unwrap().clearance_nm, 6_000_000);
    let resolved = session.execute(RESOLVE, &json!({"classes":[selv],"other_classes":[mains]})).unwrap();
    assert_eq!(resolved["resolution"]["clearance_nm"], 6_000_000);
    assert_eq!(resolved["resolution"]["class_pairs"][0]["other"], json!(selv));
    round_trip(&session);
}

/// The class and electrical-intent commands preserve each other's fields and native format.
#[test]
fn class_to_class_clearance_and_authored_intent_round_trip_together() {
    use crate::nets::intent::{INSPECT, SET};

    let mut session = schematic();
    let (mains, selv) = mains_and_selv(&mut session);
    let project = session.project().unwrap().id();
    let target = json!({"kind":"net_class","project":project,"class":mains});
    let intent = json!({"working_voltage":{"magnitude":{"value":"12.5","unit":"V"},"basis":"dc","reference":{"kind":"earth"}}});
    edit(&mut session, SET, json!({"version":1,"target":target,"intent":intent})).unwrap();
    let catalog = session.project().unwrap().net_classes();
    assert_eq!(catalog.format, PAIR_FORMAT);
    assert_eq!(catalog.get(mains).unwrap().clearance_to, Clearances::from([(selv, 6_000_000)]));

    edit(&mut session, UPDATE, json!({"class":mains,"name":"Mains","rules":{},"clearance_to":to(selv, 7_000_000)})).unwrap();
    let result = session.execute(INSPECT, &json!({"version":1,"target":target})).unwrap();
    assert_eq!(result["intent"]["working_voltage"], intent["working_voltage"]);
    assert_eq!(session.project().unwrap().resolve_class_clearance(&[mains], &[selv], None).unwrap().clearance_nm, 7_000_000);
    round_trip(&session);

    edit(&mut session, UPDATE, json!({"class":mains,"name":"Mains","rules":{},"clearance_to":{}})).unwrap();
    assert_eq!(session.project().unwrap().net_classes().format, FORMAT);
    let result = session.execute(INSPECT, &json!({"version":1,"target":target})).unwrap();
    assert_eq!(result["intent"]["working_voltage"], intent["working_voltage"]);
    round_trip(&session);
}

/// At the catalog limit, overlapping sets emit one contribution per matching directed entry.
#[test]
fn dense_overlapping_class_sets_keep_unique_ordered_clearance_provenance() {
    let session = schematic();
    let mut project = session.project().unwrap().clone();
    let ids: Vec<_> = (1..=MAX_CLASSES as u128).map(Uuid::from_u128).collect();
    let last = ids[MAX_CLASSES - 1];
    let definitions = ids
        .iter()
        .map(|&id| Definition {
            id,
            revision: 2,
            name: format!("Class {id}"),
            rules: Rules::new(),
            authored_intent: Default::default(),
            thermal: Default::default(),
            max_via_count: None,
            clearance_to: ids
                .iter()
                .copied()
                .filter(|&other| other != id)
                .map(|other| {
                    let spacing = match (id, other) {
                        pair if pair == (ids[0], ids[1]) => 9_000_000, // Both on the left; does not apply.
                        pair if pair == (ids[0], last) => 6_000_000,
                        _ => 200_000,
                    };
                    (other, spacing)
                })
                .collect(),
        })
        .collect();
    let catalog = Catalog { format: PAIR_FORMAT.into(), definitions };
    catalog.validate().unwrap();
    project.net_classes = Arc::new(catalog);
    let margin = MAX_CLASSES / 8;
    let (left, right) = (&ids[..MAX_CLASSES - margin], &ids[margin..]);
    let overlap = MAX_CLASSES - 2 * margin;
    let result = project.resolve_class_clearance(left, right, None).unwrap();
    assert_eq!(result.class_pairs.len(), 2 * left.len() * right.len() - overlap * overlap - overlap);
    assert!(result.class_pairs.windows(2).all(|pair| (pair[0].rule, pair[0].other) < (pair[1].rule, pair[1].other)));
    assert_eq!(result.clearance_nm, 6_000_000);
    assert!(result.class_pairs.contains(&ClassPairContribution { rule: ids[0], revision: 2, other: last, value_nm: 6_000_000 }));
    assert_eq!(result, project.resolve_class_clearance(right, left, None).unwrap());
}

/// Without entries, the only way to keep Mains 6 mm from SELV is a 6 mm Mains clearance, which
/// also forces 6 mm between two Mains nets. This uses only the existing resolver path.
#[test]
fn own_clearance_workaround_over_constrains_the_same_class() {
    let mut session = schematic();
    let mains = create(&mut session, "Mains", json!({"clearance_nm":6_000_000}));
    let selv = create(&mut session, "SELV", json!({"clearance_nm":200_000}));
    let project = session.project().unwrap();
    assert_eq!(project.resolve_class_clearance(&[mains], &[selv], None).unwrap().clearance_nm, 6_000_000);
    assert_eq!(project.resolve_class_clearance(&[mains], &[mains], None).unwrap().clearance_nm, 6_000_000);
    assert_eq!(project.net_classes().format, FORMAT);
}

/// An entry below either class's own clearance never weakens the pair.
#[test]
fn class_to_class_clearance_never_weakens_own_clearances() {
    let mut session = schematic();
    let quiet = create(&mut session, "Quiet", json!({"clearance_nm":100_000}));
    let high = create(&mut session, "High voltage", json!({"clearance_nm":2_000_000}));
    edit(&mut session, UPDATE, json!({"class":quiet,"name":"Quiet","rules":{"clearance_nm":100_000},"clearance_to":to(high, 1_000_000)})).unwrap();
    edit(&mut session, crate::board::identity::CREATE_BOARD, json!({"name":"Board"})).unwrap();
    let board = session.project().unwrap().board_target().unwrap();
    let values = crate::board::rules::Values { clearance_nm: 3_000_000, ..Default::default() };
    edit(&mut session, crate::SET_RULES, json!({"board":board.board,"rules":values})).unwrap();
    let project = session.project().unwrap();
    let pair = project.resolve_class_clearance(&[quiet], &[high], None).unwrap();
    assert_eq!(pair.clearance_nm, 2_000_000);
    assert_eq!(pair.class_pairs.len(), 1);
    assert_eq!(project.resolve_class_clearance(&[high], &[quiet], Some(board)).unwrap().clearance_nm, 3_000_000);
}

/// Entries must name another existing class; omission on update keeps them and {} clears them.
#[test]
fn class_to_class_edits_validate_references_and_keep_history() {
    let mut session = schematic();
    let (mains, selv) = mains_and_selv(&mut session);
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    for entries in [
        json!(to(Uuid::from_u128(77), 1_000_000)),
        json!(to(mains, 1_000_000)),
        json!(to(Uuid::nil(), 1_000_000)),
        json!(to(selv, -1)),
        to("not-a-uuid", 1),
        json!([selv]),
    ] {
        let params = json!({"class":mains,"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":entries});
        assert!(edit(&mut session, UPDATE, params).is_err());
    }
    assert!(edit(&mut session, CREATE, json!({"name":"Other","rules":{},"clearance_to":to(Uuid::from_u128(5), 1)})).is_err());
    let unchanged = json!({"class":mains,"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":to(selv, 6_000_000)});
    edit(&mut session, UPDATE, unchanged).unwrap();
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    edit(&mut session, UPDATE, json!({"class":mains,"name":"Mains power","rules":{"clearance_nm":1_500_000}})).unwrap();
    let kept = session.project().unwrap().net_classes().get(mains).unwrap().clone();
    assert_eq!(kept.clearance_to, Clearances::from([(selv, 6_000_000)]));
    assert_eq!(kept.revision, 3);
    edit(&mut session, UPDATE, json!({"class":mains,"name":"Mains power","rules":{"clearance_nm":1_500_000},"clearance_to":{}})).unwrap();
    let catalog = session.project().unwrap().net_classes().clone();
    assert!(catalog.get(mains).unwrap().clearance_to.is_empty());
    assert_eq!(catalog.format, FORMAT);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().net_classes().get(mains).unwrap(), &kept);
    assert_eq!(session.project().unwrap().net_classes().format, PAIR_FORMAT);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().net_classes(), &catalog);
}

/// Distinct or non-canonical JSON spellings of an other-class UUID must abort both edits
/// atomically without changing revision or snapshot.
#[test]
fn class_to_class_edits_refuse_uuid_aliases_atomically() {
    let mut session = schematic();
    let (mains, selv) = mains_and_selv(&mut session);
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    let lower = selv.to_string();
    let upper = lower.to_uppercase();
    let simple = selv.simple().to_string();
    let braced = format!("{{{lower}}}");
    let urn = format!("urn:uuid:{lower}");
    let trailing_newline = format!("{lower}\n");
    assert_ne!(lower, upper);
    for invalid in [
        entries_of(&[(&lower, json!(2_000_000)), (&simple, json!(3_000_000))]),
        entries_of(&[(&lower, json!(2_000_000)), (&upper, json!(3_000_000))]),
        entry(&upper, json!(2_000_000)),
        entry(&simple, json!(2_000_000)),
        entry(&braced, json!(2_000_000)),
        entry(&urn, json!(2_000_000)),
        entry(&trailing_newline, json!(2_000_000)),
    ] {
        assert!(
            parse_clearances(&invalid).unwrap_err().to_string().contains("non-nil lowercase hyphenated UUIDs"),
            "parse_clearances should reject non-canonical spelling {invalid}"
        );
        for (command, params) in [
            (CREATE, json!({"name":"New class","rules":{},"clearance_to":invalid.clone()})),
            (UPDATE, json!({"class":mains,"name":"Changed Mains","rules":{},"clearance_to":invalid.clone()})),
        ] {
            assert!(matches!(edit(&mut session, command, params), Err(CommandError::InvalidParams(_))));
            assert_eq!(session.revision(), revision);
            assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        }
    }
}

/// A class named by another class's entry cannot be removed, even with a rebind.
#[test]
fn removing_a_class_named_by_a_class_to_class_entry_is_refused() {
    let mut session = schematic();
    let (mains, selv) = mains_and_selv(&mut session);
    let other = create(&mut session, "Other", json!({}));
    let snapshot = session.snapshot().unwrap();
    let error = edit(&mut session, REMOVE, json!({"class":selv})).unwrap_err();
    assert!(error.to_string().contains(&mains.to_string()), "{error}");
    assert!(edit(&mut session, REMOVE, json!({"class":selv,"rebind":other})).is_err());
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    // The holder itself can go; its entries go with it and the catalog returns to the old format.
    edit(&mut session, REMOVE, json!({"class":mains})).unwrap();
    assert_eq!(session.project().unwrap().net_classes().format, FORMAT);
    edit(&mut session, REMOVE, json!({"class":selv})).unwrap();
}

/// The new catalog format is written only when an entry exists. A reader that knows only the
/// old format refuses it, entries cannot hide under the old format, and bad entries are refused.
#[test]
fn class_to_class_format_is_lazy_and_refused_where_it_does_not_match() {
    let mut session = schematic();
    let mains = create(&mut session, "Mains", json!({"clearance_nm":1_500_000}));
    let selv = create(&mut session, "SELV", json!({"clearance_nm":200_000}));
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let plain: Value = serde_json::from_slice(&before[ENTRY_POINT]).unwrap();
    assert_eq!(plain["net_classes"]["format"], FORMAT);
    assert!(!String::from_utf8(before[ENTRY_POINT].clone()).unwrap().contains("clearance_to"));
    edit(&mut session, UPDATE, json!({"class":mains,"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":to(selv, 6_000_000)})).unwrap();
    let documents = encode_documents(session.snapshot().unwrap()).unwrap();
    for (path, bytes) in &before {
        if path != ENTRY_POINT {
            assert_eq!(bytes, &documents[path]);
        }
    }
    let entry: Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
    assert_eq!(entry["format"], plain["format"]);
    assert_eq!(entry["net_classes"]["format"], PAIR_FORMAT);
    assert_ne!(PAIR_FORMAT, FORMAT);
    round_trip(&session);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    let good = entry["net_classes"].clone();
    let holder = good["definitions"].as_array().unwrap().iter().position(|class| class["id"] == json!(mains)).unwrap();
    let mut catalogs = Vec::new();
    // An old reader checks for the old format; entries cannot be relabelled to pass it.
    let mut relabelled = good.clone();
    relabelled["format"] = json!(FORMAT);
    catalogs.push(relabelled);
    for entries in [json!({}), json!(to(mains, 6_000_000)), json!(to(Uuid::from_u128(77), 6_000_000)), json!(to(selv, -1)), Value::Null] {
        let mut catalog = good.clone();
        catalog["definitions"][holder]["clearance_to"] = entries;
        catalogs.push(catalog);
    }
    let mut stripped = good.clone();
    stripped["definitions"][holder].as_object_mut().unwrap().remove("clearance_to");
    catalogs.push(stripped);
    for catalog in catalogs {
        let mut value = entry.clone();
        value["net_classes"] = catalog;
        let mut bad = documents.clone();
        bad.insert(ENTRY_POINT.into(), serde_json::to_vec(&value).unwrap());
        assert!(decode_documents(&bad).is_err(), "{value}");
    }
    let raw = String::from_utf8(documents[ENTRY_POINT].clone()).unwrap();
    let key = format!("\"{selv}\":6000000");
    let repeated = raw.replace(&key, &format!("{key},{key}"));
    assert_ne!(raw, repeated);
    let mut bad = documents.clone();
    bad.insert(ENTRY_POINT.into(), repeated.into_bytes());
    assert!(decode_documents(&bad).is_err());
}

/// Published `clearance_to` schema and runtime parameter validation agree on canonical UUID keys,
/// Draft 2020-12 integer-valued numbers, and bounds before project/catalog lookups run.
/// `scripts/test_net_classes_schema.py` evaluates the same cases with `Draft202012Validator` and
/// ECMA-262 `RegExp` directly against `docs/schemas/command-contracts.json`.
#[test]
fn clearance_to_schema_and_runtime_agree_on_keys_and_bounds() {
    let (min, max) = Property::ClearanceNm.range();
    assert_eq!((min, max), (0, 987_300_000));
    let mut expected_key_schema = crate::non_nil_uuid_schema();
    expected_key_schema["pattern"] = json!(commands::CLASS_ID_PATTERN);

    for command_id in [CREATE, UPDATE] {
        let described = crate::catalog().iter().find(|command| command.id == command_id).unwrap().to_json();
        let schema = &described["params"]["properties"]["clearance_to"];
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["maxProperties"], MAX_CLASSES - 1);
        assert_eq!(schema["propertyNames"], expected_key_schema);
        assert_eq!(schema["additionalProperties"]["type"], "integer");
        assert_eq!(schema["additionalProperties"]["minimum"], min);
        assert_eq!(schema["additionalProperties"]["maximum"], max);
    }

    // Evaluate the exact published Draft 2020-12 `propertyNames` pattern + `not.const` and
    // `additionalProperties` integer rules (where JSON Schema `integer` accepts zero-fraction
    // decimals like `6000000.0` and rejects fractional numbers and non-numbers).
    let canonical_non_nil_uuid = |key: &str| {
        let bytes = key.as_bytes();
        bytes.len() == 36
            && bytes.iter().enumerate().all(|(index, byte)| match index {
                8 | 13 | 18 | 23 => *byte == b'-',
                _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
            })
            && key != Uuid::nil().to_string()
    };
    let schema_integer_in_range = |value: &Value| {
        if let Some(n) = value.as_i64() {
            (min..=max).contains(&n)
        } else if let Some(n) = value.as_f64() {
            n.is_finite() && n.fract() == 0.0 && n >= min as f64 && n <= max as f64
        } else {
            false
        }
    };
    let schema_accepts = |entries: &Value| {
        let Some(map) = entries.as_object() else {
            return false;
        };
        map.len() < MAX_CLASSES && map.iter().all(|(key, value)| canonical_non_nil_uuid(key) && schema_integer_in_range(value))
    };

    let valid_id = Uuid::parse_str("01234567-89ab-4cde-8fab-0123456789ab").unwrap();
    let lower = valid_id.to_string();
    let upper = lower.to_uppercase();
    let mixed = "01234567-89Ab-4cde-8fab-0123456789ab";
    let simple = valid_id.simple().to_string();
    let braced = format!("{{{lower}}}");
    let urn = format!("urn:uuid:{lower}");
    let trailing_newline = format!("{lower}\n");

    for (accepted, expected_value) in [
        (json!({}), None),
        (to(valid_id, min), Some(min)),
        (entry(&lower, json!(0.0)), Some(0)),
        (entry(&lower, json!(-0.0)), Some(0)),
        (entry(&lower, json!(6_000_000.0)), Some(6_000_000)),
        (to(valid_id, max), Some(max)),
        (entry(&lower, json!(max as f64)), Some(max)),
    ] {
        assert!(schema_accepts(&accepted), "schema should accept {accepted}");
        let parsed = parse_clearances(&accepted).unwrap();
        if let Some(expected) = expected_value {
            assert_eq!(parsed, Clearances::from([(valid_id, expected)]));
        } else {
            assert!(parsed.is_empty());
        }
    }

    let overflow: serde_json::Map<String, Value> =
        (1..=MAX_CLASSES).map(|index| (Uuid::from_u128(index as u128).to_string(), json!(1_000))).collect();
    assert_eq!(overflow.len(), MAX_CLASSES);

    let rejected_cases = [
        to("not-a-uuid", 1),
        to(Uuid::nil(), 1),
        entry(&upper, json!(6_000_000)),
        entry(mixed, json!(6_000_000)),
        entries_of(&[(&lower, json!(6_000_000)), (&upper, json!(7_000_000))]),
        entry(&simple, json!(6_000_000)),
        entry(&braced, json!(6_000_000)),
        entry(&urn, json!(6_000_000)),
        entry(&trailing_newline, json!(6_000_000)),
        to(valid_id, -1),
        entry(&lower, json!(-1.0)),
        to(valid_id, max + 1),
        entry(&lower, json!((max + 1) as f64)),
        entry(&lower, json!(6_000_000.5)),
        entry(&lower, json!(1.5)),
        entry(&lower, json!(true)),
        entry(&lower, json!(false)),
        entry(&lower, json!("100")),
        Value::Object(overflow),
        Value::Null,
        json!([]),
    ];
    for rejected in &rejected_cases {
        assert!(!schema_accepts(rejected), "schema should reject {rejected}");
        assert!(matches!(parse_clearances(rejected), Err(CommandError::InvalidParams(_))), "runtime should reject {rejected}");
    }

    // With no project open, `check_params` must still refuse malformed/out-of-range `clearance_to`
    // as InvalidParams rather than falling through to Unavailable.
    let mut empty = Session::default();
    let unknown_class = Uuid::from_u128(99);
    for rejected in &rejected_cases {
        assert!(
            matches!(
                empty.apply(CREATE, &json!({"expected_revision":0,"name":"Mains","rules":{},"clearance_to":rejected})),
                Err(CommandError::InvalidParams(_))
            ),
            "no-project CREATE should return InvalidParams for {rejected}"
        );
        assert!(
            matches!(
                empty.apply(UPDATE, &json!({"expected_revision":0,"class":unknown_class,"name":"Mains","rules":{},"clearance_to":rejected})),
                Err(CommandError::InvalidParams(_))
            ),
            "no-project UPDATE should return InvalidParams for {rejected}"
        );
    }

    // With an open project and an unknown target class on UPDATE, parameter validation must still
    // report InvalidParams (not NotFound) and leave revision and snapshot untouched.
    let mut session = schematic();
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    for rejected in &rejected_cases {
        assert!(
            matches!(
                edit(&mut session, UPDATE, json!({"class":unknown_class,"name":"Mains","rules":{},"clearance_to":rejected})),
                Err(CommandError::InvalidParams(_))
            ),
            "unknown-class UPDATE should return InvalidParams for {rejected}"
        );
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    }

    // Command CREATE and UPDATE accept integer-valued JSON numbers like `6000000.0` and store the
    // exact integer nanometres, while saved native `project.json` keeps strict integer syntax.
    let selv = create(&mut session, "SELV", json!({"clearance_nm":200_000}));
    let before: BTreeSet<_> = session.project().unwrap().net_classes().definitions.iter().map(|class| class.id).collect();
    edit(&mut session, CREATE, json!({"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":entry(selv, json!(6_000_000.0))})).unwrap();
    let mains = session.project().unwrap().net_classes().definitions.iter().find(|class| !before.contains(&class.id)).unwrap().id;
    assert_eq!(session.project().unwrap().net_classes().get(mains).unwrap().clearance_to, Clearances::from([(selv, 6_000_000)]));
    let after_create = session.revision();
    edit(&mut session, UPDATE, json!({"class":mains,"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":to(selv, 6_000_000)})).unwrap();
    assert_eq!(session.revision(), after_create, "repeating the same integer clearance is a no-op");
    edit(
        &mut session,
        UPDATE,
        json!({"class":mains,"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":entry(selv, json!(7_000_000.0))}),
    )
    .unwrap();
    assert_eq!(session.project().unwrap().net_classes().get(mains).unwrap().clearance_to, Clearances::from([(selv, 7_000_000)]));
    round_trip(&session);

    let documents = encode_documents(session.snapshot().unwrap()).unwrap();
    let raw = String::from_utf8(documents[ENTRY_POINT].clone()).unwrap();
    let exact_entry = format!("\"{selv}\":7000000");
    assert!(raw.contains(&exact_entry));
    let mut decimal_saved = documents.clone();
    decimal_saved.insert(ENTRY_POINT.into(), raw.replace(&exact_entry, &format!("\"{selv}\":7000000.0")).into_bytes());
    assert!(decode_documents(&decimal_saved).is_err(), "saved native project.json must refuse decimal clearance syntax");
}

/// Creating a class directly with `clearance_to` sets `PAIR_FORMAT`, resolves symmetrically,
/// survives native round-trip, and unwinds cleanly on Undo/Redo.
#[test]
fn create_with_clearance_to_sets_pair_format_resolves_and_round_trips() {
    let mut session = schematic();
    let selv = create(&mut session, "SELV", json!({"clearance_nm":200_000}));
    assert_eq!(session.project().unwrap().net_classes().format, FORMAT);

    let before: BTreeSet<_> = session.project().unwrap().net_classes().definitions.iter().map(|class| class.id).collect();
    edit(&mut session, CREATE, json!({"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":to(selv, 6_000_000)})).unwrap();
    let mains = session.project().unwrap().net_classes().definitions.iter().find(|class| !before.contains(&class.id)).unwrap().clone();
    assert_eq!(mains.revision, 1);
    assert_eq!(mains.clearance_to, Clearances::from([(selv, 6_000_000)]));

    let project = session.project().unwrap();
    assert_eq!(project.net_classes().format, PAIR_FORMAT);
    let pair = project.resolve_class_clearance(&[mains.id], &[selv], None).unwrap();
    assert_eq!(pair.clearance_nm, 6_000_000);
    assert_eq!(pair.class_pairs, vec![ClassPairContribution { rule: mains.id, revision: 1, other: selv, value_nm: 6_000_000 }]);
    assert_eq!(pair, project.resolve_class_clearance(&[selv], &[mains.id], None).unwrap());
    round_trip(&session);

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().net_classes().format, FORMAT);
    assert!(session.project().unwrap().net_classes().get(mains.id).is_none());
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().net_classes().format, PAIR_FORMAT);
    assert_eq!(session.project().unwrap().net_classes().get(mains.id), Some(&mains));
}

/// Exact clearance bounds `0` and `987_300_000` are accepted; `-1` and `987_300_001` are refused
/// on both CREATE and UPDATE without changing revision, snapshot pointer, or Undo history.
#[test]
fn class_to_class_clearance_boundaries_accept_limits_and_preserve_history_on_refusal() {
    let mut session = schematic();
    let mains = create(&mut session, "Mains", json!({"clearance_nm":1_500_000}));
    let selv = create(&mut session, "SELV", json!({"clearance_nm":200_000}));

    // Lower boundary 0 is valid, sets PAIR_FORMAT, preserves provenance, and never weakens own clearance.
    edit(&mut session, UPDATE, json!({"class":mains,"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":to(selv, 0)})).unwrap();
    let at_zero = session.project().unwrap().net_classes().clone();
    assert_eq!(at_zero.format, PAIR_FORMAT);
    assert_eq!(at_zero.get(mains).unwrap().clearance_to, Clearances::from([(selv, 0)]));
    let zero_pair = session.project().unwrap().resolve_class_clearance(&[mains], &[selv], None).unwrap();
    assert_eq!(zero_pair.clearance_nm, 1_500_000);
    assert_eq!(zero_pair.class_pairs, vec![ClassPairContribution { rule: mains, revision: 2, other: selv, value_nm: 0 }]);
    round_trip(&session);

    // Upper boundary 987_300_000 is valid and tightens the pair to the maximum supported clearance.
    let max_clearance = 987_300_000;
    assert_eq!(Property::ClearanceNm.range(), (0, max_clearance));
    edit(&mut session, UPDATE, json!({"class":mains,"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":to(selv, max_clearance)}))
        .unwrap();
    let at_max = session.project().unwrap().net_classes().clone();
    assert_eq!(at_max.get(mains).unwrap().clearance_to, Clearances::from([(selv, max_clearance)]));
    assert_eq!(session.project().unwrap().resolve_class_clearance(&[mains], &[selv], None).unwrap().clearance_nm, max_clearance);
    round_trip(&session);

    // Out-of-range values (-1 and 987_300_001) are refused atomically on both CREATE and UPDATE.
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    for bad_value in [-1_i64, max_clearance + 1] {
        assert!(matches!(
            edit(&mut session, CREATE, json!({"name":"Extra","rules":{},"clearance_to":to(selv, bad_value)})),
            Err(CommandError::InvalidParams(_))
        ));
        assert!(matches!(
            edit(&mut session, UPDATE, json!({"class":mains,"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":to(selv, bad_value)})),
            Err(CommandError::InvalidParams(_))
        ));
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    }

    // Undo/Redo history is untouched by the refusals and steps directly between max and 0.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().net_classes(), &at_zero);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().net_classes(), &at_max);
}

/// A class creation or update that would push `project.json` past the native 16 MiB document
/// limit is refused before publication through both `execute` and `apply`. Snapshot, revision,
/// Undo/Redo history, and saved bytes remain unchanged.
#[test]
fn class_to_class_edits_refuse_native_project_overflow_without_publishing() {
    use crate::{persistence::MAX_DOCUMENT_BYTES, schematic::fields::Field};

    let mut session = schematic();
    let mains = create(&mut session, "Mains", json!({"clearance_nm":1_500_000}));
    let selv = create(&mut session, "SELV", json!({"clearance_nm":200_000}));
    for index in 0..140 {
        let position = json!({"definition":"resistor","x_nm":(index % 16) * 10 * crate::schematic::GRID_NM,
            "y_nm":(index / 16) * 10 * crate::schematic::GRID_NM,"expected_revision":session.revision()});
        session.apply(crate::PLACE_SYMBOL, &position).unwrap();
    }
    let mut project = crate::Project::clone(session.project().unwrap());
    for part in Arc::make_mut(&mut project.components).values_mut() {
        for index in 1..=64 {
            part.metadata.fields.insert(Uuid::from_u128(index).to_string(), Field { name: format!("Padding {index}"), value: String::new() });
        }
    }
    session.change(project).unwrap();
    let mut project = crate::Project::clone(session.project().unwrap());
    let baseline = encode_documents(Arc::new(project.clone())).unwrap()[ENTRY_POINT].len();
    let mut remaining = MAX_DOCUMENT_BYTES - 1 - baseline;
    // ASCII padding grows the canonical entry point by precisely one byte per character.
    for part in Arc::make_mut(&mut project.components).values_mut() {
        for field in part.metadata.fields.values_mut() {
            let count = remaining.min(2048);
            field.value = "x".repeat(count);
            remaining -= count;
        }
    }
    assert_eq!(remaining, 0);
    let saved = encode_documents(Arc::new(project)).unwrap();
    assert_eq!(saved[ENTRY_POINT].len(), MAX_DOCUMENT_BYTES - 1);
    session.open_snapshot(decode_documents(&saved).unwrap());
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let requests = [
        (CREATE, json!({"name":"Isolation","rules":{"clearance_nm":1_500_000},"clearance_to":to(selv, 6_000_000),"expected_revision":revision})),
        (
            UPDATE,
            json!({"class":mains,"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":to(selv, 6_000_000),"expected_revision":revision}),
        ),
    ];
    for (command, request) in requests {
        for execute in [true, false] {
            let error = if execute { session.execute(command, &request).unwrap_err() } else { session.apply(command, &request).unwrap_err() };
            assert!(matches!(&error, CommandError::InvalidParams(reason) if reason.contains("encoded document exceeds its size limit")), "{error:?}");
            assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &before));
            assert_eq!(session.revision(), revision);
            assert_eq!((session.undo.len(), session.redo.len()), history);
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
        }
    }
    // Removing an unreferenced class shrinks project.json and still succeeds at the boundary.
    edit(&mut session, REMOVE, json!({"class":mains})).unwrap();
    assert!(encode_documents(session.snapshot().unwrap()).unwrap()[ENTRY_POINT].len() < MAX_DOCUMENT_BYTES - 1);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
}
