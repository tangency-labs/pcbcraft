use super::*;
use crate::SET_SYMBOL_FIELDS;

/// Stable IDs win; only exact, unique, annotated references can recover a lost link.
#[test]
fn designator_pairing_distinguishes_ambiguous_and_ineligible_links() {
    use crate::board::update::relink::unique_designators;
    for (entries, expected) in [
        (vec![(1, "R1")], vec![("R1", Some(1))]),
        (vec![(1, "R1"), (2, "R1"), (3, "R1")], vec![("R1", None)]),
        (vec![(1, "R1"), (2, "r1")], vec![("R1", Some(1)), ("r1", Some(2))]),
        (vec![(1, "R?")], vec![]),
    ] {
        assert_eq!(unique_designators(entries), expected.into_iter().collect());
    }
    for (reference, relink) in [("R1", true), ("r1", false), ("R9", false)] {
        let mut session = initialized();
        let [old, stable]: [u64; 2] = session.project().unwrap().components.keys().copied().collect::<Vec<_>>().try_into().unwrap();
        let new = replace_part(&mut session, old, reference);
        let report = recovery(&mut session);
        let changes = report["changes"]["components"].as_array().unwrap();
        assert!(!changes.iter().any(|row| row["component"] == stable));
        assert_eq!(changes.iter().any(|row| row["kind"] == "relinked" && row["component"] == new), relink);
        assert_eq!(changes.iter().any(|row| row["kind"] == "removed" && row["component"] == old), !relink);
    }
}

/// Recreate a captured part through ordinary commands with the same annotation but a fresh ID.
fn replace_part(session: &mut Session, old: u64, reference: &str) -> u64 {
    let symbol = session.project().unwrap().symbols.iter().find(|symbol| symbol.component == old).unwrap();
    let (id, x_nm, y_nm) = (symbol.id(), symbol.position.x_nm, symbol.position.y_nm);
    edit(session, DELETE_SYMBOL, json!({"symbol":id}));
    edit(session, PLACE_RESISTOR, json!({"x_nm":x_nm,"y_nm":y_nm}));
    let new = *session.project().unwrap().components.last_key_value().unwrap().0;
    let symbol = session.project().unwrap().symbols.iter().find(|symbol| symbol.component == new).unwrap().id();
    edit(session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":"1k","rotation":0}));
    new
}

/// Review the opt-in recovery mode and prove that its response is a dry run.
fn recovery(session: &mut Session) -> Value {
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let report = session.execute(PREVIEW_UPDATE, &json!({"expected_revision":revision,"relink_by_designator":true})).unwrap();
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    report["board_update_preview"].clone()
}

/// Connect two live parts through their actual stable symbol IDs.
fn connect(session: &mut Session, ids: [u64; 2]) {
    let [first, second] = ids.map(|id| session.project().unwrap().symbols.iter().find(|symbol| symbol.component == id).unwrap().id());
    edit(session, CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"1"},"to":{"symbol":second,"terminal":"1"}}));
}

