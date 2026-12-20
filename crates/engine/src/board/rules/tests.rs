use super::*;
use crate::{
    board::track::tests::routed_fixture,
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
};

/// Exercise the same explicit board target and revision that GUI/MCP submit.
fn set(session: &mut Session, values: Value) -> Result<u64, CommandError> {
    let board = session.project().unwrap().board_target().unwrap().board;
    session.apply(SET_RULES, &json!({"board":board,"expected_revision":session.revision(),"rules":values}))
}

/// Shared rule changes preserve geometry, record identity and atomic history.
#[test]
fn board_rules_are_addressed_atomic_and_undoable() {
    let mut session = routed_fixture();
    let original = session.snapshot().unwrap();
    let values = Values { clearance_nm: 400_000, preferred_track_width_nm: 400_000, ..Values::default() };
    set(&mut session, json!(values)).unwrap();
    let saved = session.snapshot().unwrap();
    assert_eq!(original.board.tracks, saved.board.tracks);
    let id = saved.board.rules.as_ref().unwrap().id;
    let rev = session.revision();
    set(&mut session, json!(values)).unwrap();
    assert_eq!(session.revision(), rev);
    for bad in [
        json!({"preferred_track_width_nm":1}),
        json!(Values { min_via_drill_nm: 900_000, ..values }),
        json!(Values { min_track_width_nm: 500_000, ..values }),
    ] {
        assert!(set(&mut session, bad).is_err());
        assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));
    }
    let mut params = json!({"rules":values,"expected_revision":rev});
    assert!(session.apply(SET_RULES, &params).is_err());
    params["board"] = json!(Uuid::nil());
    assert!(session.apply(SET_RULES, &params).is_err());
    params["board"] = json!(saved.board_target().unwrap().board);
    params["expected_revision"] = json!(rev - 1);
    assert!(session.apply(SET_RULES, &params).is_err());
    set(&mut session, json!(Values { clearance_nm: 500_000, ..values })).unwrap();
    assert_eq!(session.project().unwrap().board.rules.as_ref().unwrap().id, id);
    session.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&saved, &session.snapshot().unwrap());
    set(&mut session, Value::Null).unwrap();
    crate::assert_same_content(&original, &session.snapshot().unwrap());
}

/// Authored rules keep the current header, including on boards with copper locks.
#[test]
fn rules_format_round_trips_and_reset_restores_previous_bytes() {
    let mut session = routed_fixture();
    let original = encode_documents(session.snapshot().unwrap()).unwrap();
    set(&mut session, json!(Values::default())).unwrap();
    let documents = encode_documents(session.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&documents);
    let text = String::from_utf8(documents[&path].clone()).unwrap();
    assert!(text.contains(crate::persistence::CURRENT_BOARD_FORMAT));
    assert_eq!(documents, encode_documents(decode_documents(&documents).unwrap()).unwrap());
    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    assert_eq!(packed, encode_packed(decode_packed(&packed).unwrap().project).unwrap());
    for old in ["pcbcraft-board/13", "pcbcraft-board/18"] {
        let mut bad = documents.clone();
        bad.insert(path.clone(), text.replace(crate::persistence::CURRENT_BOARD_FORMAT, old).into_bytes());
        assert!(decode_documents(&bad).is_err());
    }
    set(&mut session, Value::Null).unwrap();
    assert_eq!(original, encode_documents(session.snapshot().unwrap()).unwrap());
}

