use super::*;
use crate::persistence::{decode_documents, decode_packed, encode_documents, encode_packed};
use crate::{
    ASSIGN_FOOTPRINT, CONNECT_PINS, DELETE_SYMBOL, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM,
};

/// Submit edits through the normal shared command and current revision guard.
fn edit(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Begin with real placed packages and an explicitly accepted logical input.
fn initialized() -> Session {
    let mut session = super::super::tests::fixture();
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    session
}

/// A preview returns review data while leaving authored state and undo untouched.
fn plan(session: &mut Session) -> Value {
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let before = encode_documents(snapshot.clone()).unwrap();
    let result = session.execute(PREVIEW_UPDATE, &json!({"expected_revision":revision})).unwrap();
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    result["board_update_preview"].clone()
}

/// Update PCB keeps a local override across a revision whose pad is unchanged.
/// The preview identifies overrides that Apply cannot carry and leaves the board untouched.
#[test]
fn revision_update_keeps_compatible_pad_overrides_and_refuses_changed_defaults() {
    use crate::board::{
        definition,
        padstack::{CopperOverride, CopperSelector, LayerFeature, PadStack, SET_PAD_PROPERTIES},
    };

    let mut original = (*definition::basic_components("header-1x02-254").unwrap()).clone();
    original.library = "override-review-fixture".into();
    original.revision = 1;
    let mut documents = serde_json::Map::new();
    documents.insert(
        "library.json".into(),
        json!({"format":crate::library::LIBRARY_FORMAT,"id":original.library,"name":"Override review fixture","license":original.license})
            .to_string()
            .into(),
    );
    for revision in 1..=3 {
        let mut item = original.clone();
        item.revision = revision;
        item.name = format!("Header revision {revision}");
        if revision == 3 {
            item.pads[0].width_nm += 40_000;
        }
        documents.insert(
            format!("footprints/header-1x02-254.r{revision}.json"),
            String::from_utf8(definition::write_saved(&item).unwrap()).unwrap().into(),
        );
    }

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.execute("library.load_source", &json!({"source":"override-review","documents":documents})).unwrap();
    edit(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    edit(&mut session, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let component = session.project().unwrap().symbols()[0].component_id();
    let assign = |session: &mut Session, definition_revision, mapping: Value| {
        edit(
            session,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":original.library,"definition":original.id,
            "definition_revision":definition_revision,"mapping":mapping}),
        );
    };
    let mapping = json!({"1":"1","2":"2"});
    assign(&mut session, 1, mapping.clone());
    edit(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let board = session.project().unwrap().boards().next().unwrap();
    let footprint = board.footprint_ids().next().unwrap();
    let placed = &session.project().unwrap().board.footprints()[0];
    let expected_blockers = json!([{"kind":"pad_override_conflict","component":placed.component,"footprint":placed.id,"pads":["1"]}]);
    let mut properties = board.pad_properties(&footprint, "1").unwrap().effective.clone();
    properties.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Omitted }],
        ..PadStack::default()
    }));
    edit(&mut session, SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":"1","properties":properties}));

    let assert_blocked = |session: &mut Session| {
        let reviewed = plan(session);
        assert_eq!(reviewed["can_apply"], false);
        assert_eq!(reviewed["changes"]["blockers"], expected_blockers);
        let snapshot = session.snapshot().unwrap();
        let revision = session.revision();
        let error = session.apply(APPLY_UPDATE, &json!({"plan_token":reviewed["plan_token"],"expected_revision":revision})).unwrap_err().to_string();
        assert!(error.contains(&footprint) && error.contains("pad 1"), "{error}");
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
    };

    assign(&mut session, 2, json!({"1":"2","2":"1"}));
    assert_blocked(&mut session);

    assign(&mut session, 2, mapping.clone());
    let reviewed = plan(&mut session);
    assert_eq!(reviewed["can_apply"], true);
    assert_eq!(reviewed["changes"]["blockers"], json!([]));
    let before_apply = encode_documents(session.snapshot().unwrap()).unwrap();
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":reviewed["plan_token"]}));
    let accepted = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&accepted).unwrap();
    assert_eq!(reopened.board.footprints()[0].definition_revision, 2);
    let reopened_board = reopened.boards().next().unwrap();
    assert_eq!(reopened_board.pad_properties(&footprint, "1").unwrap().effective, &properties);
    assert_eq!(encode_documents(reopened.clone()).unwrap(), accepted);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_apply);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), accepted);

    assign(&mut session, 3, mapping);
    assert_blocked(&mut session);
}

/// KiCad power markers still name their nets but only physical parts need packages.
#[test]
fn imported_power_symbols_do_not_need_board_packages() {
    let text = include_str!("../../../../../kicad/tests/fixtures/divider-kicad10.kicad_sch");
    let imported = crate::kicad_import::import(text, "Divider").unwrap();
    let mut session = Session::default();
    session.open_snapshot(imported.project);
    edit(&mut session, crate::board::identity::CREATE_BOARD, json!({"name":"Board"}));

    let components = &session.project().unwrap().components;
    let physical: BTreeSet<_> =
        components.iter().filter(|(_, part)| !part.reference().starts_with("#PWR")).map(|(&id, part)| (id, part.reference().to_owned())).collect();
    assert_eq!(physical.iter().map(|(_, name)| name.as_str()).collect::<BTreeSet<_>>(), BTreeSet::from(["R1", "R2", "U1"]));
    assert_eq!(components.len(), 5);
    for part in components.values() {
        let power = part.reference().starts_with("#PWR");
        assert_eq!(part.metadata.attributes.exclude_from_board, power);
        assert_eq!(part.metadata.attributes.exclude_from_bom, power);
    }

    let preview = plan(&mut session);
    let blockers = preview["changes"]["blockers"].as_array().unwrap();
    assert_eq!(blockers.len(), 3);
    for (id, _) in &physical {
        assert!(blockers.contains(&json!({"component":id,"kind":"missing_package"})));
    }
    let gnd = preview["changes"]["added_nets"].as_array().unwrap().iter().find(|net| net["display_name"] == "GND").unwrap();
    let (r2, _) = physical.iter().find(|(_, name)| name == "R2").unwrap();
    assert_eq!(gnd["terminals"], json!([{"component":r2,"terminal":"2"}]));
}