/// Attach an authored net label to a real terminal, not a generated display name.
fn name_net(session: &mut Session, id: u64) {
    let project = session.project().unwrap();
    let symbol = project.symbols.iter().find(|symbol| symbol.component == id).unwrap();
    let terminal = symbol.terminals().into_iter().find(|terminal| terminal.number() == "1").unwrap();
    let at = project.terminal_position(terminal).unwrap();
    edit(session, crate::net_labels::ADD, json!({"name":"RECOVERED","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
}

/// Both stripped links recover without add/remove rows; placement, accepted nets and undo survive.
#[test]
fn relink_recovers_every_stripped_id_without_additions_or_removals() {
    let mut session = super::super::super::tests::fixture();
    let old: [u64; 2] = session.project().unwrap().components.keys().copied().collect::<Vec<_>>().try_into().unwrap();
    connect(&mut session, old);
    name_net(&mut session, old[0]);
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    assert_eq!(session.project().unwrap().board.baseline.as_ref().unwrap().net_name(0).as_deref(), Some("RECOVERED"));
    let physical = session.project().unwrap().board.footprints().to_vec();
    let new = [replace_part(&mut session, old[0], "R1"), replace_part(&mut session, old[1], "R2")];
    connect(&mut session, new);
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    session.open_snapshot(decode_documents(&before).unwrap());
    let ordinary = plan(&mut session);
    assert_eq!(ordinary["changes"]["components"].as_array().unwrap().len(), 4);
    assert_eq!(ordinary["changes"]["components"][0]["kind"], "added");
    assert_eq!(ordinary["changes"]["components"][3]["kind"], "removed");
    let report = recovery(&mut session);
    assert_eq!(
        report["changes"]["components"],
        json!([
            {"kind":"relinked","previous_part_instance":old[0],"component":new[0]},
            {"kind":"relinked","previous_part_instance":old[1],"component":new[1]}
        ])
    );
    assert_eq!(report["changes"]["removed_nets"], json!([]));
    assert_eq!(report["changes"]["added_nets"], json!([]));
    assert_eq!(report["changes"]["blockers"], json!([]));
    assert_eq!(report["removal_safety"]["parts"], json!([]));
    // Read-only comparison uses stable IDs, without adopting or replacing the opt-in plan.
    let snapshot = session.snapshot().unwrap();
    let comparison = crate::board::diff::design::outstanding(&snapshot, snapshot.board_target().unwrap()).unwrap();
    assert_eq!(json!(comparison.changes), ordinary["changes"]);
    assert_eq!(session.board_update_report().unwrap(), report);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    let revision = session.revision();
    let replaced = session.apply(APPLY_UPDATE, &json!({"plan_token":ordinary["plan_token"],"expected_revision":revision})).unwrap_err();
    assert!(replaced.to_string().contains("unknown or replaced board update preview"), "{replaced}");
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"]}));
    assert_eq!(session.revision(), revision + 1);
    let next = session.snapshot().unwrap();
    for (mut expected, id) in physical.into_iter().zip(new) {
        expected.component = id;
        let actual = next.board.footprints().iter().find(|footprint| footprint.component == id).unwrap();
        assert_eq!(actual, &expected);
    }
    assert_eq!(next.board.baseline.as_ref().unwrap().nets[0].terminals.iter().map(|terminal| terminal.component).collect::<Vec<_>>(), new);
    let after = encode_documents(next).unwrap();
    assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);
    assert_eq!(plan(&mut session)["changes"]["components"], json!([]));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// A regenerated display name can be deferred independently of either link.
#[test]
fn relink_preserves_review_of_regenerated_net_display_names() {
    let mut session = super::super::super::tests::fixture();
    let old: [u64; 2] = session.project().unwrap().components.keys().copied().collect::<Vec<_>>().try_into().unwrap();
    connect(&mut session, old);
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let new = [replace_part(&mut session, old[0], "R1"), replace_part(&mut session, old[1], "R2")];
    connect(&mut session, new);
    let report = recovery(&mut session);
    let removed = report["changes"]["removed_nets"].as_array().unwrap();
    let added = report["changes"]["added_nets"].as_array().unwrap();
    assert_eq!((removed.len(), added.len()), (1, 1));
    assert_eq!(removed[0]["terminals"], added[0]["terminals"]);
    assert_eq!(removed[0]["names"], json!([]));
    assert_eq!(added[0]["names"], json!([]));
    assert_ne!(removed[0]["display_name"], added[0]["display_name"]);
    let choices = report["change_choices"].as_array().unwrap();
    assert_eq!(choices.len(), 4);
    let rename = &choices[2]["id"];
    assert_eq!(rename, &choices[3]["id"]);
    assert_ne!(rename, &choices[0]["id"]);
    assert_ne!(rename, &choices[1]["id"]);
    assert_ne!(choices[0]["id"], choices[1]["id"]);
    let physical = session.project().unwrap().board.footprints().to_vec();
    let snapshot = session.snapshot().unwrap();
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[rename]}));
    let board = &session.project().unwrap().board;
    assert_eq!(json!(board.baseline.as_ref().unwrap().nets[0]), removed[0]);
    for (mut expected, id) in physical.into_iter().zip(new) {
        expected.component = id;
        assert_eq!(board.footprints().iter().find(|footprint| footprint.component == id), Some(&expected));
    }
    let residual = plan(&mut session);
    assert_eq!(residual["changes"]["components"], json!([]));
    assert_eq!(residual["changes"]["removed_nets"], report["changes"]["removed_nets"]);
    assert_eq!(residual["changes"]["added_nets"], report["changes"]["added_nets"]);

    session.open_snapshot(snapshot);
    let report = recovery(&mut session);
    let choices = &report["change_choices"];
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[choices[1]["id"],choices[2]["id"]]}));
    let baseline = session.project().unwrap().board.baseline.as_ref().unwrap();
    assert_eq!(baseline.nets[0].terminals.iter().map(|key| key.component).collect::<Vec<_>>(), [old[1], new[0]]);
    assert_eq!(json!(baseline.nets[0].display_name), removed[0]["display_name"]);
}