/// Malformed saved intent is refused before adoption rather than repaired by defaults.
#[test]
fn malformed_rules_never_adopt_and_old_boards_keep_their_encoding() {
    let mut session = routed_fixture();
    set(&mut session, json!(Values::default())).unwrap();
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&docs);
    let value: Value = serde_json::from_slice(&docs[&path]).unwrap();
    for rules in [
        Value::Null,
        json!({}),
        json!({"format":"pcbcraft-rules/2","id":Uuid::from_u128(7),"values":Values::default()}),
        json!({"format":"pcbcraft-rules/1","id":Uuid::nil(),"values":Values::default()}),
        json!({"format":"pcbcraft-rules/1","id":Uuid::from_u128(7),"values":Values{preferred_via_drill_nm:800_000,..Values::default()}}),
    ] {
        let mut bad = docs.clone();
        let mut changed = value.clone();
        changed["rules"] = rules;
        bad.insert(path.clone(), serde_json::to_vec(&changed).unwrap());
        assert!(decode_documents(&bad).is_err());
    }
    let mut missing = value.clone();
    missing["format"] = json!("pcbcraft-board/19");
    missing.as_object_mut().unwrap().remove("rules");
    let mut bad = docs.clone();
    bad.insert(path, serde_json::to_vec(&missing).unwrap());
    assert!(decode_documents(&bad).is_err());
    for values in [
        Values { max_via_diameter_nm: 500_000, min_via_diameter_nm: 700_000, ..Default::default() },
        Values { max_via_drill_nm: 40_000, ..Default::default() },
        Values { min_annular_ring_nm: i64::MAX, ..Default::default() },
        Values { preferred_track_width_nm: i64::MIN, ..Default::default() },
    ] {
        assert!(set(&mut session, json!(values)).is_err());
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), docs);
    }
}

/// Requests may tighten saved bounds, never weaken them; geometry queries share provenance.
#[test]
fn drc_and_queries_resolve_saved_limits_and_invalidate_authority() {
    let mut session = routed_fixture();
    set(&mut session, json!(Values::default())).unwrap();
    let board = session.project().unwrap().board_target().unwrap();
    let report = session.check_design(&json!({"board":board.board})).unwrap();
    assert_eq!(report["rules"]["clearance_nm"], 200_000);
    assert_eq!(report["sources"]["clearance_nm"]["kind"], "board");
    let query = session.clearance_query_with_rules(board, &json!({})).unwrap();
    assert_eq!(query.authority().rules().values.clearance_nm, 200_000);
    assert!(session.clearance_query(board, 0).is_err());
    assert!(session.check_design(&json!({"board":board.board,"clearance_nm":0})).is_err());
    let tightened = session.check_design(&json!({"board":board.board,"clearance_nm":500_000})).unwrap();
    assert_eq!(tightened["sources"]["clearance_nm"]["kind"], "request");
    set(&mut session, json!(Values { clearance_nm: 300_000, ..Values::default() })).unwrap();
    assert!(!query.authority().is_current(&session));
    set(&mut session, Value::Null).unwrap();
    assert!(session.check_design(&json!({"board":board.board,"clearance_nm":0})).is_ok());
}

/// Legacy diagnostic thresholds remain accepted throughout the old coordinate range even when
/// they describe impossible routing dimensions; saved/default routing intent stays feasible.
#[test]
fn legacy_diagnostic_thresholds_do_not_require_a_feasible_routing_configuration() {
    let mut session = routed_fixture();
    let target = session.project().unwrap().board_target().unwrap();
    let before = session.snapshot().unwrap();
    let report = session.check_design(&json!({"board":target.board,"min_annular_ring_nm":5_000_000,"min_track_width_nm":20_000_000})).unwrap();
    assert_eq!(report["rules"]["min_annular_ring_nm"], 5_000_000);
    assert_eq!(report["rules"]["min_track_width_nm"], 20_000_000);
    assert_eq!(report["sources"]["min_annular_ring_nm"]["kind"], "request");
    assert!(session.clearance_query_with_rules(target, &json!({"min_annular_ring_nm":5_000_000})).is_ok());
    for n in [-1, crate::schematic::MAX_CENTER_NM + 1] {
        assert!(session.check_design(&json!({"min_annular_ring_nm":n})).is_err());
    }
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert!(set(&mut session, json!(Values { min_annular_ring_nm: 5_000_000, ..Default::default() })).is_err());
    set(&mut session, json!(Values::default())).unwrap();
    assert!(session.check_design(&json!({"min_annular_ring_nm":5_000_000})).is_err());
    assert!(session.clearance_query_with_rules(target, &json!({"min_annular_ring_nm":5_000_000})).is_err());
}

