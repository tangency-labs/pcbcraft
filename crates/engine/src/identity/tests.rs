use super::*;

/// Count physical nodes, not references, across a set of tables retained by current and Undo.
fn nodes(tables: &[ObjectIds]) -> usize {
    /// Visit each allocation once, including shared branches reached through several snapshots.
    fn visit(node: &Arc<IdNode>, seen: &mut BTreeSet<usize>) {
        if seen.insert(Arc::as_ptr(node) as usize)
            && let IdNode::Branch(children) = node.as_ref()
        {
            for child in children.iter().flatten() {
                visit(child, seen);
            }
        }
    }
    let mut seen = BTreeSet::new();
    for table in tables {
        for root in table.roots.iter().flatten() {
            visit(root, &mut seen);
        }
    }
    seen.len()
}

/// Counter digits, including zero and u64::MAX, and all seven kinds address separate leaves.
/// Removing every leaf prunes the current tree, while a shared old snapshot stays unchanged.
#[test]
fn radix_paths_keep_kind_and_counter_boundaries_separate() {
    let counters = [0, 1, 15, 16, 255, 256, 1 << 32, u64::MAX - 1, u64::MAX];
    let mut table = ObjectIds::default();
    for (i, key) in Kind::ALL.into_iter().flat_map(|kind| counters.map(|counter| (kind, counter))).enumerate() {
        table.set(key, Some(Uuid::from_u128(i as u128 + 1)));
    }
    let saved = table.clone();
    assert_eq!(table.len, counters.len() * Kind::ALL.len());
    for (i, key) in Kind::ALL.into_iter().flat_map(|kind| counters.map(|counter| (kind, counter))).enumerate() {
        let id = Uuid::from_u128(i as u128 + 1);
        assert_eq!(table.get(key), Some(id));
        assert_eq!(table.resolve(id), Some(key));
        table.set(key, Some(id));
        assert_eq!(table.len, counters.len() * Kind::ALL.len() - i);
        table.set(key, None);
        assert_eq!(table.get(key), None);
        assert_eq!(table.resolve(id), None);
        assert_eq!(saved.get(key), Some(id));
        assert_eq!(saved.resolve(id), Some(key));
    }
    assert!(!table.stored());
    assert!(table.reverse.is_none());
    assert_eq!(nodes(&[table]), 0);
}

/// A single-key edit retains at most seventeen additional radix nodes per snapshot instead
/// of copying the live table; dropping history leaves only nodes reachable from current ids.
#[test]
fn undo_shares_unchanged_counter_paths() {
    let mut table = ObjectIds::default();
    for counter in 1..=4096 {
        table.set((Kind::Symbol, counter), Some(Uuid::from_u128(counter as u128)));
    }
    let baseline = nodes(&[table.clone()]);
    let mut history = vec![table.clone()];
    for counter in 1..=crate::MAX_HISTORY as u64 {
        table.set((Kind::Symbol, counter), Some(Uuid::from_u128(10000 + counter as u128)));
        history.push(table.clone());
    }
    let retained = nodes(&history);
    assert!(retained <= baseline + 17 * crate::MAX_HISTORY, "{baseline} -> {retained}");
    assert_eq!(history[0].get((Kind::Symbol, 1)), Some(Uuid::from_u128(1)));
    assert_eq!(table.get((Kind::Symbol, 1)), Some(Uuid::from_u128(10001)));
    drop(history);
    assert_eq!(nodes(&[table]), baseline);
    println!("identity nodes: current={baseline}, retained={retained}; node_payload_bytes={}", std::mem::size_of::<IdNode>());
    println!(
        "identity header bytes={}; upstream part-instance bytes={}, symbol-placement bytes={}",
        std::mem::size_of::<ObjectIds>(),
        std::mem::size_of::<crate::schematic::PartInstance>(),
        std::mem::size_of::<crate::schematic::SymbolPlacement>()
    );
}

/// Historical churn beyond the Undo limit cannot accumulate tombstones in the current table.
#[test]
fn deleted_counter_paths_do_not_accumulate() {
    let mut table = ObjectIds::default();
    let mut history = std::collections::VecDeque::new();
    for counter in 1..=100_000 {
        let key = (Kind::NetLabel, counter);
        table.set(key, Some(Uuid::from_u128(counter as u128)));
        history.push_back(table.clone());
        table.set(key, None);
        history.push_back(table.clone());
        while history.len() > crate::MAX_HISTORY {
            history.pop_front();
        }
        assert_eq!(table.len, 0);
        assert!(table.roots.iter().all(Option::is_none));
    }
    assert_eq!(nodes(&history.into_iter().collect::<Vec<_>>()), 17 * (crate::MAX_HISTORY / 2));
}