/// Explicit conflicting package intent does not establish correspondence by name.
#[test]
fn relink_does_not_adopt_a_different_pinned_package() {
    let mut session = initialized();
    let old = *session.project().unwrap().components.first_key_value().unwrap().0;
    let new = replace_part(&mut session, old, "R1");
    let package = crate::board::definition::basic_components("resistor-0603").unwrap();
    edit(
        &mut session,
        ASSIGN_FOOTPRINT,
        json!({"component":format!("component-{new}"),"library":package.library,
            "definition":package.id,"definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
    );
    let report = recovery(&mut session);
    assert_eq!(report["changes"]["components"], json!([{"kind":"added","component":new},{"kind":"removed","component":old}]));
}

/// A valid orphan record with different terminals stays an ordinary update,
/// without preventing an independent matching pair from relinking.
#[test]
fn relink_skips_incompatible_historical_terminals_without_hiding_valid_pairs() {
    let mut session = removal_fixture(3, false);
    let ids: Vec<_> = session.project().unwrap().components.keys().copied().collect();
    let [_, old_valid, old_incompatible]: [u64; 3] = ids.try_into().unwrap();
    let new_valid = replace_part(&mut session, old_valid, "R2");
    let new_incompatible = replace_part(&mut session, old_incompatible, "R3");
    let mut project = session.project().unwrap().clone();
    let baseline = Arc::make_mut(Arc::make_mut(&mut project.board).baseline.as_mut().unwrap());
    let historical = baseline.components.get_mut(&old_incompatible).unwrap();
    historical.terminals[1] = "3".into();
    let mapping = &mut historical.package.as_mut().unwrap().mapping;
    let pad = mapping.remove("2").unwrap();
    mapping.insert("3".into(), pad);
    let saved = encode_documents(Arc::new(project)).unwrap();
    session.open_snapshot(decode_documents(&saved).unwrap());

    let report = recovery(&mut session);
    assert_eq!(
        report["changes"]["components"],
        json!([
            {"kind":"added","component":new_incompatible},
            {"kind":"removed","component":old_incompatible},
            {"kind":"relinked","previous_part_instance":old_valid,"component":new_valid}
        ])
    );
    assert_eq!(report["changes"]["blockers"], json!([{"kind":"missing_package","component":new_incompatible}]));
}

/// Bound the opt-in plan to one row per recovered part on a populated synthetic board.
#[test]
fn relink_review_stays_one_row_per_part_on_a_populated_board() {
    let mut session = removal_fixture(80, false);
    let old: Vec<_> = session.project().unwrap().components.iter().map(|(&id, part)| (id, part.reference.clone())).collect();
    for (id, reference) in old {
        replace_part(&mut session, id, &reference);
    }
    let report = recovery(&mut session);
    let rows = report["changes"]["components"].as_array().unwrap();
    assert_eq!(rows.len(), 80);
    assert!(rows.iter().all(|row| row["kind"] == "relinked"));
    assert_eq!(report["change_choices"].as_array().unwrap().len(), rows.len());
    assert_eq!(report["removal_safety"]["parts"], json!([]));
}

/// A partial Apply gives the accepted unplaced relink a usable assignment, not the deferred one.
#[test]
fn selective_relink_preserves_accepted_unplaced_assignment() {
    let mut session = removal_fixture(4, false);
    let [accepted_old, deferred_old] = ["R3", "R4"].map(|reference| {
        let project = session.project().unwrap();
        let (&id, _) = project.components.iter().find(|(_, part)| part.reference == reference).unwrap();
        assert!(!project.board.by_component.contains_key(&id));
        assert!(project.package_assignments().contains_key(&id));
        id
    });
    let mut expected = session.project().unwrap().package_assignments()[&accepted_old].clone();
    let accepted = replace_part(&mut session, accepted_old, "R3");
    let deferred = replace_part(&mut session, deferred_old, "R4");
    expected.component = accepted;
    let report = recovery(&mut session);
    assert_eq!(
        report["changes"]["components"],
        json!([
            {"kind":"relinked","previous_part_instance":accepted_old,"component":accepted},
            {"kind":"relinked","previous_part_instance":deferred_old,"component":deferred}
        ])
    );
    let choices = &report["change_choices"];
    assert_ne!(choices[0]["id"], choices[1]["id"]);
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[choices[1]["id"]]}));

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    session.open_snapshot(decode_documents(&saved).unwrap());
    let project = session.project().unwrap();
    assert_eq!(project.package_assignments().get(&accepted), Some(&expected));
    assert!(!project.package_assignments().contains_key(&deferred));
    let baseline = project.board.baseline.as_ref().unwrap();
    assert!(baseline.components.contains_key(&accepted));
    assert!(baseline.components.contains_key(&deferred_old));
    assert!(!baseline.components.contains_key(&accepted_old));
    assert!(!baseline.components.contains_key(&deferred));
    let assignments = project.footprint_assignments();
    let accepted_label = json!(format!("component-{accepted}"));
    let assignment = assignments.iter().find(|row| row["component"] == accepted_label).unwrap();
    assert_eq!(assignment["placed"], false);
    assert_eq!(assignment["pending_update"], false);

    let residual = plan(&mut session);
    assert_eq!(residual["changes"]["components"], json!([{"kind":"added","component":deferred},{"kind":"removed","component":deferred_old}]));
    assert_eq!(residual["changes"]["blockers"], json!([{"kind":"missing_package","component":deferred}]));
}

