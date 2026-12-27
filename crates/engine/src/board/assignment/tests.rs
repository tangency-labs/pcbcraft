use super::*;
mod placement_pose;
mod schematic_only;
use crate::{
    PLACE_RESISTOR,
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
};

/// Start with an unassigned component; callers must explicitly choose every terminal mapping.
fn fixture() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true,})).unwrap();
    s.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":1})).unwrap();
    s
}

/// Use a deliberately swapped map so tests detect accidental matching by pin number.
fn choice(s: &Session) -> Value {
    json!({"component":"component-1", "library":"basic-components", "definition":"resistor-0402",
        "definition_revision":4,"mapping":{"1":"2","2":"1"},"expected_revision":s.revision()})
}

/// Assignment creates no board geometry or object ID; it survives offline folder/archive reopen
/// and placement consumes only its pinned data. Undo distinguishes choosing from placing.
#[test]
fn assignment_and_placement_are_independent_offline_transactions() {
    let mut s = fixture();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let component = s.inspect()["project"]["components"][0]["id"].clone();
    let mut params = choice(&s);
    params["component"] = component.clone();
    s.apply(ASSIGN_FOOTPRINT, &params).unwrap();
    assert!(s.project().unwrap().board.footprints().is_empty());
    let assigned = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(
        std::str::from_utf8(&assigned[&crate::persistence::test_board_path(&assigned)]).unwrap().contains(crate::persistence::CURRENT_BOARD_FORMAT)
    );
    assert_eq!(encode_documents(decode_documents(&assigned).unwrap()).unwrap(), assigned);
    let mut encoder = crate::persistence::DocumentsEncoder::new(s.snapshot().unwrap());
    let mut steps = 0;
    loop {
        steps += 1;
        assert!(steps < 100);
        if let Some(documents) = encoder.step(1).unwrap() {
            assert_eq!(documents, assigned);
            break;
        }
    }
    let mut deleted = Session::default();
    deleted.open_snapshot(s.snapshot().unwrap());
    deleted.apply(crate::DELETE_SYMBOL, &json!({"symbol":"symbol-2","expected_revision":deleted.revision()})).unwrap();
    assert!(deleted.project().unwrap().board.assignments.is_empty());
    assert!(deleted.project().unwrap().board.definitions.is_empty());
    let reopened = decode_packed(&encode_packed(s.snapshot().unwrap()).unwrap()).unwrap().project;
    assert_eq!(encode_documents(reopened.clone()).unwrap(), assigned);
    let mut restored = Session::default();
    restored.open_snapshot(reopened);
    let placement = json!({"component":component,"x_nm":2_540_000,"y_nm":-1_270_000,"expected_revision":restored.revision()});
    restored.apply(PLACE_ASSIGNED_FOOTPRINT, &placement).unwrap();
    let stored = restored.inspect();
    assert_eq!(stored["project"]["board"]["footprints"][0]["mapping"], params["mapping"]);
    assert_eq!(stored["project"]["board"]["footprints"][0]["x_nm"], 2_540_000);
    assert_eq!(stored["project"]["schematic"], s.inspect()["project"]["schematic"]);
    restored.apply("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&decode_documents(&assigned).unwrap(), &restored.snapshot().unwrap());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Missing/duplicated terminals or pads, stale edits and unknown component/board/source IDs
/// cannot pin data or consume history. Already placed packages cannot be silently remapped.
#[test]
fn assignment_failures_are_atomic_and_placed_remaps_require_review() {
    let mut s = fixture();
    let mut params = choice(&s);
    params["component"] = s.inspect()["project"]["components"][0]["id"].clone();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    for (field, value) in [
        ("mapping", json!({"1":"1","2":"1"})),
        ("mapping", json!({"1":"1"})),
        ("component", json!("component-999")),
        ("library", json!("missing")),
        ("definition_revision", json!(0)),
        ("board", json!("00000000-0000-0000-0000-000000000001")),
        ("expected_revision", json!(0)),
    ] {
        let mut invalid = params.clone();
        invalid[field] = value;
        assert!(s.apply(ASSIGN_FOOTPRINT, &invalid).is_err());
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
    s.apply(ASSIGN_FOOTPRINT, &params).unwrap();
    let rev = s.revision();
    params["expected_revision"] = json!(rev);
    s.apply(ASSIGN_FOOTPRINT, &params).unwrap();
    assert_eq!(s.revision(), rev);
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":params["component"],"x_nm":0,"y_nm":0,"expected_revision":rev})).unwrap();
    let placed = encode_documents(s.snapshot().unwrap()).unwrap();
    params["expected_revision"] = json!(s.revision());
    params["mapping"] = json!({"1":"1","2":"2"});
    assert!(s.apply(ASSIGN_FOOTPRINT, &params).is_err());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), placed);
    let mut corrupt: Value = serde_json::from_slice(&placed[&crate::persistence::test_board_path(&placed)]).unwrap();
    corrupt["assignments"][0]["mapping"] = params["mapping"].clone();
    let mut invalid = placed.clone();
    invalid.insert(crate::persistence::test_board_path(&invalid), serde_json::to_vec(&corrupt).unwrap());
    assert!(decode_documents(&invalid).is_err());
    corrupt["format"] = json!("pcbcraft-board/6");
    invalid.insert(crate::persistence::test_board_path(&invalid), serde_json::to_vec(&corrupt).unwrap());
    assert!(decode_documents(&invalid).is_err());
}

/// An original domain fixture pins a package absent from this build's source catalog. Encoding
/// and reopening it uses production serializers, and later placement never consults a source.
#[test]
fn unavailable_source_is_not_needed_for_pinned_assignment_or_placement() {
    let mut s = fixture();
    let mut params = choice(&s);
    params["component"] = s.inspect()["project"]["components"][0]["id"].clone();
    s.apply(ASSIGN_FOOTPRINT, &params).unwrap();
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let mut definition = board.definitions.values().next().unwrap().as_ref().clone();
    definition.library = "offline-fixture".into();
    definition.id = "custom-passive".into();
    definition.revision = 19;
    board.definitions.clear();
    board.definitions.insert(definition.key(), Arc::new(definition));
    let assigned = board.assignments.values_mut().next().unwrap();
    assigned.library = "offline-fixture".into();
    assigned.definition = "custom-passive".into();
    assigned.definition_revision = 19;
    assert!(super::definition::basic_components("custom-passive").is_none());
    let bytes = encode_documents(Arc::new(project)).unwrap();
    s.open_snapshot(decode_documents(&bytes).unwrap());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":params["component"],"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.inspect()["project"]["board"]["footprints"][0]["definition_revision"], 19);
    s.apply(crate::DELETE_SYMBOL, &json!({"symbol":"symbol-2","expected_revision":s.revision()})).unwrap();
    assert!(s.project().unwrap().board.assignments.is_empty());
    assert!(s.project().unwrap().board.definitions.is_empty());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().board.assignments.len(), 1);
}