/// Selection normalization must resolve each UUID from the snapshot's index without visiting
/// unrelated schematic collections. Exercise the editor boundary, excluding fixture setup.
#[test]
fn window_selection_resolves_a_thousand_uuids_at_two_project_sizes() {
    use crate::Session;
    use serde_json::json;

    for count in [1000_u64, 10_000] {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let mut project = Project::clone(session.project().unwrap());
        let table = Arc::make_mut(&mut project.object_ids);
        for counter in 1..=count {
            table.set((Kind::Wire, counter), Some(Uuid::from_u128(u128::from(counter))));
        }
        let selected: Vec<_> = (1..=count).step_by((count / 1000) as usize).collect();
        let expected: Vec<_> = selected.iter().map(|n| format!("wire-{n}")).collect();
        let params = json!({"items":{"wires":selected.iter().map(|&n| Uuid::from_u128(u128::from(n))).collect::<Vec<_>>()}});
        let start = std::time::Instant::now();
        let resolved = project.window_selection_handles("view.select", &params, AddressMode::UuidOnly).unwrap();
        let elapsed = start.elapsed();
        assert_eq!(resolved["items"]["wires"], json!(expected));
        eprintln!("{count} indexed wires, normalize 1000 selected UUIDs: {elapsed:?}");
    }
}