/// Partial Apply restores the placed relink's assignment without moving its footprint or touching the deferred link.
#[test]
fn selective_relink_preserves_accepted_placed_assignment() {
    let mut session = initialized();
    let [accepted_old, deferred_old]: [u64; 2] = session.project().unwrap().components.keys().copied().collect::<Vec<_>>().try_into().unwrap();
    let project = session.project().unwrap();
    let old_index = project.board.by_component[&accepted_old];
    let mut footprint = project.board.footprints()[old_index].clone();
    let deferred_footprint = project.board.footprints()[project.board.by_component[&deferred_old]].clone();
    let mut expected = project.package_assignments()[&accepted_old].clone();
    let accepted = replace_part(&mut session, accepted_old, "R1");
    let deferred = replace_part(&mut session, deferred_old, "R2");
    footprint.component = accepted;
    expected.component = accepted;

    let report = recovery(&mut session);
    assert_eq!(
        report["changes"]["components"],
        json!([
            {"kind":"relinked","previous_part_instance":accepted_old,"component":accepted},
            {"kind":"relinked","previous_part_instance":deferred_old,"component":deferred}
        ])
    );
    let choices = &report["change_choices"];
    assert_ne!(choices[0]["id"], choices[1]["id"]);
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[choices[1]["id"]]}));

    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let project = decode_documents(&docs).unwrap();
    assert_eq!(project.package_assignments().get(&accepted), Some(&expected));
    assert!(!project.package_assignments().contains_key(&deferred));
    assert_eq!(project.board.footprints()[project.board.by_component[&accepted]], footprint);
    assert_eq!(project.board.footprints()[project.board.by_component[&deferred_old]], deferred_footprint);
    assert!(!project.board.by_component.contains_key(&accepted_old));
    assert!(!project.board.by_component.contains_key(&deferred));
}

/// Turning off a relink leaves its prior ID, package and accepted connectivity intact.
#[test]
fn relink_choice_can_be_deferred_with_dependent_net_changes() {
    let mut session = super::super::super::tests::fixture();
    let old: [u64; 2] = session.project().unwrap().components.keys().copied().collect::<Vec<_>>().try_into().unwrap();
    connect(&mut session, old);
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let new = [replace_part(&mut session, old[0], "R1"), replace_part(&mut session, old[1], "R2")];
    let independent = stage_parts(&mut session, 1, true)[0];
    let report = recovery(&mut session);
    let changes = report["changes"]["components"].as_array().unwrap();
    assert_eq!(changes[0]["component"], independent);
    assert_eq!(changes[1]["component"], new[0]);
    assert_eq!(changes[2]["component"], new[1]);
    let group = &report["change_choices"][1]["id"];
    assert_eq!(group, &report["change_choices"][2]["id"]);
    assert_eq!(group, &report["change_choices"][3]["id"]);
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[group,report["change_choices"][0]["id"]]}));
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    let report = recovery(&mut session);
    let group = &report["change_choices"][1]["id"];
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[group]}));
    let baseline = session.project().unwrap().board.baseline.as_ref().unwrap();
    assert!(baseline.components.contains_key(&independent));
    assert!(old.iter().all(|id| baseline.components.contains_key(id)));
    assert!(new.iter().all(|id| !baseline.components.contains_key(id)));
    assert_eq!(baseline.nets[0].terminals.iter().map(|key| key.component).collect::<Vec<_>>(), old);
    let residual = recovery(&mut session);
    assert_eq!(residual["changes"]["components"].as_array().unwrap().len(), 2);
}