/// Request-local drill and slot limits keep the saved ranges and order on a board without
/// authored rules, through the resolver, the design check, clearance queries and the command,
/// while the legacy copper thresholds beside them still skip the routing feasibility check.
#[test]
fn request_hole_limits_keep_saved_bounds_without_authored_rules() {
    let mut session = routed_fixture();
    let target = session.project().unwrap().board_target().unwrap();
    assert!(session.project().unwrap().board_view(target).unwrap().authored_rules().is_none());
    let before = session.snapshot().unwrap();
    let limit = |pairs: &[(&str, i64)]| {
        let mut params = json!({});
        for (name, value) in pairs {
            params[*name] = json!(value);
        }
        params
    };
    let mut refused = Vec::new();
    for name in HOLE_DRILL_LIMIT_FIELDS {
        let below = if name.starts_with("min_") { -1 } else { 0 };
        refused.push(limit(&[(*name, below)]));
        refused.push(limit(&[(*name, MAX_HOLE_DRILL_NM + 1)]));
    }
    let (pairs, rest) = HOLE_DRILL_LIMIT_FIELDS.as_chunks::<2>();
    assert!(rest.is_empty());
    for &[min, max] in pairs {
        assert!(min.starts_with("min_") && max.starts_with("max_") && min[4..] == max[4..], "{min} {max}");
        refused.push(limit(&[(min, 600_000), (max, 500_000)]));
    }
    assert_eq!(refused.len(), 20);
    let view = session.project().unwrap().board_view(target).unwrap();
    let Err(CommandError::InvalidParams(message)) = view.resolve_rules(&json!({"max_non_plated_drill_nm":0})) else { panic!() };
    assert!(message.contains("Maximum non-plated hole drill"), "{message}");
    let Err(CommandError::InvalidParams(message)) =
        view.resolve_rules(&json!({"min_plated_slot_width_nm":600_000,"max_plated_slot_width_nm":500_000}))
    else {
        panic!()
    };
    assert!(message.contains("Maximum plated slot width must be at least"), "{message}");
    for params in &refused {
        assert!(view.resolve_rules(params).is_err(), "{params}");
        assert!(session.clearance_query_with_rules(target, params).is_err(), "{params}");
        assert!(session.check_design(params).is_err(), "{params}");
    }
    for mut params in refused {
        params["board"] = json!(target.board);
        assert!(session.execute(crate::CHECK_DESIGN, &params).is_err(), "{params}");
    }

    // Limits at their bounds, an equal pair, and a hole limit beside an infeasible legacy
    // copper threshold resolve as given.
    let view = session.project().unwrap().board_view(target).unwrap();
    for name in HOLE_DRILL_LIMIT_FIELDS {
        let lowest = if name.starts_with("min_") { 0 } else { 1 };
        for n in [lowest, MAX_HOLE_DRILL_NM] {
            let resolved = view.resolve_rules(&limit(&[(*name, n)])).unwrap();
            let field = Field::ALL.into_iter().find(|field| field.as_str() == *name).unwrap();
            assert_eq!(field.value(&resolved.values), n, "{name}");
            assert_eq!(resolved.sources[*name], Source::Request);
        }
    }
    let equal = view.resolve_rules(&limit(&[("min_non_plated_drill_nm", 500_000), ("max_non_plated_drill_nm", 500_000)])).unwrap();
    assert_eq!((equal.values.min_non_plated_drill_nm, equal.values.max_non_plated_drill_nm), (500_000, 500_000));
    let report = session
        .check_design(&json!({"board":target.board,"min_annular_ring_nm":5_000_000,"min_plated_drill_nm":300_000,"max_plated_drill_nm":5_000_000}))
        .unwrap();
    assert_eq!(report["rules"]["min_annular_ring_nm"], 5_000_000);
    assert_eq!(report["rules"]["max_plated_drill_nm"], 5_000_000);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Direct query callers receive strict validation rather than a silently substituted default
/// for a misspelled key, preference field or non-object payload.
#[test]
fn direct_rule_queries_refuse_unknown_fields_and_invalid_payloads() {
    let session = routed_fixture();
    let target = session.project().unwrap().board_target().unwrap();
    let before = session.inspect();
    for params in [json!({"clearence_nm":500_000}), json!({"preferred_track_width_nm":400_000}), Value::Null, json!([]), json!("clearance_nm")] {
        assert!(session.clearance_query_with_rules(target, &params).is_err(), "{params}");
        assert_eq!(session.inspect(), before);
    }
    assert!(session.check_design(&json!({"board":target.board,"clearence_nm":500_000})).is_err());
    assert!(session.check_design(&Value::Null).is_ok(), "legacy empty check parameters remain supported");
}

/// Invalid bounds and dimensions identify the field and relationship the author can correct.
#[test]
fn rule_validation_errors_identify_the_invalid_field() {
    for (values, field) in [
        (Values { min_track_width_nm: track::MAX_WIDTH_NM + 1, ..Default::default() }, "Minimum track width"),
        (Values { min_via_drill_nm: 500_000, max_via_drill_nm: 300_000, ..Default::default() }, "Maximum via drill"),
        (Values { min_via_diameter_nm: 800_000, max_via_diameter_nm: 600_000, ..Default::default() }, "Maximum via diameter"),
        (Values { max_via_diameter_nm: 200_000, ..Default::default() }, "annular ring"),
        (Values { preferred_track_width_nm: 50_000, ..Default::default() }, "Preferred track width"),
        (Values { preferred_via_drill_nm: 700_000, ..Default::default() }, "Preferred via drill"),
    ] {
        assert!(values.validate().unwrap_err().contains(field), "{field}");
    }
}

/// GUI and MCP can omit upcoming dimensions; explicit copper remains authored and DRC checks
/// it against the saved limits rather than silently resizing it when the limits change.
#[test]
fn routing_preferences_and_via_diagnostics_share_the_saved_values() {
    use crate::board::{
        drc::CHECK_DESIGN,
        track::{ADD_TRACKS, ADD_VIA, SET_COPPER_LOCKED},
    };
    let mut session = routed_fixture();
    let board = session.project().unwrap().board_target().unwrap();
    let layers = crate::board::track::tests::copper_layers(&session);
    let values =
        Values { preferred_track_width_nm: 400_000, preferred_via_diameter_nm: 900_000, preferred_via_drill_nm: 400_000, ..Values::default() };
    set(&mut session, json!(values)).unwrap();
    let execute = |session: &mut Session, id, mut params: Value| {
        params["board"] = json!(board.board);
        params["expected_revision"] = json!(session.revision());
        session.apply(id, &params).unwrap();
    };
    execute(
        &mut session,
        ADD_TRACKS,
        json!({"layer":layers[0],"points":[{"x_nm":0,"y_nm":30_000_000},{"x_nm":5_000_000,"y_nm":30_000_000},{"x_nm":10_000_000,"y_nm":30_000_000}],"layer_changes":[{"at":1,"layer":layers[1]}]}),
    );
    execute(&mut session, ADD_VIA, json!({"at":{"x_nm":0,"y_nm":40_000_000}}));
    let project = session.project().unwrap();
    assert!(project.board.tracks.iter().all(|t| t.width_nm == 400_000));
    assert!(project.board.vias.iter().all(|v| v.diameter_nm == 900_000 && v.drill_nm == 400_000));
    let tracks: Vec<_> = project.board.tracks.iter().map(|t| t.id).collect();
    execute(&mut session, SET_COPPER_LOCKED, json!({"tracks":tracks,"locked":true}));
    // Tightening intent is permitted even when existing locked copper violates it.
    set(
        &mut session,
        json!(Values {
            min_track_width_nm: 500_000,
            preferred_track_width_nm: 500_000,
            min_via_diameter_nm: 1_000_000,
            preferred_via_diameter_nm: 1_000_000,
            min_via_drill_nm: 500_000,
            preferred_via_drill_nm: 500_000,
            ..values
        }),
    )
    .unwrap();
    let report = session.execute(CHECK_DESIGN, &json!({"board":board.board})).unwrap();
    assert_eq!(report["design_check"]["counts"]["track_width"], 2);
    assert_eq!(report["design_check"]["counts"]["via_diameter"], 2);
    assert_eq!(report["design_check"]["counts"]["via_drill"], 2);
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&docs).unwrap();
    assert!(reopened.board.tracks.iter().all(|t| t.locked));
    assert_eq!(docs, encode_documents(reopened).unwrap());
}