#[test]
fn an_imported_pinless_component_can_complete_the_first_board_update() {
    let fixture = r#"(kicad_sch (version 20231120)
        (lib_symbols (symbol "L:Marker" (property "Reference" "FID")
            (symbol "Marker_1_1" (circle (center 0 0) (radius 1)))))
        (symbol (lib_id "L:Marker") (at 20 20 0) (unit 1) (property "Reference" "FID1")))"#;
    let imported = crate::kicad_import::import(fixture, "Pinless board update").unwrap();
    let mut session = Session::default();
    session.open_snapshot(imported.project);
    edit(&mut session, crate::board::identity::CREATE_BOARD, json!({"name":"Board"}));
    let id = *session.project().unwrap().components.keys().next().unwrap();
    assert!(session.project().unwrap().components[&id].definition.pins().is_empty());

    let missing = plan(&mut session);
    assert_eq!(missing["can_apply"], false);
    assert_eq!(missing["changes"]["blockers"].as_array().unwrap().len(), 1);
    assert_eq!(missing["changes"]["components"].as_array().unwrap().len(), 1);

    // Use an existing package to exercise explicit unconnected copper on a pinless part.
    let mut assignment = json!({
        "component":format!("component-{id}"), "library":"basic-components",
        "definition":"resistor-0402", "definition_revision":4, "mapping":{},
        "expected_revision":session.revision()
    });
    let error = session.apply(ASSIGN_FOOTPRINT, &assignment).unwrap_err();
    assert!(error.to_string().contains("missing pads 1, 2"), "{error}");
    assignment["unconnected_pads"] = json!(["1", "2"]);
    edit(&mut session, ASSIGN_FOOTPRINT, assignment);
    let reviewed = plan(&mut session);
    assert_eq!(reviewed["can_apply"], true);
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":reviewed["plan_token"]}));
    edit(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":format!("component-{id}"),"x_nm":0,"y_nm":0}));

    let reopened = decode_packed(&encode_packed(session.snapshot().unwrap()).unwrap()).unwrap().project;
    let baseline = reopened.board.baseline.as_deref().unwrap();
    assert!(baseline.components[&id].terminals.is_empty());
    assert!(baseline.nets.is_empty());
    let [footprint] = reopened.board.footprints() else { panic!("expected one placed footprint") };
    assert_eq!(footprint.component, id);
    assert_eq!(footprint.unconnected_pads, ["1", "2"]);
    assert!(footprint.mapping.as_ref().unwrap().is_empty());

    session.open_snapshot(reopened);
    let reopened = plan(&mut session);
    assert_eq!(reopened["can_apply"], true);
    assert_eq!(reopened["changes"]["components"], json!([]));
}

/// Stage new board members as ordinary schematic placements and package choices.
fn stage_parts(session: &mut Session, count: u64, assign: bool) -> Vec<u64> {
    let package = crate::board::definition::basic_components("resistor-0402").unwrap();
    (0..count)
        .map(|index| {
            edit(session, PLACE_RESISTOR, json!({"x_nm":20_000_000 + index * 10_000_000,"y_nm":0}));
            let id = *session.project().unwrap().components.last_key_value().unwrap().0;
            if assign {
                edit(
                    session,
                    ASSIGN_FOOTPRINT,
                    json!({"component":format!("component-{id}"),"library":package.library,
                    "definition":package.id,"definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
                );
            }
            id
        })
        .collect()
}

/// Build an accepted board of the requested size using only project, schematic and PCB commands.
fn removal_fixture(accepted_parts: u64, connected: bool) -> Session {
    let mut session = super::super::tests::fixture();
    stage_parts(&mut session, accepted_parts - 2, true);
    if connected {
        let symbols = &session.project().unwrap().symbols;
        let (first, second) = (symbols[0].id(), symbols[1].id());
        edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"1"},"to":{"symbol":second,"terminal":"1"}}));
    }
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    session
}

/// Delete schematic symbols, leaving their accepted board predecessors pending review.
fn stage_removals(session: &mut Session, count: usize) {
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().take(count).map(|symbol| symbol.id()).collect();
    assert_eq!(symbols.len(), count);
    for symbol in symbols {
        edit(session, DELETE_SYMBOL, json!({"symbol":symbol}));
    }
}

/// Removing 30% is refused through both Apply modes without confirmation, with no
/// authored mutation. The same plan can be explicitly confirmed and undone in one step.
#[test]
fn removal_safety_refuses_thirty_percent_without_confirmation() {
    let mut session = removal_fixture(40, false);
    stage_removals(&mut session, 12);
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    session.open_snapshot(decode_documents(&saved).unwrap());
    let report = plan(&mut session);
    assert_eq!(report["removal_safety"], json!({"accepted_parts":40,"limit":10,"unblocked_removals":12}));
    let token = &report["plan_token"];
    let revision = session.revision();
    let before = session.snapshot().unwrap();
    for mut params in [json!({}), json!({"exclude_changes":[]}), json!({"confirm_removals":false})] {
        params["plan_token"] = token.clone();
        params["expected_revision"] = json!(revision);
        let error = session.apply(APPLY_UPDATE, &params).unwrap_err();
        assert!(error.to_string().contains("remove 12 of 40 accepted parts (limit 10)"), "{error}");
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.board_update_report().unwrap(), report);
    }
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":token,"confirm_removals":true}));
    assert_eq!(session.revision(), revision + 1);
    let accepted = session.snapshot().unwrap();
    assert_eq!(accepted.board.baseline.as_ref().unwrap().components.len(), 28);
    assert!(accepted.board.footprints().is_empty());
    assert!(session.cached_board_update().is_none());
    let updated = encode_documents(accepted).unwrap();
    assert_eq!(encode_documents(decode_documents(&updated).unwrap()).unwrap(), updated);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
}

/// Fractional thresholds round down, and added parts do not dilute the old population.
#[test]
fn removal_safety_uses_accepted_population_and_inclusive_boundary() {
    for (accepted_parts, limit) in [(43, 10), (44, 11)] {
        let mut session = removal_fixture(accepted_parts, false);
        stage_removals(&mut session, 11);
        stage_parts(&mut session, 1, true);
        let report = plan(&mut session);
        assert_eq!(report["removal_safety"], json!({"accepted_parts":accepted_parts,"limit":limit,"unblocked_removals":11}));
        let revision = session.revision();
        let result = session.apply(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"expected_revision":revision}));
        assert_eq!(result.is_ok(), limit == 11, "{result:?}");
        assert_eq!(session.revision(), revision + u64::from(limit == 11));
    }
}

/// Count parts, not checkboxes. Deferring a shared choice omits both connected removals.
#[test]
fn removal_safety_counts_each_part_in_a_selected_group() {
    let mut session = removal_fixture(20, true);
    stage_removals(&mut session, 11);
    let report = plan(&mut session);
    let choices = &report["change_choices"];
    let group = &choices[0]["id"];
    assert_eq!(*group, choices[1]["id"]);
    let revision = session.revision();
    let error =
        session.apply(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"exclude_changes":[],"expected_revision":revision})).unwrap_err();
    assert!(error.to_string().contains("remove 11 of 20 accepted parts (limit 10)"), "{error}");
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[group]}));
    let residual = plan(&mut session);
    assert_eq!(residual["removal_safety"], json!({"accepted_parts":11,"limit":10,"unblocked_removals":2}));
    assert_eq!(session.project().unwrap().board.footprints().len(), 2);
}