/// Designator relink preserves locked board-only footprints and refuses non-boolean flags cleanly.
#[test]
fn relink_preserves_locked_board_only_footprint() {
    let mut session = initialized();
    let mut snapshot = session.project().unwrap().clone();
    let package = crate::board::definition::basic_components("resistor-0402").unwrap();
    let board_only_id = snapshot.board.footprints().iter().map(|footprint| footprint.id).max().unwrap_or(0) + 1;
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
    snapshot.numeric_id_high_water = Some(snapshot.allocation_high_water());
    let bytes = encode_documents(Arc::new(snapshot)).unwrap();
    session.open_snapshot(decode_documents(&bytes).unwrap());

    let [old_r1, _]: [u64; 2] = session.project().unwrap().components.keys().copied().collect::<Vec<_>>().try_into().unwrap();
    let old_fp_id = session.project().unwrap().board.footprints()[session.project().unwrap().board.by_component[&old_r1]].id;
    let new_r1 = replace_part(&mut session, old_r1, "R1");

    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let bad = session.execute(PREVIEW_UPDATE, &json!({"expected_revision":revision,"relink_by_designator":"yes"})).unwrap_err();
    assert!(matches!(bad, CommandError::InvalidParams(_)), "{bad}");
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert!(session.cached_board_update().is_none());

    let report = recovery(&mut session);
    assert_eq!(report["changes"]["components"], json!([{"kind":"relinked","previous_part_instance":old_r1,"component":new_r1}]));
    edit(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"]}));

    let project = session.snapshot().unwrap();
    let kept = project.board.footprints().iter().find(|footprint| footprint.id == board_only_id).unwrap();
    assert_eq!(kept.component, 0);
    assert_eq!(kept.board_reference.as_deref(), Some("H1"));
    assert!(kept.locked);
    let relinked = &project.board.footprints()[project.board.by_component[&new_r1]];
    assert_eq!(relinked.id, old_fp_id);
    assert!(project.package_assignments().contains_key(&new_r1));
    let roundtrip = decode_documents(&encode_documents(project).unwrap()).unwrap();
    assert!(roundtrip.board.footprints().iter().any(|footprint| footprint.id == board_only_id && footprint.component == 0 && footprint.locked));
    assert_eq!(plan(&mut session)["changes"]["components"], json!([]));
}

/// After accepting independent work, the immediate residual uses the original
/// recovery policy and never converts a deferred relink into add/remove rows.
#[test]
fn apply_residual_preserves_the_reviewed_relink_policy() {
    let mut fixture = initialized();
    let old = *fixture.project().unwrap().components.first_key_value().unwrap().0;
    let new = replace_part(&mut fixture, old, "R1");
    let independent = stage_parts(&mut fixture, 1, true)[0];
    let staged = fixture.snapshot().unwrap();
    for (recover, expected) in [
        (true, json!([{"kind":"relinked","previous_part_instance":old,"component":new}])),
        (false, json!([{"kind":"added","component":new},{"kind":"removed","component":old}])),
    ] {
        let mut session = Session::default();
        session.open_snapshot(staged.clone());
        let proposal = if recover { recovery(&mut session) } else { plan(&mut session) };
        let excluded: Vec<_> = proposal["changes"]["components"]
            .as_array()
            .unwrap()
            .iter()
            .zip(proposal["change_choices"].as_array().unwrap())
            .filter(|(row, _)| row["component"] != independent)
            .map(|(_, choice)| choice["id"].as_u64().unwrap())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let revision = session.revision();
        let result = session
            .execute(APPLY_UPDATE, &json!({"plan_token":proposal["plan_token"],"exclude_changes":excluded,"expected_revision":revision}))
            .unwrap();
        assert_eq!(result["revision"], revision + 1);
        assert_eq!(result["board_update_residual"]["status"], "compared");
        assert_eq!(result["board_update_residual"]["changes"]["components"], expected);
        let baseline = session.project().unwrap().board.baseline.as_ref().unwrap();
        assert!(baseline.components.contains_key(&independent));
        assert!(baseline.components.contains_key(&old));
        assert!(!baseline.components.contains_key(&new));
        assert!(session.cached_board_update().is_none());
    }
}