/// Hierarchy and assignments share the incremental writer without sharing ownership: assigning
/// a child component changes only board data, while deleting its sheet removes its package.
#[test]
fn child_sheet_assignment_round_trips_and_deletes_with_its_component() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true,})).unwrap();
    s.apply(crate::hierarchy::CREATE_CHILD, &json!({"name":"Child","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    s.apply(
        crate::hierarchy::ADD_LABEL,
        &json!({"sheet":child.id(),"name":"IN","direction":"input","x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(PLACE_RESISTOR, &json!({"sheet":child.id(),"x_nm":10_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut params = choice(&s);
    params["component"] = s.inspect()["project"]["components"][0]["id"].clone();
    s.apply(ASSIGN_FOOTPRINT, &params).unwrap();
    let assigned = encode_documents(s.snapshot().unwrap()).unwrap();
    for (path, bytes) in &before {
        if !path.ends_with("board.json") {
            assert_eq!(assigned.get(path), Some(bytes), "{path}");
        }
    }
    let mut writer = crate::persistence::DocumentsEncoder::new(s.snapshot().unwrap());
    let mut streamed = None;
    for _ in 0..500 {
        if let Some(done) = writer.step(1).unwrap() {
            streamed = Some(done);
            break;
        }
    }
    assert_eq!(streamed, Some(assigned.clone()));
    s.open_snapshot(decode_packed(&encode_packed(s.snapshot().unwrap()).unwrap()).unwrap().project);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), assigned);
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":params["component"],"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let placed = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&placed).unwrap()).unwrap(), placed);
    s.apply(crate::sheets::DELETE_SHEET, &json!({"sheet":child.id(),"expected_revision":s.revision()})).unwrap();
    let project = s.project().unwrap();
    assert!(project.board.assignments.is_empty());
    assert!(project.board.footprints().is_empty());
    assert!(project.board.definitions.is_empty());
    decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), placed);
}