/// Apply a bounded 80-part command-built design and check that re-comparing finds
/// no component or connection rows, including after a native save/reopen.
#[test]
fn apply_reports_no_residual_on_bounded_connected_board() {
    let mut session = removal_fixture(40, false);
    stage_parts(&mut session, 40, true);
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    assert_eq!(symbols.len(), 80);
    for pair in symbols.as_chunks::<2>().0 {
        edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":pair[0],"terminal":"1"},"to":{"symbol":pair[1],"terminal":"1"}}));
    }
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let review = plan(&mut session);
    assert_eq!(review["changes"]["components"].as_array().unwrap().len(), 40);
    assert_eq!(review["changes"]["added_nets"].as_array().unwrap().len(), 40);
    let revision = session.revision();
    let applied = session.execute(APPLY_UPDATE, &json!({"plan_token":review["plan_token"],"expected_revision":revision})).unwrap();
    assert_eq!(applied["revision"], revision + 1);
    assert_eq!(
        applied["board_update_residual"],
        json!({"status":"compared","change_count":0,"changes":{"components":[],"removed_nets":[],"added_nets":[],"blockers":[]},"component_details":{}})
    );
    assert!(session.cached_board_update().is_none(), "a residual is not an approval plan");
    let applied_bytes = encode_documents(session.snapshot().unwrap()).unwrap();
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    session.open_snapshot(decode_documents(&applied_bytes).unwrap());
    let reopened = plan(&mut session);
    assert_eq!(reopened["changes"], applied["board_update_residual"]["changes"]);
}

/// A one-byte report overflow must not mask a committed edit, fabricate a zero
/// count or leave the old token in force; the exact-fit report succeeds normally.
#[test]
fn apply_report_budget_failure_preserves_committed_edit() {
    let mut fixture = initialized();
    let added = stage_parts(&mut fixture, 1, true)[0];
    let staged = fixture.snapshot().unwrap();
    let before = encode_documents(staged.clone()).unwrap();
    let empty_report = json!({"changes":{"components":[],"removed_nets":[],"added_nets":[],"blockers":[]},"component_details":{}});
    let limit = empty_report.to_string().len();
    for (budget, expected_status) in [(limit, "compared"), (limit - 1, "unavailable")] {
        let mut session = Session::default();
        session.open_snapshot(staged.clone());
        let proposal = plan(&mut session);
        let revision = session.revision();
        let mut params = json!({"plan_token":proposal["plan_token"],"expected_revision":revision});
        let result = session.execute_board_update_with_budget(&params, false, budget).unwrap();
        assert_eq!(result["revision"], revision + 1);
        assert_eq!(session.revision(), revision + 1);
        let report = &result["board_update_residual"];
        assert_eq!(report["status"], expected_status);
        if expected_status == "unavailable" {
            assert!(report["reason"].as_str().unwrap().contains(&format!("{budget}-byte report budget")));
            assert!(report.get("change_count").is_none());
        } else {
            assert_eq!(report["change_count"], 0);
            assert_eq!(report["changes"], empty_report["changes"]);
        }
        let committed = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_ne!(committed, before);
        let reopened = decode_documents(&committed).unwrap();
        assert!(reopened.board.baseline.as_ref().unwrap().components.contains_key(&added));
        assert!(session.cached_board_update().is_none());
        params["expected_revision"] = json!(revision + 1);
        let error = session.execute(APPLY_UPDATE, &params).unwrap_err();
        assert!(error.to_string().contains("unknown or replaced board update preview"), "{error}");
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), committed);
        session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
        assert_eq!(session.inspect()["can_undo"], false);
    }
}

/// Leave one of five independent changes pending across save/reopen, with exactly one undo step.
#[test]
fn selective_apply_leaves_one_of_five_pending() {
    let mut session = initialized();
    let ids = stage_parts(&mut session, 5, true);
    let report = plan(&mut session);
    let choices = report["change_choices"].as_array().unwrap();
    assert_eq!(choices.len(), 5);
    let skipped = &choices[2]["id"];
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    let applied =
        session.execute(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"exclude_changes":[skipped],"expected_revision":revision})).unwrap();
    assert_eq!(session.revision(), revision + 1);
    let accepted = session.project().unwrap().board.baseline.as_ref().unwrap();
    for (index, id) in ids.iter().enumerate() {
        assert_eq!(accepted.components.contains_key(id), index != 2);
    }
    let partial = encode_documents(session.snapshot().unwrap()).unwrap();
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), partial);
    session.open_snapshot(decode_documents(&partial).unwrap());
    let residual = plan(&mut session);
    assert_eq!(residual["changes"]["components"], json!([{"kind":"added","component":ids[2]}]));
    assert_eq!(applied["board_update_residual"]["status"], "compared");
    assert_eq!(applied["board_update_residual"]["change_count"], 1);
    assert_eq!(applied["board_update_residual"]["changes"], residual["changes"]);
    assert!(applied["board_update_residual"].get("change_choices").is_none());
    assert_eq!(residual["change_choices"].as_array().unwrap().len(), 1);
    assert_eq!(residual["can_apply"], true);
}

/// Reject invalid and replaced selections without touching history; excluding all is a no-op.
#[test]
fn selective_apply_validates_ids_and_preserves_noop_bytes() {
    let mut session = initialized();
    stage_parts(&mut session, 1, true);
    let old = plan(&mut session);
    let report = plan(&mut session);
    let id = &report["change_choices"][0]["id"];
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    for (token, excluded, reason) in [
        (&old["plan_token"], json!([id]), "unknown or replaced board update preview"),
        (&report["plan_token"], json!([id, id]), "unique positive board update change IDs"),
        (&report["plan_token"], json!([2]), "must belong to the current board update preview"),
    ] {
        let error = session.apply(APPLY_UPDATE, &json!({"plan_token":token,"exclude_changes":excluded,"expected_revision":revision})).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(session.board_update_report().unwrap(), report);
        assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snapshot));
    }
    let noop =
        session.execute(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"exclude_changes":[id],"expected_revision":revision})).unwrap();
    assert_eq!(noop["board_update_residual"]["change_count"], 1);
    assert_eq!(noop["board_update_residual"]["changes"], report["changes"]);
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snapshot));
    assert_eq!(session.revision(), revision);
    assert!(session.cached_board_update().is_none());
}