/// The public gesture commit must not inspect IDs on an unrelated sheet. A subsequent small
/// add/delete also exercises the incremental allocator, not just the unchanged-key path.
#[test]
fn live_uuid_edits_skip_unrelated_sheet_id_collections() {
    use crate::{MOVE_SYMBOL, PLACE_RESISTOR, Session, schematic::Point, sheets::CREATE_SHEET};
    use serde_json::json;

    const UNRELATED: u64 = 2048;
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let sheet = session.project().unwrap().sheet_target().id();
    session.apply(PLACE_RESISTOR, &json!({"sheet":sheet,"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    session.apply(CREATE_SHEET, &json!({"name":"Unrelated","expected_revision":session.revision()})).unwrap();
    // Bulk seed the unrelated collection once, before observing real command-path visits.
    let small = session.snapshot().unwrap();
    let mut large = Project::clone(&small);
    let sample_symbol = small.symbols()[0].clone();
    let sample_part = small.component(&sample_symbol).unwrap().clone();
    let start = 1000;
    let mut placed = Vec::with_capacity(UNRELATED as usize);
    for i in 0..UNRELATED {
        let id = start + i * 2;
        let mut part = sample_part.clone();
        part.ordinal = id;
        part.reference_number = id as usize;
        part.reference = format!("R{id}");
        large.insert_component(part);
        let mut symbol = sample_symbol.clone();
        symbol.ordinal = id + 1;
        symbol.component = id;
        symbol.position = Point { x_nm: (i % 64) as i64 * 5_080_000, y_nm: (i / 64) as i64 * 5_080_000 };
        Arc::make_mut(&mut large.units).insert((id, symbol.unit.clone()), symbol.ordinal);
        placed.push(symbol);
    }
    Arc::make_mut(&mut large.sheets)[1].symbols = Arc::new(placed);
    large.assign_object_ids(Some(&small)).unwrap();
    let unrelated = large.object_uuid(Kind::PartInstance, start).unwrap();
    session.open_snapshot(Arc::new(large));
    let before = session.snapshot().unwrap();
    let symbol = before.symbols()[0].ordinal;
    let uuid = before.object_uuid(Kind::Symbol, symbol).unwrap();
    let revision = session.revision();
    KEY_VISITS.set(0);
    session.apply(MOVE_SYMBOL, &json!({"sheet":sheet,"symbol":uuid,"x_nm":2_540_000,"y_nm":0,"expected_revision":revision})).unwrap();
    assert!(KEY_VISITS.get() <= 2, "geometry commit visited {} schematic identity keys", KEY_VISITS.get());
    let moved = session.snapshot().unwrap();
    assert_eq!(moved.symbols()[0].position.x_nm, 2_540_000);
    assert!(Arc::ptr_eq(&moved.object_ids, &before.object_ids));
    assert_eq!(moved.resolve_object_uuid(uuid), Some((Kind::Symbol, symbol)));
    assert!(Arc::ptr_eq(&moved.sheets[1].symbols, &before.sheets[1].symbols));
    assert_eq!(moved.components.len(), UNRELATED as usize + 1);

    KEY_VISITS.set(0);
    session.apply(PLACE_RESISTOR, &json!({"sheet":sheet,"x_nm":25_400_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    assert!(KEY_VISITS.get() <= 12, "allocation visited {} schematic identity keys", KEY_VISITS.get());
    let added = session.snapshot().unwrap();
    let added_key = (Kind::Symbol, added.symbols()[1].ordinal);
    let added_uuid = added.object_ids.get(added_key).unwrap();
    assert_ne!(added_uuid, uuid);
    assert_eq!(added.resolve_object_uuid(added_uuid), Some(added_key));
    let added_part = added.symbols()[1].component;
    let added_part_uuid = added.object_uuid(Kind::PartInstance, added_part).unwrap();
    assert_eq!(added.resolve_object_uuid(added_part_uuid), Some((Kind::PartInstance, added_part)));
    assert_eq!(added.resolve_object_uuid(unrelated), Some((Kind::PartInstance, start)));
    assert_eq!(added.board_target(), before.board_target());

    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().resolve_object_uuid(added_uuid), None);
    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().resolve_object_uuid(added_uuid), Some(added_key));
    KEY_VISITS.set(0);
    session.apply(crate::DELETE_SYMBOL, &json!({"sheet":sheet,"symbol":added_uuid,"expected_revision":session.revision()})).unwrap();
    assert!(KEY_VISITS.get() <= 12, "deletion visited {} schematic identity keys", KEY_VISITS.get());
    assert_eq!(session.project().unwrap().resolve_object_uuid(added_uuid), None);
    assert_eq!(session.project().unwrap().resolve_object_uuid(added_part_uuid), None);
    assert_eq!(session.project().unwrap().resolve_object_uuid(unrelated), Some((Kind::PartInstance, start)));
}

#[test]
fn parse_handle_requires_canonical_positive_display_handles() {
    assert_eq!(Kind::Symbol.parse_handle("symbol-1"), Some(1));
    assert_eq!(Kind::Symbol.parse_handle("symbol-9999"), Some(9999));
    assert_eq!(Kind::Symbol.parse_handle(&format!("symbol-{}", crate::MAX_OBJECT_ID)), Some(crate::MAX_OBJECT_ID));
    let overflow = format!("symbol-{}", crate::MAX_OBJECT_ID + 1);
    for malformed in
        ["symbol-0", "symbol-02", "symbol-0002", "symbol-+2", "symbol--2", "symbol-", "symbol-2a", "symbol- 2", "wire-2", overflow.as_str()]
    {
        assert_eq!(Kind::Symbol.parse_handle(malformed), None, "{malformed}");
    }
}

/// With no project open, valid schematic UUIDs and derived net-anchor UUIDs return `unavailable`
/// under both API 1 and API 2 (matching display handles under API 1), while API 2 still refuses
/// display handles and counter-owned anchors with `invalid_params`.
#[test]
fn no_project_uuid_and_net_anchor_commands_return_unavailable() {
    use crate::{DELETE_WIRE, Session, nets};
    use serde_json::json;

    let uuid = Uuid::from_u128(1).to_string();
    let project_id = Uuid::from_u128(2).to_string();
    let scope_id = Uuid::from_u128(3).to_string();
    let occurrence_id = Uuid::from_u128(4).to_string();
    let anchor = |object: serde_json::Value| {
        json!({
            "target": {
                "kind": "derived",
                "anchor": {
                    "kind": "terminal",
                    "project": project_id,
                    "scope": {"kind": "schematic", "id": scope_id},
                    "occurrence": occurrence_id,
                    "object": object,
                    "terminal": "1"
                }
            }
        })
    };

    for mode in [AddressMode::HandleOrUuid, AddressMode::UuidOnly] {
        let mut session = Session::default();
        let before = session.inspect();
        session.set_address_mode(mode);

        let wire_uuid = session.apply(DELETE_WIRE, &json!({"wire": uuid, "expected_revision": 0})).unwrap_err();
        assert!(matches!(wire_uuid, CommandError::Unavailable(_)), "mode {mode:?}: {wire_uuid:?}");
        assert_eq!(wire_uuid.code().as_str(), "unavailable");

        let net_uuid = session.execute(nets::INSPECT_APPEARANCE, &anchor(json!(uuid))).unwrap_err();
        assert!(matches!(net_uuid, CommandError::Unavailable(_)), "mode {mode:?}: {net_uuid:?}");
        assert_eq!(net_uuid.code().as_str(), "unavailable");

        let wire_handle = session.apply(DELETE_WIRE, &json!({"wire": "wire-1", "expected_revision": 0})).unwrap_err();
        let net_counter = session.execute(nets::INSPECT_APPEARANCE, &anchor(json!(1))).unwrap_err();
        if mode == AddressMode::HandleOrUuid {
            assert!(matches!(wire_handle, CommandError::Unavailable(_)), "mode {mode:?}: {wire_handle:?}");
            assert!(matches!(net_counter, CommandError::Unavailable(_)), "mode {mode:?}: {net_counter:?}");
        } else {
            assert!(matches!(wire_handle, CommandError::InvalidParams(_)), "mode {mode:?}: {wire_handle:?}");
            assert!(matches!(net_counter, CommandError::InvalidParams(_)), "mode {mode:?}: {net_counter:?}");
        }
        assert_eq!(session.inspect(), before);
    }
}