/// Authored alphanumeric pads survive assignment, placement, cross-probing and offline encoding.
/// Missing pads and duplicate mappings still reject atomically before geometry is placed.
#[test]
fn alphanumeric_pad_ids_roundtrip_through_assignment_and_board_views() {
    let mut s = fixture();
    let mut definition = definition::basic_components("resistor-0402").unwrap().as_ref().clone();
    definition.library = "authoring-test".into();
    definition.id = "alpha-pads".into();
    definition.pads[0].number = "A1".into();
    definition.pads[1].number = "B_2".into();
    definition.validate().unwrap();
    let mut project = s.project().unwrap().clone();
    Arc::make_mut(&mut project.board).definitions.insert(definition.key(), Arc::new(definition.clone()));
    s.open_snapshot(Arc::new(project));
    let component = s.inspect()["project"]["components"][0]["id"].clone();
    let params = json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"B_2","2":"A1"},"expected_revision":s.revision()});
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    for mapping in [json!({"1":"A1","2":"A1"}), json!({"1":"A1","2":"MISSING"}), json!({"1":"A1","2":"bad pad"})] {
        let mut bad = params.clone();
        bad["mapping"] = mapping;
        assert!(s.apply(ASSIGN_FOOTPRINT, &bad).is_err());
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
    s.apply(ASSIGN_FOOTPRINT, &params).unwrap();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":2_540_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let snapshot = s.snapshot().unwrap();
    let target = snapshot.board_target().unwrap();
    let f = snapshot.board_view(target).unwrap().footprints().next().unwrap();
    assert_eq!(f.pads.iter().map(|p| p.number.as_str()).collect::<Vec<_>>(), ["A1", "B_2"]);
    assert!(f.pads.iter().all(|p| p.copper.is_some()));
    for terminal in snapshot.all_symbols().flat_map(|s| s.terminals()) {
        let pad = snapshot.pad_for_terminal(terminal).unwrap();
        assert_eq!(pad.inspect()["pad"], if terminal.number() == "1" { "B_2" } else { "A1" });
        assert_eq!(snapshot.terminal_for_pad(pad.on_board(target.board)), Some(terminal));
        assert!(snapshot.pad_position(pad).is_some());
    }
    let docs = encode_documents(snapshot.clone()).unwrap();
    let reopened = decode_documents(&docs).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), docs);
    assert_eq!(reopened.board_view(target).unwrap().footprints().next().unwrap().pads, f.pads);
    assert_eq!(encode_documents(decode_packed(&encode_packed(snapshot.clone()).unwrap()).unwrap().project).unwrap(), docs);
    assert!(crate::board::Pad::parse(&f.id, "bad pad").is_none());
}

/// Mappings hold one entry per symbol terminal up to the terminal limit; numeric-looking identifiers
/// retain their spelling instead of aliasing each other through integer conversion.
#[test]
fn mapping_capacity_and_numeric_looking_pad_names_are_preserved() {
    let limit = crate::library::MAX_TERMINALS;
    let mut mapping = serde_json::Map::new();
    for n in 0..limit {
        mapping.insert(format!("P{n}"), json!(format!("A{n}")));
    }
    assert_eq!(crate::board::parse_mapping(&Value::Object(mapping.clone())).unwrap().len(), limit);
    mapping.insert(format!("P{limit}"), json!(format!("A{limit}")));
    assert!(crate::board::parse_mapping(&Value::Object(mapping)).is_none());
    let a = crate::board::Pad::parse("footprint-1", "01").unwrap();
    let b = crate::board::Pad::parse("footprint-1", "1").unwrap();
    assert_ne!(a, b);
    assert_eq!(a.inspect()["pad"], "01");
    assert_eq!(b.inspect()["pad"], "1");
}

/// Build three pinned parts with one existing placement and an accepted update baseline.
fn group_fixture() -> (Session, Vec<String>) {
    group_fixture_of(3)
}