/// Reject duplicate excluded change IDs at parameter validation before checking cached previews.
#[test]
fn selective_apply_rejects_duplicate_exclude_changes_without_cached_plan() {
    let mut session = initialized();
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    assert!(session.cached_board_update().is_none());
    let token = crate::fresh_id().unwrap().to_string();
    let error = session.apply(APPLY_UPDATE, &json!({"plan_token":token,"exclude_changes":[1, 1],"expected_revision":revision})).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
    assert!(error.to_string().contains("unique positive board update change IDs"), "{error}");
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snapshot));
}

/// Skip a missing-package group and its connected change, but accept independent work.
#[test]
fn selective_apply_skips_blocked_connection_group_and_keeps_pending_intent() {
    let mut session = initialized();
    let blocked = stage_parts(&mut session, 1, false)[0];
    let independent = stage_parts(&mut session, 1, true)[0];
    let symbols = &session.project().unwrap().symbols;
    let (first, third) = (symbols[0].id(), symbols[2].id());
    edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"1"},"to":{"symbol":third,"terminal":"2"}}));
    let report = plan(&mut session);
    let choices = &report["change_choices"];
    assert_eq!(choices[0]["id"], choices[2]["id"]);
    assert_eq!(choices[2]["blocked_by"], blocked);
    assert_eq!(report["can_apply"], false);
    let revision = session.revision();
    let applied =
        session.execute(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"exclude_changes":[],"expected_revision":revision})).unwrap();
    let baseline = session.project().unwrap().board.baseline.as_ref().unwrap();
    assert!(baseline.components.contains_key(&independent));
    assert!(!baseline.components.contains_key(&blocked));
    assert!(baseline.nets.is_empty());
    let residual = plan(&mut session);
    assert_eq!(residual["changes"]["components"], json!([{"kind":"added","component":blocked}]));
    assert_eq!(residual["changes"]["added_nets"].as_array().unwrap().len(), 1);
    assert_eq!(applied["board_update_residual"]["change_count"], 2);
    assert_eq!(applied["board_update_residual"]["changes"], residual["changes"]);
    assert_eq!(applied["board_update_residual"]["changes"]["blockers"], json!([{"kind":"missing_package","component":blocked}]));
}

/// Build a large, valid board input without incurring thousands of fixture-only edit heals.
fn large_board(component_count: usize) -> Session {
    let mut session = super::super::tests::fixture();
    let mut project = session.project().unwrap().clone();
    let prototype = project.symbols[0].clone();
    let part = project.components[&prototype.component].clone();
    let package = project.board.assignments[&prototype.component].clone();
    for index in 2..component_count {
        let id = 10_000 + index as u64;
        let mut instance = part.clone();
        instance.ordinal = id;
        instance.reference_number = index + 1;
        instance.reference = format!("R{}", index + 1);
        Arc::make_mut(&mut project.components).insert(id, instance);
        Arc::make_mut(&mut project.units).insert((id, prototype.unit.clone()), id);
        let mut symbol = prototype.clone();
        symbol.ordinal = id;
        symbol.component = id;
        symbol.position = crate::Point { x_nm: (index % 32) as i64 * 10_000_000, y_nm: (4 + index / 32) as i64 * 10_000_000 };
        Arc::make_mut(&mut project.sheet_mut().symbols).push(symbol);
        let mut assignment = package.clone();
        assignment.component = id;
        Arc::make_mut(&mut project.board).assignments.insert(id, assignment);
    }
    project.sheet_mut().connectivity = Arc::default();
    session.open_snapshot(Arc::new(project));
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    session
}

/// Selective Apply does one full baseline encode, independent of the number of accepted parts.
#[test]
fn selective_apply_encodes_large_baseline_once() {
    use super::super::BASELINE_ENCODE_CALLS;

    const PARTS: usize = 1024;
    let mut session = large_board(PARTS);
    let symbols = &session.project().unwrap().symbols;
    let pairs = [(symbols[0].id(), symbols[1].id()), (symbols[2].id(), symbols[3].id())];
    for (from, to) in pairs {
        edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":from,"terminal":"1"},"to":{"symbol":to,"terminal":"1"}}));
    }
    let report = plan(&mut session);
    let preview = session.cached_board_update().unwrap();
    assert!(preview.changes.components.is_empty() && preview.changes.removed_nets.is_empty() && preview.changes.blockers.is_empty());
    assert_eq!(preview.changes.added_nets.len(), 2);
    assert_ne!(preview.change_choices[0].id, preview.change_choices[1].id);
    let excluded = preview.change_choices[1].id;
    let accepted = preview.changes.added_nets[0].clone();
    let pending = preview.changes.added_nets[1].clone();
    BASELINE_ENCODE_CALLS.set(0);
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[excluded]}));
    assert_eq!(BASELINE_ENCODE_CALLS.get(), 1);

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    session.open_snapshot(decode_documents(&saved).unwrap());
    let baseline = session.project().unwrap().board.baseline.as_ref().unwrap();
    assert_eq!(baseline.components.len(), PARTS);
    assert_eq!(baseline.nets, [accepted]);
    plan(&mut session);
    assert_eq!(session.cached_board_update().unwrap().changes.added_nets, [pending]);
}

/// A checked locked removal refuses the whole selective Apply by name; excluding it lets
/// unrelated unblocked changes apply and leaves the locked placement pending removal.
#[test]
fn selective_apply_protects_locked_footprint_and_accepts_independent_change() {
    let mut session = initialized();
    let mut snapshot = session.project().unwrap().clone();
    let footprint = &mut Arc::make_mut(&mut snapshot.board).footprints[0];
    footprint.locked = true;
    let (part, id) = (footprint.component, footprint.id);
    let symbol = snapshot.symbols[0].id();
    let bytes = encode_documents(Arc::new(snapshot)).unwrap();
    session.open_snapshot(decode_documents(&bytes).unwrap());
    edit(&mut session, DELETE_SYMBOL, json!({"symbol":symbol}));
    let independent = stage_parts(&mut session, 1, true)[0];
    edit(&mut session, PLACE_RESISTOR, json!({"x_nm":30_000_000,"y_nm":0}));
    let missing = *session.project().unwrap().components.last_key_value().unwrap().0;
    let report = plan(&mut session);
    assert_eq!(report["changes"]["blockers"], json!([{"kind":"missing_package","component":missing}]));
    let revision = session.revision();
    let refusal = session.apply(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"expected_revision":revision})).unwrap_err();
    assert!(refusal.to_string().contains("package blockers"));
    assert_eq!(session.revision(), revision);
    assert_eq!(report["removal_safety"]["unblocked_removals"], 1, "the locked removal is checked, not blocked");
    let before = session.snapshot().unwrap();
    let params = json!({"plan_token":report["plan_token"],"expected_revision":revision,"exclude_changes":[]});
    let refusal = session.apply(APPLY_UPDATE, &params).unwrap_err();
    assert!(matches!(&refusal, CommandError::InvalidParams(message) if message.contains(&format!("footprint-{id}"))), "{refusal}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    let components = report["changes"]["components"].as_array().unwrap();
    let removal = components.iter().position(|change| change == &json!({"kind":"removed","component":part})).unwrap();
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[report["change_choices"][removal]["id"]]}));
    let project = session.project().unwrap();
    assert!(project.board.footprints().iter().any(|footprint| footprint.id == id && footprint.locked));
    assert!(project.board.baseline.as_ref().unwrap().components.contains_key(&independent));
    assert_eq!(plan(&mut session)["changes"]["components"], json!([{"kind":"added","component":missing},{"kind":"removed","component":part}]));
}