/// Board-only intent never promotes baseline nets or rewrites the independent logical registry.
/// A combined project/17 + board/19 save retains both authorities through history and reopen.
#[test]
fn rule_changes_preserve_net_registry_identity_and_instance_bytes() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for x_nm in [0, 25_400_000] {
        session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    session
        .apply(
            crate::CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":session.revision()}),
        )
        .unwrap();
    let components: Vec<_> = session.project().unwrap().components().map(|component| component.id()).collect();
    let footprint = crate::board::definition::basic_components("resistor-0402").unwrap();
    for component in components {
        session.apply(crate::ASSIGN_FOOTPRINT,&json!({"component":component,"library":footprint.library,"definition":footprint.id,"definition_revision":footprint.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()})).unwrap();
    }
    session.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    assert_eq!(session.project().unwrap().net_registry.records.len(), 1);
    set(&mut session, json!(Values::default())).unwrap();
    assert_eq!(session.project().unwrap().net_registry.records.len(), 1);
    let symbol = session.project().unwrap().symbols()[0].id();
    session.apply(crate::nets::PROMOTE, &json!({"anchor":{"symbol":symbol,"terminal":"1"},"expected_revision":session.revision()})).unwrap();
    let registry = session.project().unwrap().inspect_net_registry().unwrap();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    set(&mut session, json!(Values { clearance_nm: 700_000, ..Values::default() })).unwrap();
    assert_eq!(session.project().unwrap().inspect_net_registry().unwrap(), registry);
    let after = encode_documents(session.snapshot().unwrap()).unwrap();
    let changed: Vec<_> = after.iter().filter(|(path, bytes)| before.get(*path) != Some(*bytes)).map(|(path, _)| path.as_str()).collect();
    assert_eq!(changed.len(), 1);
    assert!(changed[0].ends_with("board.json"));
    let reopened = decode_documents(&after).unwrap();
    assert_eq!(reopened.inspect_net_registry().unwrap(), registry);
    assert_eq!(encode_documents(reopened).unwrap(), after);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), after);
}