/// `count` assigned parts, the first placed and the rest unplaced, with the update baseline set.
fn group_fixture_of(count: i64) -> (Session, Vec<String>) {
    let mut session = fixture();
    let mut components = Vec::new();
    for index in 0..count {
        if index > 0 {
            session.apply(PLACE_RESISTOR, &json!({"x_nm":index*10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        }
        let component = session.project().unwrap().components().last().unwrap().id();
        let mut params = choice(&session);
        params["component"] = json!(component);
        session.apply(ASSIGN_FOOTPRINT, &params).unwrap();
        components.push(component);
    }
    session
        .apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component":components[0],"x_nm":-50_000_000,"y_nm":25_000_000,"expected_revision":session.revision()}),
        )
        .unwrap();
    session.apply(crate::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    (session, components)
}

/// A group preview is disposable, predicts actual geometry and leaves an unrelated plan token
/// intact. Commit places every new part together; one Undo preserves the pre-existing placement.
#[test]
fn group_placement_preview_commit_history_and_offline_geometry_agree() {
    let (mut session, components) = group_fixture();
    session.apply(crate::PREVIEW_UPDATE, &json!({"expected_revision":session.revision()})).unwrap();
    let token = session.cached_board_update().unwrap().plan_token;
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let params = json!({"components":components[1..],"x_nm":10_000_000,"y_nm":-5_000_000,"rotation":90,"expected_revision":revision});
    let preview = session.preview_footprint_placement(&params).unwrap();
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!(session.cached_board_update().unwrap().plan_token, token);
    let existing = session.inspect()["project"]["board"]["footprints"][0].clone();
    session.apply(PLACE_ASSIGNED_FOOTPRINTS, &params).unwrap();
    assert!(session.revision() > revision);
    assert!(session.revision() >= preview.highest_id());
    assert_eq!(session.inspect()["project"]["board"]["footprints"][0], existing);
    let poses =
        |project: &Project| project.boards().next().unwrap().footprints().map(|f| (f.id, f.component, f.position, f.rotation)).collect::<Vec<_>>();
    assert_eq!(poses(&preview), poses(session.project().unwrap()));
    assert_eq!(poses(&preview).len(), 3);
    assert_ne!(poses(&preview)[1].2, poses(&preview)[2].2);
    let accepted = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&accepted).unwrap()).unwrap(), accepted);
    session.apply("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&before, &session.snapshot().unwrap());
    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), accepted);
}