/// A checked package replacement applies to a locked placement and keeps its lock.
#[test]
fn selective_apply_replaces_a_locked_package_and_keeps_the_lock() {
    let mut session = initialized();
    let mut snapshot = session.project().unwrap().clone();
    let footprint = &mut Arc::make_mut(&mut snapshot.board).footprints[0];
    footprint.locked = true;
    let original = footprint.clone();
    session.open_snapshot(Arc::new(snapshot));
    let package = crate::board::definition::basic_components("resistor-0603").unwrap();
    edit(
        &mut session,
        ASSIGN_FOOTPRINT,
        json!({"component":format!("component-{}",original.component),"library":package.library,
            "definition":package.id,"definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
    );
    let report = plan(&mut session);
    assert!(report["changes"]["blockers"].as_array().unwrap().is_empty());
    assert!(report["change_choices"][0]["blocked_by"].is_null());
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[]}));
    let replaced = session.project().unwrap().board.footprints().iter().find(|footprint| footprint.id == original.id).unwrap().clone();
    assert!(replaced.locked);
    assert_eq!(replaced.definition, package.id);
    assert_eq!((replaced.x_nm, replaced.y_nm), (original.x_nm, original.y_nm));
}

/// Selective Apply ignores board-only footprints during predecessor validation and lock checks.
#[test]
fn selective_apply_preserves_locked_board_only_footprint() {
    let mut session = initialized();
    let mut snapshot = session.project().unwrap().clone();
    let package = crate::board::definition::basic_components("resistor-0402").unwrap();
    let board_only_id = snapshot.allocation_high_water() + 1;
    let mut board_only = crate::board::Footprint::new(board_only_id, 0, 1, crate::board::Point { x_nm: 15_000_000, y_nm: 15_000_000 });
    board_only.board_reference = Some("H1".into());
    board_only.library = Some(package.library.clone());
    board_only.definition = package.id.clone();
    board_only.definition_revision = package.revision;
    board_only.mapping = Some(BTreeMap::new());
    board_only.unconnected_pads = package.pads.iter().map(|pad| pad.number.clone()).collect();
    board_only.pin_1_pad = 0;
    board_only.locked = true;
    {
        let board = Arc::make_mut(&mut snapshot.board);
        board.definitions.insert(package.key(), package);
        board.append_saved(board_only).unwrap();
    }
    snapshot.numeric_id_high_water = Some(board_only_id);
    let bytes = encode_documents(Arc::new(snapshot)).unwrap();
    session.open_snapshot(decode_documents(&bytes).unwrap());

    let added = stage_parts(&mut session, 2, true);
    let report = plan(&mut session);
    let components = report["changes"]["components"].as_array().unwrap();
    let skipped = components.iter().position(|change| change == &json!({"kind":"added","component":added[1]})).unwrap();
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[report["change_choices"][skipped]["id"]]}));

    let project = session.snapshot().unwrap();
    let kept = project.board.footprints().iter().find(|footprint| footprint.id == board_only_id).unwrap();
    assert_eq!(kept.board_reference.as_deref(), Some("H1"));
    assert!(kept.locked);
    assert!(project.board.baseline.as_ref().unwrap().components.contains_key(&added[0]));
    assert!(!project.board.baseline.as_ref().unwrap().components.contains_key(&added[1]));
    let roundtrip = decode_documents(&encode_documents(project).unwrap()).unwrap();
    assert!(roundtrip.board.footprints().iter().any(|footprint| footprint.id == board_only_id && footprint.board_reference.as_deref() == Some("H1")));
}

/// A package replacement with incompatible pad overrides is blocked in preview, refused by full Apply,
/// and skipped by selective Apply so independent changes still apply.
#[test]
fn selective_apply_respects_pad_overrides_on_package_replacement() {
    let mut session = initialized();
    let mut snapshot = session.project().unwrap().clone();
    let (target_component, target_id) = {
        let board = Arc::make_mut(&mut snapshot.board);
        let footprint = &mut board.footprints[0];
        let def = board.definitions[&footprint.key().unwrap()].clone();
        let mut pad = def.pads[0].clone();
        pad.width_nm += 100_000;
        footprint.pad_overrides.insert(pad.number.clone(), pad);
        board.pad_override_format = true;
        (footprint.component, footprint.id)
    };
    let bytes = encode_documents(Arc::new(snapshot)).unwrap();
    session.open_snapshot(decode_documents(&bytes).unwrap());

    let package = crate::board::definition::basic_components("resistor-0603").unwrap();
    edit(
        &mut session,
        ASSIGN_FOOTPRINT,
        json!({"component":format!("component-{target_component}"),"library":package.library,
            "definition":package.id,"definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
    );
    let added = stage_parts(&mut session, 1, true)[0];
    let report = plan(&mut session);
    assert_eq!(
        report["changes"]["blockers"],
        json!([{"kind":"pad_override_conflict","component":target_component,"footprint":target_id,"pads":["1"]}])
    );
    let components = report["changes"]["components"].as_array().unwrap();
    let replacement = components.iter().position(|change| change == &json!({"kind":"package","component":target_component})).unwrap();
    assert_eq!(report["change_choices"][replacement]["blocked_by"], json!(target_component));

    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let refusal = session.apply(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"expected_revision":revision})).unwrap_err();
    assert!(
        matches!(&refusal, CommandError::Unavailable(message) if message.contains(&format!("footprint-{target_id}")) && message.contains("pad 1")),
        "{refusal}"
    );
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);

    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[]}));

    let project = session.project().unwrap();
    let kept = project.board.footprints().iter().find(|footprint| footprint.id == target_id).unwrap();
    assert!(!kept.pad_overrides.is_empty());
    assert!(project.board.baseline.as_ref().unwrap().components.contains_key(&added));
    assert_eq!(plan(&mut session)["changes"]["components"], json!([{"kind":"package","component":target_component}]));
}