/// Per-hole-kind drill limits validate ranges/pairs, persist through schema-strict top-level
/// `pcb.set_rules` parameters, decode legacy 11-field `pcbcraft-rules/1` files, and enforce
/// monotonic tightening on `pcb.check_design` overrides.
#[test]
fn hole_drill_rules_validate_persist_override_and_decode_legacy_rules() {
    let mut session = routed_fixture();
    let board = session.project().unwrap().board_target().unwrap().board;
    let initial = encode_documents(session.snapshot().unwrap()).unwrap();

    // Schema-strict top-level parameters set all 8 hole drill bounds in one undo step.
    let authored = Values {
        min_plated_drill_nm: 300_000,
        max_plated_drill_nm: 5_000_000,
        min_plated_slot_width_nm: 500_000,
        max_plated_slot_width_nm: 3_000_000,
        min_non_plated_drill_nm: 400_000,
        max_non_plated_drill_nm: 6_000_000,
        min_non_plated_slot_width_nm: 500_000,
        max_non_plated_slot_width_nm: 4_000_000,
        ..Values::default()
    };
    session.apply(SET_RULES, &set_rules_params(board, session.revision(), Some(authored))).unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.rules.as_ref().unwrap().values, authored);
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    // Each nested limit is accepted alone, but cannot also appear at the top level.
    let revision = session.revision();
    let core = set_rules_params(board, revision, Some(authored))["rules"].clone();
    assert_eq!(core.as_object().unwrap().len(), 11);
    for name in HOLE_DRILL_LIMIT_FIELDS {
        let mut params = json!({"board":board,"expected_revision":revision,"rules":core});
        params["rules"][*name] = json!(600_000);
        assert!(command_values(&params["rules"]).is_ok(), "{name}");
        params[*name] = json!(600_000);
        assert!(session.apply(SET_RULES, &params).is_err(), "{name}");
        assert_eq!(session.revision(), revision);
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    }

    // Legacy 11-field `pcbcraft-rules/1` board.json decodes cleanly with hole drill defaults.
    let mut legacy_docs = saved.clone();
    let (board_path, bytes) = legacy_docs.iter().find(|(path, _)| path.ends_with("board.json")).map(|(p, b)| (p.clone(), b.clone())).unwrap();
    let mut board_json: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(board_json["format"], "pcbcraft-board/98");
    assert_eq!(board_json["rules"]["format"], "pcbcraft-rules/2");
    let original: Value = serde_json::from_slice(&initial[&board_path]).unwrap();
    for path in ["/format", "/rules/format"] {
        let mut mislabeled = board_json.clone();
        *mislabeled.pointer_mut(path).unwrap() = if path == "/format" { original["format"].clone() } else { json!("pcbcraft-rules/1") };
        legacy_docs.insert(board_path.clone(), serde_json::to_vec_pretty(&mislabeled).unwrap());
        assert!(decode_documents(&legacy_docs).is_err(), "{path}");
    }
    let mut legacy = original;
    legacy["rules"] = board_json["rules"].take();
    let mut board_json = legacy;
    board_json["rules"]["format"] = json!("pcbcraft-rules/1");
    let values_obj = board_json["rules"]["values"].as_object_mut().unwrap();
    for field in HOLE_DRILL_LIMIT_FIELDS {
        values_obj.remove(*field);
    }
    for field in HOLE_DRILL_LIMIT_FIELDS {
        let mut explicit = board_json.clone();
        explicit["rules"]["values"][*field] = if field.starts_with("min_") { json!(0) } else { json!(MAX_HOLE_DRILL_NM) };
        legacy_docs.insert(board_path.clone(), serde_json::to_vec_pretty(&explicit).unwrap());
        assert!(decode_documents(&legacy_docs).is_err(), "{field}");
    }
    legacy_docs.insert(board_path.clone(), serde_json::to_vec_pretty(&board_json).unwrap());
    let decoded_legacy = decode_documents(&legacy_docs).unwrap();
    let legacy_values = decoded_legacy.board.rules.as_ref().unwrap().values;
    assert_eq!(legacy_values.min_plated_drill_nm, 0);
    assert_eq!(legacy_values.max_plated_drill_nm, MAX_HOLE_DRILL_NM);
    assert_eq!(legacy_values.min_plated_slot_width_nm, 0);
    assert_eq!(legacy_values.max_plated_slot_width_nm, MAX_HOLE_DRILL_NM);
    assert_eq!(legacy_values.min_non_plated_drill_nm, 0);
    assert_eq!(legacy_values.max_non_plated_drill_nm, MAX_HOLE_DRILL_NM);
    assert_eq!(legacy_values.min_non_plated_slot_width_nm, 0);
    assert_eq!(legacy_values.max_non_plated_slot_width_nm, MAX_HOLE_DRILL_NM);

    // Invalid ranges, reversed min/max pairs, top-level params with null reset, and duplicate keys are rejected.
    for (bad, needle) in [
        (Values { max_plated_drill_nm: 0, ..Values::default() }, "Maximum plated pad drill"),
        (Values { max_plated_slot_width_nm: 0, ..Values::default() }, "Maximum plated slot width"),
        (Values { max_non_plated_drill_nm: 0, ..Values::default() }, "Maximum non-plated hole drill"),
        (Values { max_non_plated_slot_width_nm: 0, ..Values::default() }, "Maximum non-plated slot width"),
        (Values { min_plated_drill_nm: 600_000, max_plated_drill_nm: 500_000, ..Values::default() }, "Maximum plated pad drill"),
        (Values { min_plated_slot_width_nm: 600_000, max_plated_slot_width_nm: 500_000, ..Values::default() }, "Maximum plated slot width"),
        (Values { min_non_plated_drill_nm: 600_000, max_non_plated_drill_nm: 500_000, ..Values::default() }, "Maximum non-plated hole drill"),
        (
            Values { min_non_plated_slot_width_nm: 600_000, max_non_plated_slot_width_nm: 500_000, ..Values::default() },
            "Maximum non-plated slot width",
        ),
    ] {
        assert!(bad.validate().unwrap_err().contains(needle));
        assert!(session.apply(SET_RULES, &set_rules_params(board, session.revision(), Some(bad))).is_err());
    }
    assert!(
        session
            .apply(SET_RULES, &json!({"board":board,"expected_revision":session.revision(),"rules":null,"min_non_plated_drill_nm":500_000}))
            .is_err()
    );
    assert!(
        session
            .apply(SET_RULES, &json!({"board":board,"expected_revision":session.revision(),"rules":null,"min_non_plated_slot_width_nm":500_000}))
            .is_err()
    );
    assert!(
        session
            .apply(SET_RULES, &json!({"board":board,"expected_revision":session.revision(),"rules":authored,"min_non_plated_drill_nm":500_000}))
            .is_err()
    );
    assert!(
        session
            .apply(SET_RULES, &json!({"board":board,"expected_revision":session.revision(),"rules":authored,"min_non_plated_slot_width_nm":500_000}))
            .is_err()
    );

    // Request overrides on check_design can tighten authored bounds but never weaken them.
    let view = session.project().unwrap().board_view(session.project().unwrap().board_target().unwrap()).unwrap();
    let tightened = view
        .resolve_rules(&json!({
            "min_plated_drill_nm": 400_000,
            "max_plated_drill_nm": 4_000_000,
            "min_plated_slot_width_nm": 600_000,
            "max_plated_slot_width_nm": 2_000_000,
            "min_non_plated_drill_nm": 500_000,
            "max_non_plated_drill_nm": 5_000_000,
            "min_non_plated_slot_width_nm": 600_000,
            "max_non_plated_slot_width_nm": 3_000_000,
        }))
        .unwrap();
    assert_eq!(tightened.values.min_non_plated_drill_nm, 500_000);
    assert_eq!(tightened.values.min_non_plated_slot_width_nm, 600_000);
    assert_eq!(tightened.values.max_non_plated_slot_width_nm, 3_000_000);
    assert_eq!(tightened.sources["min_non_plated_drill_nm"], Source::Request);
    assert_eq!(tightened.sources["min_non_plated_slot_width_nm"], Source::Request);
    assert_eq!(tightened.sources["max_non_plated_slot_width_nm"], Source::Request);
    assert_eq!(tightened.sources["max_plated_drill_nm"], Source::Request);
    for weakening in [
        json!({"min_plated_drill_nm": 200_000}),
        json!({"max_plated_drill_nm": 6_000_000}),
        json!({"min_plated_slot_width_nm": 400_000}),
        json!({"max_plated_slot_width_nm": 4_000_000}),
        json!({"min_non_plated_drill_nm": 300_000}),
        json!({"max_non_plated_drill_nm": 7_000_000}),
        json!({"min_non_plated_slot_width_nm": 400_000}),
        json!({"max_non_plated_slot_width_nm": 5_000_000}),
    ] {
        assert!(view.resolve_rules(&weakening).is_err(), "weakening should fail: {weakening}");
    }

    // Resetting just the limits restores the legacy vocabulary and keeps the rule identity.
    session.apply(SET_RULES, &set_rules_params(board, session.revision(), Some(Values::default()))).unwrap();
    let reset = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&reset[&board_path]).unwrap(), board_json);
    assert_eq!(encode_documents(decode_documents(&reset).unwrap()).unwrap(), reset);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), initial);
}