/// Duplicate, unknown, placed, foreign, out-of-range and stale inputs reject the whole group,
/// including a valid first component. No preview or rejected commit reserves IDs or history.
#[test]
fn group_placement_invalid_requests_never_partially_place_or_consume_ids() {
    let (mut session, components) = group_fixture();
    let before = session.snapshot().unwrap();
    let params = json!({"components":components[1..],"x_nm":0,"y_nm":0,"expected_revision":session.revision()});
    for (field, value) in [
        ("components", json!([])),
        ("components", json!([components[1], components[1]])),
        ("components", json!([components[1], components[0]])),
        ("components", json!([components[1], "component-999999"])),
        ("components", json!(["component-01"])),
        ("components", json!([1])),
        ("board", json!(uuid::Uuid::nil())),
        ("rotation", json!(45)),
        ("x_nm", json!(crate::MAX_CENTER_NM)),
        ("expected_revision", json!(session.revision() - 1)),
    ] {
        let mut invalid = params.clone();
        invalid[field] = value;
        assert!(session.preview_footprint_placement(&invalid).is_err(), "{invalid}");
        assert!(session.apply(PLACE_ASSIGNED_FOOTPRINTS, &invalid).is_err(), "{invalid}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
    let candidate = session.preview_footprint_placement(&params).unwrap();
    session.apply(PLACE_ASSIGNED_FOOTPRINTS, &params).unwrap();
    assert_eq!(session.project().unwrap().highest_id(), candidate.highest_id());
}

/// Desired assignments cannot bypass reviewed update acceptance just because the canvas has
/// a convenient group-placement command. The retained baseline remains the physical authority.
#[test]
fn group_placement_refuses_pending_package_choices() {
    let (mut session, components) = group_fixture();
    let mut change = choice(&session);
    change["component"] = json!(components[1]);
    change["mapping"] = json!({"1":"1","2":"2"});
    session.apply(ASSIGN_FOOTPRINT, &change).unwrap();
    let before = session.snapshot().unwrap();
    let params = json!({"components":components[1..],"x_nm":0,"y_nm":0,"expected_revision":session.revision()});
    assert!(session.preview_footprint_placement(&params).is_err());
    assert!(session.apply(PLACE_ASSIGNED_FOOTPRINTS, &params).is_err());
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// A placed part on a board with an accepted update baseline takes a complete map for another
/// package as a pending change (#840). An incomplete map is refused, naming the missing terminal
/// or the missing and unknown pads, and leaves the project and history unchanged.
#[test]
fn placed_part_accepts_complete_package_change_and_names_mapping_errors() {
    let (mut session, components) = group_fixture();
    let other = definition::basic_components("resistor-0603").unwrap();
    let change = |session: &Session, mapping: Value| {
        json!({"component":components[0], "library":other.library, "definition":other.id,
            "definition_revision":other.revision, "mapping":mapping, "expected_revision":session.revision()})
    };
    for (mapping, expected) in [
        (json!({"1":"1"}), "missing terminal 2"),
        (json!({"1":"1","2":"1"}), "Pad 1 is mapped more than once"),
        (json!({"1":"1","2":"3"}), "missing pad 2; unknown pad 3"),
    ] {
        let before = session.snapshot().unwrap();
        let error = session.apply(ASSIGN_FOOTPRINT, &change(&session, mapping)).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("Map every terminal and pad exactly once"), "{error}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
    let revision = session.revision();
    session.apply(ASSIGN_FOOTPRINT, &change(&session, json!({"1":"1","2":"2"}))).unwrap();
    assert_eq!(session.revision(), revision + 1);
    let project = session.project().unwrap();
    let id: u64 = components[0].strip_prefix("component-").unwrap().parse().unwrap();
    let assignment = &project.board.assignments[&id];
    assert_eq!(assignment.key(), other.key());
    assert!(assignment.pending_update(project));
}

/// Defaults are suggestions, not assignments: matching IDs cover named or unnamed terminals,
/// incompatible/unknown inputs stay unresolved, and an exact saved custom map takes precedence.
#[test]
fn footprint_mapping_defaults_preserve_saved_choices_without_authoring_edits() {
    let mut session = fixture();
    let component = session.project().unwrap().components().next().unwrap().id();
    let package = definition::basic_components("resistor-0402").unwrap();
    let before = session.snapshot().unwrap();
    assert_eq!(
        session.project().unwrap().default_footprint_mapping(&component, &package),
        Some(BTreeMap::from([("1".into(), "1".into()), ("2".into(), "2".into())]))
    );
    assert!(session.project().unwrap().default_footprint_mapping("component-999999", &package).is_none());
    assert!(session.project().unwrap().default_footprint_mapping("component-01", &package).is_none());
    assert!(session.project().unwrap().default_footprint_mapping(&component, &definition::basic_components("sot23").unwrap()).is_none());
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    let mut params = choice(&session);
    params["component"] = json!(component);
    session.apply(ASSIGN_FOOTPRINT, &params).unwrap();
    assert_eq!(
        session.project().unwrap().default_footprint_mapping(&component, &package),
        Some(BTreeMap::from([("1".into(), "2".into()), ("2".into(), "1".into())]))
    );
}

/// Exact catalog data accounts for the two supported starter LED symbol revisions' polarity;
/// unrelated two-pad packages receive ordinary numeric defaults instead of being left empty.
#[test]
fn named_pin_defaults_use_revision_qualified_library_mappings() {
    for revision in [1, 2] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        let symbol = session.libraries().symbol("basic-components", "led", revision).unwrap();
        let digest = crate::library::sources::symbol_digest(&symbol).unwrap();
        session
            .apply(
                crate::PLACE_SYMBOL,
                &json!({"library":"basic-components","definition":"led","definition_revision":revision,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        let component = session.project().unwrap().components().next().unwrap().id();
        let project = session.project().unwrap();
        assert_eq!(project.components().next().unwrap().definition.revision(), revision);
        assert_eq!(
            project.default_footprint_mapping(&component, &definition::basic_components("led-0402").unwrap()),
            Some(BTreeMap::from([("1".into(), "2".into()), ("2".into(), "1".into())]))
        );
        assert_eq!(
            project.default_footprint_mapping(&component, &definition::basic_components("capacitor-0402").unwrap()),
            Some(BTreeMap::from([("1".into(), "1".into()), ("2".into(), "2".into())]))
        );
        assert!(project.footprint_assignments().is_empty());
    }
}

/// Identical symmetric footprints keep the uniform grid pitch (twice the extent plus the gap),
/// while one large footprint widens only its own column and row instead of every cell.
#[test]
fn group_grid_sizes_each_column_and_row_by_its_own_footprints() {
    let square = |half: i64| Bounds { min_x: -half, max_x: half, min_y: -half, max_y: half };
    let uniform = grid_offsets(&[square(1_000_000); 5]);
    assert_eq!(uniform, vec![(0, 0), (4_000_000, 0), (8_000_000, 0), (0, 4_000_000), (4_000_000, 4_000_000)]);
    // Nine parts in three columns; the first is 100 mm wide and 20 mm tall, off-center to the right.
    let mut bounds = vec![square(500_000); 9];
    bounds[0] = Bounds { min_x: -10_000_000, max_x: 90_000_000, min_y: -10_000_000, max_y: 10_000_000 };
    let offsets = grid_offsets(&bounds);
    assert_eq!(offsets[1], (90_000_000 + GROUP_GAP_NM + 500_000, 0));
    assert_eq!(offsets[2].0 - offsets[1].0, 500_000 + GROUP_GAP_NM + 500_000);
    assert_eq!(offsets[3], (0, 10_000_000 + GROUP_GAP_NM + 500_000));
    assert_eq!(offsets[6].1 - offsets[3].1, 500_000 + GROUP_GAP_NM + 500_000);
    // A uniform cell sized by the largest extent would put the third column 2 * 182 mm out.
    assert!(offsets[2].0 < 100_000_000);
}

/// Graphic bounds cover the stroke's ink, not just its centreline, so thick off-centre artwork
/// keeps the gap between neighbours.
#[test]
fn group_grid_spaces_stroked_graphics_by_their_ink() {
    let mm = |v: i64| v * 1_000_000;
    let at = |x: i64, y: i64| Point { x_nm: x, y_nm: y };
    // A 20 mm line right of the origin, drawn 5 mm wide. By centreline alone the bounds are 0..20 mm
    // and the second footprint lands 22 mm along, so the 5 mm strokes would overlap by 3 mm.
    let line = [at(0, 0), at(mm(20), 0)];
    let stroked = footprint_bounds([], [(&line[..], mm(5))]);
    assert_eq!(stroked, Bounds { min_x: -mm(5) / 2, max_x: mm(20) + mm(5) / 2, min_y: -mm(5) / 2, max_y: mm(5) / 2 });
    let offsets = grid_offsets(&[stroked; 2]);
    assert_eq!(offsets[1], (mm(27), 0));
    // The inked edges are exactly the gap apart.
    let (first_right, second_left) = (stroked.max_x, offsets[1].0 + stroked.min_x);
    assert_eq!(second_left - first_right, GROUP_GAP_NM);
    // An odd stroke width rounds the half outward; no stroke and a non-positive one add nothing.
    assert_eq!(footprint_bounds([], [(&line[..], 3)]).max_x, mm(20) + 2);
    for stroke in [0, -4] {
        assert_eq!(footprint_bounds([], [(&line[..], stroke)]), Bounds { min_x: 0, max_x: mm(20), min_y: 0, max_y: 0 });
    }
    // Pad lands count as given, alongside the graphics.
    let with_pad = footprint_bounds([at(-mm(3), -mm(1)), at(-mm(1), mm(1))], [(&line[..], mm(5))]);
    assert_eq!((with_pad.min_x, with_pad.min_y, with_pad.max_y), (-mm(3), -mm(5) / 2, mm(5) / 2));
    // Identical symmetric footprints now grow by one stroke width over a centreline pitch.
    let square = [at(-mm(1), -mm(1)), at(mm(1), -mm(1)), at(mm(1), mm(1)), at(-mm(1), mm(1))];
    let outline = footprint_bounds([], [(&square[..], 200_000)]);
    assert_eq!(grid_offsets(&[outline; 2])[1].0, mm(2) + GROUP_GAP_NM + 200_000);
}

/// `group_fixture` with every pinned footprint given a 20 mm silkscreen line to the right of
/// its origin, drawn 5 mm wide: thick, off-centre ink.
fn stroked_group_fixture() -> (Session, Vec<String>) {
    let (mut session, components) = group_fixture();
    let mut project = (*session.snapshot().unwrap()).clone();
    let board = Arc::make_mut(&mut project.board);
    for definition in board.definitions.values_mut() {
        Arc::make_mut(definition).silkscreen =
            vec![definition::SilkPath { points: vec![Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 20_000_000, y_nm: 0 }], closed: false }];
    }
    board.silkscreen = Some(super::super::silkscreen::Settings::new(10_000_000, 5_000_000, 250_000, Default::default()).unwrap());
    session.open_snapshot(Arc::new(project));
    (session, components)
}

/// The inked extent of one placed footprint in board coordinates, measured independently of
/// the layout code: pad copper, and every technical graphic and projected user artwork point
/// grown by half the width it is drawn with (the default silkscreen width when a silkscreen
/// graphic has none).
fn inked_box(footprint: &super::super::view::FootprintView<'_>) -> [i64; 4] {
    let mut ink = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    let mut add = |point: Point, half: i64| {
        ink = [ink[0].min(point.x_nm - half), ink[1].min(point.y_nm - half), ink[2].max(point.x_nm + half), ink[3].max(point.y_nm + half)];
    };
    for pad in &footprint.pads {
        for land in pad.copper_lands() {
            land.bounds_points().into_iter().for_each(|point| add(point, 0));
        }
    }
    for graphic in &footprint.graphics {
        let default = if graphic.purpose == definition::GraphicPurpose::Silkscreen { super::super::fabrication::DEFAULT_SILK_NM } else { 0 };
        let half = (graphic.stroke_nm.unwrap_or(default) + 1) / 2;
        graphic.points.iter().for_each(|&point| add(point, half));
    }
    for artwork in &footprint.user_graphics {
        let half = (artwork.stroke_nm.max(0) + 1) / 2;
        artwork.points.iter().for_each(|&point| add(point, half));
    }
    ink
}

/// The inked boxes of the group's footprints, in `components` order.
fn group_ink(project: &Project, components: &[String]) -> Vec<[i64; 4]> {
    let board = project.boards().next().unwrap();
    components.iter().map(|component| inked_box(&board.footprints().find(|f| f.component.as_str() == component.as_str()).unwrap())).collect()
}

/// Off-centre footprints with thick strokes keep exactly the 2 mm gap between their inked outer
/// edges, both in the canvas preview (the layout at the origin, which the canvas only turns and
/// moves) and in the placed group at another anchor and rotation (review of #1821). By
/// centrelines alone the 5 mm strokes would overlap by 3 mm.
#[test]
fn stroked_off_centre_group_keeps_the_gap_between_inked_edges_in_preview_and_placement() {
    let (mut session, components) = stroked_group_fixture();
    let group = &components[1..];
    // The canvas preview: the engine layout at anchor (0, 0), unturned. Two parts form one row.
    let origin = json!({"components":group,"x_nm":0,"y_nm":0,"expected_revision":session.revision()});
    let preview = session.preview_footprint_placement(&origin).unwrap();
    let ink = group_ink(&preview, group);
    assert!(ink[0][2] - ink[0][0] >= 25_000_000, "the thick line is inside the inked width: {ink:?}");
    assert_eq!(ink[1][0] - ink[0][2], GROUP_GAP_NM, "preview: {ink:?}");
    // The placed group, a quarter turn at another anchor: the row now runs up the board (-Y).
    let (x, y) = (10_000_000, -5_000_000);
    let turned = json!({"components":group,"x_nm":x,"y_nm":y,"rotation":90,"expected_revision":session.revision()});
    session.apply(PLACE_ASSIGNED_FOOTPRINTS, &turned).unwrap();
    let ink = group_ink(session.project().unwrap(), group);
    assert_eq!(ink[0][1] - ink[1][3], GROUP_GAP_NM, "placed: {ink:?}");
    // The placed group is the preview turned about the anchor and moved, as the canvas draws it.
    let board = |project: &Project| {
        let board = project.boards().next().unwrap();
        group.iter().map(|c| board.footprints().find(|f| f.component.as_str() == c.as_str()).unwrap().position).collect::<Vec<_>>()
    };
    let moved: Vec<_> = board(&preview)
        .into_iter()
        .map(|p| {
            let (dx, dy) = super::super::rotate(p.x_nm, p.y_nm, 90);
            Point { x_nm: x + dx, y_nm: y + dy }
        })
        .collect();
    assert_eq!(board(session.project().unwrap()), moved);
}

/// A group that runs past the coordinate range names its size, its anchor and the side it crossed.
#[test]
fn group_placement_out_of_range_names_size_and_direction() {
    let (session, components) = group_fixture();
    for (x, y, rotation, side) in [
        (crate::MAX_CENTER_NM, 0, 0, "+X (right)"),
        // A counterclockwise quarter turn sends the second column up (-Y), a half turn left.
        (0, -crate::MAX_CENTER_NM, 90, "-Y (up)"),
        (-crate::MAX_CENTER_NM, 0, 180, "-X (left)"),
        (0, crate::MAX_CENTER_NM, 270, "+Y (down)"),
    ] {
        let params = json!({"components":components[1..],"x_nm":x,"y_nm":y,"rotation":rotation,"expected_revision":session.revision()});
        let error = session.preview_footprint_placement(&params).unwrap_err().to_string();
        assert!(error.contains("2 footprints from anchor") && error.contains(" mm span ") && error.contains(side), "{rotation}: {error}");
    }
}

/// User layer artwork counts in a footprint's group bounds like its technical graphics: each
/// pinned footprint carries a 20 mm fabrication line to the left of its origin, drawn 5 mm wide,
/// and the inked edges of neighbours stay exactly 2 mm apart in the preview layout and in the
/// placed group (review of #1821).
#[test]
fn group_bounds_include_projected_user_artwork() {
    use crate::{
        board::{
            definition::USER_ARTWORK_FORMAT,
            user_artwork::{Artwork, LayerRef, LocalSide, TechnicalPurpose},
        },
        library_graphics::{Fill, Geometry, Graphic},
    };
    let (mut session, components) = group_fixture();
    // The artwork projects onto the board's fabrication layers.
    session
        .apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    let mut project = (*session.snapshot().unwrap()).clone();
    for definition in Arc::make_mut(&mut project.board).definitions.values_mut() {
        let definition = Arc::make_mut(definition);
        definition.format = USER_ARTWORK_FORMAT.to_owned();
        definition.layer_artwork.push(Artwork::Shape {
            layer: LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Mounting },
            shape: Graphic {
                geometry: Geometry::Line { from: Point { x_nm: 0, y_nm: 0 }, to: Point { x_nm: -20_000_000, y_nm: 0 } },
                stroke_nm: 5_000_000,
                fill: Fill::None,
            },
        });
    }
    session.open_snapshot(Arc::new(project));
    let group = &components[1..];
    let origin = json!({"components":group,"x_nm":0,"y_nm":0,"expected_revision":session.revision()});
    let preview = session.preview_footprint_placement(&origin).unwrap();
    let board = preview.boards().next().unwrap();
    let artwork = |component: &String| board.footprints().find(|f| f.component.as_str() == component.as_str()).unwrap().user_graphics.len();
    assert!(group.iter().all(|component| artwork(component) > 0), "the artwork is projected");
    let ink = group_ink(&preview, group);
    assert!(ink[0][2] - ink[0][0] >= 25_000_000, "the artwork is inside the inked width: {ink:?}");
    assert_eq!(ink[1][0] - ink[0][2], GROUP_GAP_NM, "preview: {ink:?}");
    let placed = json!({"components":group,"x_nm":-50_000_000,"y_nm":20_000_000,"expected_revision":session.revision()});
    session.apply(PLACE_ASSIGNED_FOOTPRINTS, &placed).unwrap();
    let ink = group_ink(session.project().unwrap(), group);
    assert_eq!(ink[1][0] - ink[0][2], GROUP_GAP_NM, "placed: {ink:?}");
}

/// A group that crosses the coordinate range when laid out at the origin, as the Update PCB
/// handoff first previews it, can start centred on the origin instead and keeps its layout
/// there: 36 footprints with 200 mm wide outlines put six columns 202 mm apart, so the last
/// column's origin would be at 1,010 mm from the origin (review of #1821).
#[test]
fn a_group_too_wide_for_the_origin_previews_centred_with_the_same_layout() {
    let (mut session, components) = group_fixture_of(37);
    let mut project = (*session.snapshot().unwrap()).clone();
    let board = Arc::make_mut(&mut project.board);
    for definition in board.definitions.values_mut() {
        Arc::make_mut(definition).silkscreen =
            vec![definition::SilkPath { points: vec![Point { x_nm: -97_500_000, y_nm: 0 }, Point { x_nm: 97_500_000, y_nm: 0 }], closed: false }];
    }
    board.silkscreen = Some(super::super::silkscreen::Settings::new(10_000_000, 5_000_000, 250_000, Default::default()).unwrap());
    session.open_snapshot(Arc::new(project));
    let group = &components[1..];
    let at = |x: i64, y: i64, revision: u64| json!({"components":group,"x_nm":x,"y_nm":y,"expected_revision":revision});
    let error = session.preview_footprint_placement(&at(0, 0, session.revision())).unwrap_err().to_string();
    assert!(error.contains("36 footprints from anchor") && error.contains("+X (right)"), "{error}");

    let anchor = session.centred_group_anchor(&at(0, 0, session.revision())).unwrap();
    assert_eq!(anchor.x_nm, -505_000_000, "half the 1,010 mm origin span");
    assert!(anchor.y_nm < 0);
    let relative = |project: &Project, anchor: Point| {
        let board = project.boards().next().unwrap();
        group
            .iter()
            .map(|c| board.footprints().find(|f| f.component.as_str() == c.as_str()).unwrap().position)
            .map(|p| (p.x_nm - anchor.x_nm, p.y_nm - anchor.y_nm))
            .collect::<Vec<_>>()
    };
    let centred = session.preview_footprint_placement(&at(anchor.x_nm, anchor.y_nm, session.revision())).unwrap();
    let elsewhere = Point { x_nm: -600_000_000, y_nm: 0 };
    let moved = session.preview_footprint_placement(&at(elsewhere.x_nm, elsewhere.y_nm, session.revision())).unwrap();
    assert_eq!(relative(&centred, anchor), relative(&moved, elsewhere), "the layout doesn't depend on the anchor");
    assert_eq!(relative(&centred, anchor)[5].0, 1_010_000_000);
    session.apply(PLACE_ASSIGNED_FOOTPRINTS, &at(anchor.x_nm, anchor.y_nm, session.revision())).unwrap();
    assert_eq!(relative(session.project().unwrap(), anchor), relative(&centred, anchor));
}