/// Adding a net by partial Apply on a pre-display-name baseline is refused cleanly until a full Apply upgrades it.
#[test]
fn selective_apply_refuses_adding_net_to_legacy_baseline_until_full_apply() {
    let mut session = initialized();
    let symbols = &session.project().unwrap().symbols;
    let (first, second) = (symbols[0].id(), symbols[1].id());
    edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"1"},"to":{"symbol":second,"terminal":"1"}}));
    let report = plan(&mut session);
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"]}));
    let mut legacy = session.project().unwrap().clone();
    let baseline = Arc::make_mut(Arc::make_mut(&mut legacy.board).baseline.as_mut().unwrap());
    baseline.format = super::super::FORMAT.into();
    baseline.nets[0].display_name = None;
    let bytes = encode_documents(Arc::new(legacy)).unwrap();
    session.open_snapshot(decode_documents(&bytes).unwrap());

    stage_parts(&mut session, 2, true);
    let symbols = &session.project().unwrap().symbols;
    let (third, fourth) = (symbols[2].id(), symbols[3].id());
    edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":third,"terminal":"1"},"to":{"symbol":fourth,"terminal":"1"}}));

    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let before = encode_documents(snapshot.clone()).unwrap();
    let report = plan(&mut session);
    let legacy_net_index = report["changes"]["components"].as_array().unwrap().len();
    let excluded = &report["change_choices"][legacy_net_index]["id"];
    let error = session
        .apply(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"exclude_changes":[excluded],"expected_revision":revision}))
        .unwrap_err();
    assert!(
        error.to_string().contains("Resolve blocked changes and apply the whole update once to record net names, then select changes"),
        "{error}"
    );
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snapshot));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.board_update_report().unwrap(), report);

    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"]}));
    assert_eq!(session.revision(), revision + 1);
    let upgraded = session.project().unwrap().board.baseline.as_ref().unwrap();
    assert_eq!(upgraded.nets.len(), 2);
    assert!(upgraded.nets.iter().all(|net| net.display_name.is_some()));
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// A blocked choice with an added net on a legacy baseline gives the actionable resolve-first refusal.
#[test]
fn selective_apply_refuses_adding_net_to_legacy_baseline_with_blocker() {
    let mut session = initialized();
    let symbols = &session.project().unwrap().symbols;
    let (first, second) = (symbols[0].id(), symbols[1].id());
    edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"1"},"to":{"symbol":second,"terminal":"1"}}));
    let report = plan(&mut session);
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"]}));
    let mut legacy = session.project().unwrap().clone();
    let baseline = Arc::make_mut(Arc::make_mut(&mut legacy.board).baseline.as_mut().unwrap());
    baseline.format = super::super::FORMAT.into();
    baseline.nets[0].display_name = None;
    let bytes = encode_documents(Arc::new(legacy)).unwrap();
    session.open_snapshot(decode_documents(&bytes).unwrap());

    // An added part without a package joins the legacy net, so that net stays blocked and unnamed.
    edit(&mut session, PLACE_RESISTOR, json!({"x_nm":-40_000_000,"y_nm":-40_000_000}));
    let blocked = session.project().unwrap().symbols.last().unwrap().id();
    edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":blocked,"terminal":"1"},"to":{"symbol":first,"terminal":"1"}}));
    stage_parts(&mut session, 2, true);
    let symbols = &session.project().unwrap().symbols;
    let (third, fourth) = (symbols[symbols.len() - 2].id(), symbols[symbols.len() - 1].id());
    edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":third,"terminal":"1"},"to":{"symbol":fourth,"terminal":"1"}}));

    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let before = encode_documents(snapshot.clone()).unwrap();
    let report = plan(&mut session);
    assert_eq!(report["changes"]["blockers"].as_array().unwrap().len(), 1);
    let error =
        session.apply(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"exclude_changes":[],"expected_revision":revision})).unwrap_err();
    assert!(
        error.to_string().contains("Resolve blocked changes and apply the whole update once to record net names, then select changes"),
        "{error}"
    );
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snapshot));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.board_update_report().unwrap(), report);
}

/// A format-4 singleton cannot remain originless alongside a newly accepted format-5 singleton.
#[test]
fn selective_apply_explains_mixed_legacy_singleton_origins() {
    use super::super::{DISPLAY_FORMAT, NET_ORIGIN_FORMAT};

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let package = crate::board::definition::basic_components("header-1x03-254").unwrap();
    let assign_multiland = |session: &mut Session, component: u64| {
        edit(
            session,
            ASSIGN_FOOTPRINT,
            json!({"component":format!("component-{component}"),"library":package.library,"definition":package.id,
                "definition_revision":package.revision,"mapping":{"1":["1","2"],"2":"3"}}),
        );
    };
    edit(&mut session, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let old = *session.project().unwrap().components.first_key_value().unwrap().0;
    assign_multiland(&mut session, old);
    let report = plan(&mut session);
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"]}));

    let mut legacy = session.project().unwrap().clone();
    let baseline = Arc::make_mut(Arc::make_mut(&mut legacy.board).baseline.as_mut().unwrap());
    assert_eq!(baseline.format, NET_ORIGIN_FORMAT);
    assert_eq!(baseline.nets.len(), 1);
    assert!(baseline.nets[0].display_name.is_some() && baseline.nets[0].needs_origin());
    baseline.format = DISPLAY_FORMAT.into();
    baseline.nets[0].origin = None;
    let saved = encode_documents(Arc::new(legacy)).unwrap();
    session.open_snapshot(decode_documents(&saved).unwrap());

    let new = stage_parts(&mut session, 1, false)[0];
    assign_multiland(&mut session, new);
    let report = plan(&mut session);
    let preview = session.cached_board_update().unwrap();
    assert_eq!(preview.changes.components.len(), 1);
    assert_eq!(preview.changes.removed_nets.len(), 1);
    assert_eq!(preview.changes.added_nets.len(), 2);
    assert!(preview.changes.blockers.is_empty());
    let retained = &preview.changes.removed_nets[0];
    assert_eq!(retained.terminals[0].component, old);
    assert!(retained.display_name.is_some() && retained.origin.is_none());
    assert!(preview.changes.added_nets.iter().all(|net| net.needs_origin() && net.origin.is_some() && net.display_name.is_some()));
    let removal_row = preview.changes.components.len();
    let addition_start = removal_row + preview.changes.removed_nets.len();
    let new_row = preview.changes.added_nets.iter().position(|net| net.terminals[0].component == new).unwrap() + addition_start;
    let excluded = preview.change_choices[removal_row].id;
    assert_ne!(excluded, preview.change_choices[new_row].id);

    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let before = encode_documents(snapshot.clone()).unwrap();
    let refusal = session
        .apply(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"exclude_changes":[excluded],"expected_revision":revision}))
        .unwrap_err();
    assert!(refusal.to_string().contains("apply the whole update once to record net origins"), "{refusal}");
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.board_update_report().unwrap(), report);

    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[]}));
    assert_eq!(session.revision(), revision + 1);
    let upgraded = session.project().unwrap().board.baseline.as_ref().unwrap();
    assert_eq!(upgraded.format, NET_ORIGIN_FORMAT);
    assert_eq!(upgraded.nets.len(), 2);
    assert!(upgraded.nets.iter().all(|net| net.origin.is_some()));
    assert!(upgraded.components.contains_key(&new));
    assert!(plan(&mut session)["change_choices"].as_array().unwrap().is_empty());
}

