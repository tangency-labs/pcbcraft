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
    session
        .apply(MOVE_SYMBOL, &json!({"sheet":sheet,"symbol":format!("symbol-{symbol}"),"x_nm":2_540_000,"y_nm":0,"expected_revision":revision}))
        .unwrap();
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
    session
        .apply(crate::DELETE_SYMBOL, &json!({"sheet":sheet,"symbol":format!("symbol-{}", added_key.1),"expected_revision":session.revision()}))
        .unwrap();
    assert!(KEY_VISITS.get() <= 12, "deletion visited {} schematic identity keys", KEY_VISITS.get());
    assert_eq!(session.project().unwrap().resolve_object_uuid(added_uuid), None);
    assert_eq!(session.project().unwrap().resolve_object_uuid(added_part_uuid), None);
    assert_eq!(session.project().unwrap().resolve_object_uuid(unrelated), Some((Kind::PartInstance, start)));
}