/// Capability authority is distinct from source incarnation and numeric revision.
#[test]
fn preview_tokens_are_ephemeral_replaced_cancelled_and_not_history() {
    let mut session = initialized();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let old = plan(&mut session);
    let new = plan(&mut session);
    assert_ne!(old["plan_token"], new["plan_token"]);
    assert_ne!(old["source"]["capture_id"], new["source"]["capture_id"]);
    assert_eq!(old["source"]["content_digest"], new["source"]["content_digest"]);
    assert_ne!(new["plan_token"], new["source"]["capture_id"]);
    assert!(session.apply(APPLY_UPDATE, &json!({"plan_token":old["plan_token"],"expected_revision":session.revision()})).is_err());
    assert_eq!(session.board_update_report().unwrap(), new);
    session.apply(CANCEL_UPDATE, &json!({"plan_token":new["plan_token"]})).unwrap();
    assert!(session.board_update_report().is_none());
    assert!(session.apply(APPLY_UPDATE, &json!({"plan_token":new["plan_token"],"expected_revision":session.revision()})).is_err());
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Equal project IDs, revisions and even the same Arc do not authorize replay in
/// another independently opened session or after Undo/Redo/reopen.
#[test]
fn edits_history_reopen_and_independent_sessions_invalidate_old_capabilities() {
    let mut first = initialized();
    let snapshot = first.snapshot().unwrap();
    let mut second = Session::default();
    let mut third = Session::default();
    second.open_snapshot(snapshot.clone());
    third.open_snapshot(snapshot.clone());
    assert_eq!(second.revision(), third.revision());
    let foreign = plan(&mut second);
    let own = plan(&mut third);
    assert!(third.apply(APPLY_UPDATE, &json!({"plan_token":foreign["plan_token"],"expected_revision":third.revision()})).is_err());
    assert_eq!(third.board_update_report().unwrap(), own);
    let cached = plan(&mut first);
    let footprint = first.project().unwrap().board.footprints()[0].id;
    edit(&mut first, SET_FOOTPRINT_TRANSFORM, json!({"footprint":format!("footprint-{footprint}"),"x_nm":1_000_000,"y_nm":2_000_000,"rotation":90}));
    assert!(first.board_update_report().is_none());
    assert!(first.apply(APPLY_UPDATE, &json!({"plan_token":cached["plan_token"],"expected_revision":first.revision()})).is_err());
    let cached = plan(&mut first);
    first.apply("edit.undo", &json!({})).unwrap();
    first.apply("edit.redo", &json!({})).unwrap();
    assert!(first.board_update_report().is_none());
    assert!(first.apply(APPLY_UPDATE, &json!({"plan_token":cached["plan_token"],"expected_revision":first.revision()})).is_err());
    let cached = plan(&mut first);
    first.open_snapshot(first.snapshot().unwrap());
    assert!(first.apply(APPLY_UPDATE, &json!({"plan_token":cached["plan_token"],"expected_revision":first.revision()})).is_err());
}

/// Successful no-op acceptance consumes authority but preserves bytes, accepted
/// capture identity, snapshot identity, revision and history.
#[test]
fn noop_apply_does_not_persist_preview_capture_or_create_history() {
    let mut session = initialized();
    let snapshot = session.snapshot().unwrap();
    let old_source = snapshot.board.baseline.as_ref().unwrap().source.clone();
    let report = plan(&mut session);
    let revision = session.revision();
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"]}));
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.project().unwrap().board.baseline.as_ref().unwrap().source, old_source);
    assert!(session.board_update_report().is_none());
    assert!(session.apply(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"expected_revision":revision})).is_err());
}

/// Save-name adoption can replace an immutable input without changing numeric
/// revision, so that lifecycle path must also revoke a cached capability.
#[test]
fn saved_name_adoption_invalidates_preview_at_the_same_revision() {
    let mut session = initialized();
    let report = plan(&mut session);
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let renamed = Arc::new(snapshot.renamed("Saved board").unwrap());
    assert!(session.adopt_saved_name(&snapshot, &renamed));
    assert_eq!(session.revision(), revision);
    assert!(session.cached_board_update().is_none());
    assert!(session.apply(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"expected_revision":revision})).is_err());
}

/// Pending placed choices persist independently of accepted geometry, then Apply
/// keeps placement ID/pose and adopts exactly the reviewed package/mapping.
#[test]
fn desired_package_roundtrip_then_atomic_apply_preserves_placement_pose() {
    let mut session = initialized();
    let ids: Vec<_> = session.project().unwrap().components.keys().copied().collect();
    let original = session.project().unwrap().board.footprints()[0].clone();
    let replacement = session.project().unwrap().board.assignments[&ids[1]].clone();
    edit(
        &mut session,
        ASSIGN_FOOTPRINT,
        json!({"component":format!("component-{}",ids[0]),"library":replacement.library,
        "definition":replacement.definition,"definition_revision":replacement.definition_revision,"mapping":{"1":"2","2":"1"}}),
    );
    assert_eq!(session.project().unwrap().board.footprints()[0].definition, original.definition);
    assert_eq!(session.inspect()["project"]["board"]["assignments"][0]["pending_update"], true);
    let pending = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(
        std::str::from_utf8(&pending[&crate::persistence::test_board_path(&pending)]).unwrap().contains(crate::persistence::CURRENT_BOARD_FORMAT)
    );
    let reopened = decode_documents(&pending).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), pending);
    assert_eq!(encode_documents(decode_packed(&encode_packed(reopened.clone()).unwrap()).unwrap().project).unwrap(), pending);
    let mut bad = pending.clone();
    let old_header = std::str::from_utf8(&bad[&crate::persistence::test_board_path(&bad)])
        .unwrap()
        .replace(crate::persistence::CURRENT_BOARD_FORMAT, "pcbcraft-board/10");
    bad.insert(crate::persistence::test_board_path(&bad), old_header.into_bytes());
    assert!(decode_documents(&bad).is_err());
    session.open_snapshot(reopened);
    assert!(session.board_update_report().is_none());
    let report = plan(&mut session);
    let detail = &report["component_details"][format!("component-{}", ids[0])];
    assert_eq!(detail["accepted"]["package"]["definition"], "resistor-0402");
    assert_eq!(detail["proposed"]["package"]["definition"], "resistor-0603");
    let before_apply = session.snapshot().unwrap();
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"]}));
    let changed = &session.project().unwrap().board.footprints()[0];
    assert_eq!((changed.id, changed.x_nm, changed.y_nm, changed.rotation), (original.id, original.x_nm, original.y_nm, original.rotation));
    assert_eq!(changed.definition, "resistor-0603");
    assert_eq!(changed.mapping.as_ref().unwrap()["1"], "2");
    assert_eq!(session.project().unwrap().board.baseline.as_ref().unwrap().source.capture_id.to_string(), report["source"]["capture_id"]);
    let applied = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(
        std::str::from_utf8(&applied[&crate::persistence::test_board_path(&applied)]).unwrap().contains(crate::persistence::CURRENT_BOARD_FORMAT)
    );
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), encode_documents(before_apply).unwrap());
    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), applied);
    assert_eq!(encode_documents(decode_documents(&applied).unwrap()).unwrap(), applied);
}

/// Selecting the accepted choice after a pending replacement actually resets
/// intent; an existing footprint match must not short-circuit that authored edit.
#[test]
fn resetting_desired_intent_restores_the_accepted_package_bytes() {
    let mut session = initialized();
    let ids: Vec<_> = session.project().unwrap().components.keys().copied().collect();
    let original = session.project().unwrap().board.assignments[&ids[0]].clone();
    let replacement = session.project().unwrap().board.assignments[&ids[1]].clone();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    for choice in [replacement, original] {
        edit(
            &mut session,
            ASSIGN_FOOTPRINT,
            json!({"component":format!("component-{}",ids[0]),"library":choice.library,
            "definition":choice.definition,"definition_revision":choice.definition_revision,"mapping":choice.mapping}),
        );
    }
    assert!(!session.project().unwrap().board.has_pending_package_intent(session.project().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// First forwarding leaves new parts unplaced; later connectivity and removal
/// changes affect the accepted board only after their current preview is applied.
#[test]
fn fresh_forward_addition_connectivity_and_removal_share_one_apply_path() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut session, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let id = *session.project().unwrap().components.keys().next().unwrap();
    let blocked = plan(&mut session);
    assert_eq!(blocked["can_apply"], false);
    let before = session.snapshot().unwrap();
    assert!(session.apply(APPLY_UPDATE, &json!({"plan_token":blocked["plan_token"],"expected_revision":session.revision()})).is_err());
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    let definition = super::super::super::definition::basic_components("resistor-0402").unwrap();
    edit(
        &mut session,
        ASSIGN_FOOTPRINT,
        json!({"component":format!("component-{id}"),"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
    );
    let ready = plan(&mut session);
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":ready["plan_token"]}));
    assert!(session.project().unwrap().board.footprints().is_empty());
    assert!(session.project().unwrap().board.baseline.is_some());
    edit(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":format!("component-{id}"),"x_nm":0,"y_nm":0}));
    edit(&mut session, PLACE_RESISTOR, json!({"x_nm":10_000_000,"y_nm":0}));
    let new_id = *session.project().unwrap().components.keys().next_back().unwrap();
    edit(
        &mut session,
        ASSIGN_FOOTPRINT,
        json!({"component":format!("component-{new_id}"),"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
    );
    assert!(
        session
            .apply(
                PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":format!("component-{new_id}"),"x_nm":5_000_000,"y_nm":0,"expected_revision":session.revision()})
            )
            .is_err()
    );
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"2"}}));
    assert!(session.project().unwrap().board.baseline.as_ref().unwrap().nets.is_empty());
    let ready = plan(&mut session);
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":ready["plan_token"]}));
    assert_eq!(session.project().unwrap().board.baseline.as_ref().unwrap().nets.len(), 1);
    assert!(!session.project().unwrap().board.by_component.contains_key(&new_id));
    edit(&mut session, DELETE_SYMBOL, json!({"symbol":symbols[0]}));
    assert_eq!(session.project().unwrap().board.footprints().len(), 1);
    let ready = plan(&mut session);
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":ready["plan_token"]}));
    assert!(session.project().unwrap().board.footprints().is_empty());
    assert!(!session.project().unwrap().board.baseline.as_ref().unwrap().components.contains_key(&id));
}

/// Revalidation catches an invalid cached candidate without any partial physical
/// mutation. Runtime cache entries are never client-supplied project documents.
#[test]
fn failed_candidate_validation_is_atomic_and_uninitialized_legacy_is_explicit() {
    let mut legacy = super::super::tests::fixture();
    let before = legacy.snapshot().unwrap();
    assert!(legacy.execute(PREVIEW_UPDATE, &json!({"expected_revision":legacy.revision()})).is_err());
    assert!(Arc::ptr_eq(&before, &legacy.snapshot().unwrap()));
    let mut session = initialized();
    let symbol = session.project().unwrap().symbols[0].id();
    edit(&mut session, DELETE_SYMBOL, json!({"symbol":symbol}));
    let report = plan(&mut session);
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let Some(ReviewSlot::Eco(plan)) = session.update_plan.as_mut() else { panic!("missing native ECO preview") };
    assert!(matches!(plan.payload, Payload::LegacyLazy));
    plan.compared.proposed.components.values_mut().next().unwrap().package.as_mut().unwrap().mapping.insert("1".into(), "INVALID".into());
    assert!(session.checked_eco_candidate().is_none());
    let Some(ReviewSlot::Eco(plan)) = &session.update_plan else { panic!("missing captured inputs") };
    let native = apply_candidate(&snapshot, &plan.compared.accepted, &plan.compared.proposed).unwrap_err();
    let before = encode_documents(snapshot.clone()).unwrap();
    let history = (session.undo.len(), session.redo.len());
    use crate::board::relations::{
        probes::{Op, trace},
        tests::Observe,
    };
    let observer: Arc<Observe> = Arc::default();
    session.observe_edits(Some(observer.clone()));
    let (result, ops) = trace(|| session.apply(APPLY_UPDATE, &json!({"plan_token":report["plan_token"],"expected_revision":revision})));
    assert_eq!(ops, [Op::BuildEco]);
    assert_eq!(result.unwrap_err().to_string(), native);
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert!(observer.0.lock().unwrap().is_empty());
    assert!(session.checked_eco_candidate().is_none());
}

/// Counting serialization stops before oversized complete reports can be cached.
#[test]
fn complete_report_limit_is_enforced_without_retaining_payload() {
    let mut writer = ReportSize { bytes: MAX_PREVIEW_BYTES - 1, limit: MAX_PREVIEW_BYTES };
    writer.write_all(b"x").unwrap();
    assert!(writer.write_all(b"x").is_err());
    assert_eq!(writer.bytes, MAX_PREVIEW_BYTES);
}

mod eligibility;
mod relink;
