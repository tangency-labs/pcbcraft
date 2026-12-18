//! Appearance overrides survive topology reconciliation through successor records.

use super::*;

/// Author one net-wide override on a promoted identity through the normal command path.
fn set_appearance(session: &mut Session, id: Uuid, appearance: Appearance) {
    let project = session.project().unwrap();
    let target = serde_json::to_value(ClassTarget::Persistent { project: project.id(), scope: project.net_scope(), net: id }).unwrap();
    apply(session, SET_APPEARANCE, json!({"target":target,"appearance":serde_json::to_value(appearance).unwrap()}));
}

/// A split keeps the source override on both the retained identity and the fresh successor, so
/// every remaining wire still paints with it even though the source network no longer exists.
#[test]
fn split_inherits_the_source_override_on_every_successor() {
    let (mut s, pins) = circuit(4, true);
    let base = connect(&mut s, &pins[0], &pins[1]);
    let middle = connect(&mut s, &pins[1], &pins[2]);
    let tail = connect(&mut s, &pins[2], &pins[3]);
    let original = promote(&mut s, &pins[0]);
    let expected = Appearance { color: Some([10, 20, 30]), width_cp: Some(300) };
    set_appearance(&mut s, original, expected);

    apply(&mut s, crate::DELETE_WIRE, json!({"wire":middle}));
    let child = id_for(&s, &pins[2]);
    assert_ne!(child, original);
    assert_eq!(id_for(&s, &pins[0]), original);
    for id in [original, child] {
        assert_eq!(s.project().unwrap().net_registry.record(id).unwrap().appearance, Some(expected));
        assert!(matches!(s.project().unwrap().net_registry.record(id).unwrap().state, State::Active {}));
    }
    let painted = s.project().unwrap().wire_appearances().unwrap();
    assert_eq!(painted.get(&base), Some(&expected));
    assert_eq!(painted.get(&tail), Some(&expected));
    assert_eq!(painted.len(), 2);
    round_trip(&s);
}

/// Conflicting merge overrides resolve to the contributing source with the lowest UUID, while
/// retired sources keep their own saved appearance as historical evidence.
#[test]
fn merge_conflicting_overrides_follow_the_lowest_source_uuid() {
    let (mut s, pins) = circuit(4, false);
    connect(&mut s, &pins[0], &pins[1]);
    let first = promote(&mut s, &pins[0]);
    let a = Appearance { color: Some([1, 2, 3]), width_cp: None };
    set_appearance(&mut s, first, a);
    connect(&mut s, &pins[2], &pins[3]);
    let second = promote(&mut s, &pins[2]);
    let b = Appearance { color: None, width_cp: Some(400) };
    set_appearance(&mut s, second, b);
    assert_ne!(first, second);

    connect(&mut s, &pins[1], &pins[2]);
    let merged = id_for(&s, &pins[0]);
    assert_ne!(merged, first);
    assert_ne!(merged, second);
    let expected = if first < second { a } else { b };
    let registry = s.project().unwrap().net_registry.clone();
    assert_eq!(registry.record(merged).unwrap().appearance, Some(expected));
    assert_eq!(registry.record(first).unwrap().appearance, Some(a));
    assert_eq!(registry.record(second).unwrap().appearance, Some(b));
    for id in [first, second] {
        assert!(matches!(registry.record(id).unwrap().state, State::Retired { reason: Retirement::Merged, .. }));
    }
    round_trip(&s);
}

/// Split appearance is restored exactly with undo and redo, including the painted wires.
#[test]
fn split_appearance_restores_on_undo_and_redo() {
    let (mut s, pins) = circuit(4, true);
    connect(&mut s, &pins[0], &pins[1]);
    let middle = connect(&mut s, &pins[1], &pins[2]);
    connect(&mut s, &pins[2], &pins[3]);
    let original = promote(&mut s, &pins[0]);
    let expected = Appearance { color: Some([7, 8, 9]), width_cp: Some(175) };
    set_appearance(&mut s, original, expected);

    let before = s.project().unwrap().net_registry.clone();
    let before_wires = s.project().unwrap().wire_appearances().unwrap();
    assert_eq!(before_wires.len(), 3);

    apply(&mut s, crate::DELETE_WIRE, json!({"wire":middle}));
    let after = s.project().unwrap().net_registry.clone();
    let after_wires = s.project().unwrap().wire_appearances().unwrap();
    assert!(after.records.len() > before.records.len());
    assert_eq!(after_wires.len(), 2);

    apply(&mut s, "edit.undo", json!({}));
    assert_eq!(s.project().unwrap().net_registry, before);
    assert_eq!(s.project().unwrap().wire_appearances().unwrap(), before_wires);
    assert_eq!(s.project().unwrap().net_registry.record(original).unwrap().appearance, Some(expected));

    apply(&mut s, "edit.redo", json!({}));
    assert_eq!(s.project().unwrap().net_registry, after);
    assert_eq!(s.project().unwrap().wire_appearances().unwrap(), after_wires);
    let child = id_for(&s, &pins[2]);
    assert_eq!(s.project().unwrap().net_registry.record(child).unwrap().appearance, Some(expected));
}

/// Sources without an override leave successors unstyled; a single override among contributing
/// sources is still carried forward without depending on the unstyled source.
#[test]
fn sources_without_overrides_leave_successors_unstyled() {
    let (mut s, pins) = circuit(4, false);
    connect(&mut s, &pins[0], &pins[1]);
    promote(&mut s, &pins[0]);
    connect(&mut s, &pins[2], &pins[3]);
    promote(&mut s, &pins[2]);
    connect(&mut s, &pins[1], &pins[2]);
    let merged = id_for(&s, &pins[0]);
    assert_eq!(s.project().unwrap().net_registry.record(merged).unwrap().appearance, None);
    assert!(s.project().unwrap().wire_appearances().unwrap().is_empty());

    let (mut s, pins) = circuit(4, false);
    connect(&mut s, &pins[0], &pins[1]);
    let styled = promote(&mut s, &pins[0]);
    let only = Appearance { color: Some([40, 50, 60]), width_cp: None };
    set_appearance(&mut s, styled, only);
    connect(&mut s, &pins[2], &pins[3]);
    promote(&mut s, &pins[2]);
    connect(&mut s, &pins[1], &pins[2]);
    let merged = id_for(&s, &pins[0]);
    assert_eq!(s.project().unwrap().net_registry.record(merged).unwrap().appearance, Some(only));
}

/// Resolve a terminal/label target on a specific sheet to its active persistent net ID.
fn id_on_sheet(session: &Session, sheet: crate::SheetTarget, anchor: &Value) -> Uuid {
    let project = session.project().unwrap();
    let graph = graph::Graph::build(project).unwrap();
    let anchor = graph.target(sheet, anchor).unwrap();
    let index = graph.network(&anchor).unwrap();
    project
        .net_registry
        .records
        .iter()
        .find(|record| matches!(record.state, State::Active {}) && graph.network(&record.primary) == Some(index))
        .unwrap()
        .id
}

/// Place a bundled GND power symbol on `sheet` and return its single terminal target.
fn place_gnd(session: &mut Session, sheet: crate::SheetTarget, x_nm: i64, y_nm: i64) -> Value {
    let definition = session.libraries().latest_symbol("power", "gnd").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        session,
        crate::PLACE_SYMBOL,
        json!({
            "sheet": sheet.id(),
            "library": "power",
            "definition": "gnd",
            "definition_revision": definition.revision(),
            "definition_digest": digest,
            "x_nm": x_nm,
            "y_nm": y_nm,
        }),
    );
    let symbol = session.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().id();
    json!({"symbol": symbol, "terminal": "1"})
}

/// Create a two-sheet board project whose GND net has a terminal primary anchor on sheet 1.
fn two_sheet_gnd_fixture() -> (Session, crate::SheetTarget, crate::SheetTarget, Value, Uuid, Anchor) {
    let mut session = Session::default();
    apply(&mut session, "project.new", json!({"create_board": true}));
    let sheet1 = session.project().unwrap().sheet_target();
    apply(&mut session, crate::PLACE_RESISTOR, json!({"sheet": sheet1.id(), "x_nm": 0, "y_nm": 0}));
    let r1 = session.project().unwrap().for_sheet(sheet1).unwrap().symbols()[0].clone();
    let r1_pin1 = json!({"symbol": r1.id(), "terminal": "1"});
    let at = session.project().unwrap().for_sheet(sheet1).unwrap().terminal_position(r1.terminals()[0]).unwrap();
    let gnd1 = place_gnd(&mut session, sheet1, at.x_nm, at.y_nm + 12_700_000);
    let gnd1_component = session.project().unwrap().for_sheet(sheet1).unwrap().symbols().last().unwrap().component;
    apply(&mut session, crate::DRAW_WIRE, json!({"sheet": sheet1.id(), "from": r1_pin1, "to": gnd1, "bends": []}));
    let gnd_id = id_on_sheet(&session, sheet1, &r1_pin1);
    let primary = session.project().unwrap().net_registry.record(gnd_id).unwrap().primary.clone();
    assert_eq!(primary.kind, AnchorKind::Terminal);
    assert_eq!(primary.object, gnd1_component);
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name": "Second"}));
    let sheet2 = session.project().unwrap().sheets().nth(1).unwrap().target;
    (session, sheet1, sheet2, r1_pin1, gnd_id, primary)
}

/// Issue #913 case (a): T-joining several pins to an anonymous bus wire on a second sheet and
/// joining the GND power symbol last keeps GND's persistent ID, matching joining GND first.
#[test]
fn bus_t_join_keeps_anchored_gnd_id_regardless_of_edit_order() {
    for gnd_first in [true, false] {
        let (mut session, sheet1, sheet2, r1_pin1, gnd_id, primary) = two_sheet_gnd_fixture();
        let mut pins = Vec::new();
        for index in 0..6 {
            let x_nm = index as i64 * 25_400_000;
            apply(&mut session, crate::PLACE_RESISTOR, json!({"sheet": sheet2.id(), "x_nm": x_nm, "y_nm": 25_400_000}));
            let sym = session.project().unwrap().for_sheet(sheet2).unwrap().symbols().last().unwrap().clone();
            let at = session.project().unwrap().for_sheet(sheet2).unwrap().terminal_position(sym.terminals()[0]).unwrap();
            pins.push((json!({"symbol": sym.id(), "terminal": "1"}), at));
        }
        // Horizontal bus wire on sheet 2 at y = 0.
        let bus_start = json!({"x_nm": -25_400_000, "y_nm": 0});
        let bus_end = json!({"x_nm": 152_400_000, "y_nm": 0});
        apply(&mut session, crate::DRAW_WIRE, json!({"sheet": sheet2.id(), "from": bus_start, "to": bus_end, "bends": []}));

        let bus_wire_at = |session: &Session, x_nm: i64| -> String {
            let view = session.project().unwrap().for_sheet(sheet2).unwrap();
            view.wires()
                .iter()
                .find(|wire| {
                    let path = view.wire_path(wire);
                    path.windows(2)
                        .any(|seg| seg[0].y_nm == 0 && seg[1].y_nm == 0 && x_nm > seg[0].x_nm.min(seg[1].x_nm) && x_nm < seg[0].x_nm.max(seg[1].x_nm))
                })
                .unwrap()
                .id()
        };

        let gnd2 = place_gnd(&mut session, sheet2, -12_700_000, 12_700_000);
        let join_gnd = |session: &mut Session| {
            let wire = bus_wire_at(session, -12_700_000);
            apply(
                session,
                crate::DRAW_WIRE,
                json!({"sheet": sheet2.id(), "from": gnd2, "to": {"wire": wire, "at": {"x_nm": -12_700_000, "y_nm": 0}}, "bends": []}),
            );
        };
        let join_pins = |session: &mut Session| {
            for (pin, at) in &pins {
                let wire = bus_wire_at(session, at.x_nm);
                apply(
                    session,
                    crate::DRAW_WIRE,
                    json!({"sheet": sheet2.id(), "from": pin, "to": {"wire": wire, "at": {"x_nm": at.x_nm, "y_nm": 0}}, "bends": []}),
                );
            }
        };

        let before_final = if gnd_first {
            join_gnd(&mut session);
            let snap = session.project().unwrap().net_registry.clone();
            join_pins(&mut session);
            snap
        } else {
            join_pins(&mut session);
            let snap = session.project().unwrap().net_registry.clone();
            join_gnd(&mut session);
            snap
        };

        let after_sheet1 = id_on_sheet(&session, sheet1, &r1_pin1);
        let after_sheet2 = id_on_sheet(&session, sheet2, &pins[0].0);
        assert_eq!(after_sheet1, gnd_id, "gnd_first={gnd_first}: GND ID changed from {gnd_id} to {after_sheet1}");
        assert_eq!(after_sheet2, gnd_id, "gnd_first={gnd_first}: sheet 2 pin did not join GND {gnd_id}");
        assert_eq!(session.project().unwrap().net_registry.record(gnd_id).unwrap().primary, primary);
        round_trip(&session);

        if !gnd_first {
            let after_join = session.project().unwrap().net_registry.clone();
            apply(&mut session, "edit.undo", json!({}));
            assert_eq!(session.project().unwrap().net_registry, before_final);
            apply(&mut session, "edit.redo", json!({}));
            assert_eq!(session.project().unwrap().net_registry, after_join);
        }
    }
}

/// Issue #913 case (b): placing a part whose two GND pins are stacked at one point and then
/// wiring pin 2 to a GND power symbol keeps GND's persistent ID, matching placing GND first.
#[test]
fn stacked_gnd_pins_keep_anchored_gnd_id_regardless_of_edit_order() {
    let library_doc = json!({
        "format": "pcbcraft-library/1",
        "id": "stacked-test",
        "name": "Stacked pin test",
        "license": "MIT OR Apache-2.0"
    });
    let symbol_doc = json!({
        "format": "pcbcraft-symbol/7",
        "id": "quad-stacked-gnd",
        "revision": 1,
        "name": "Quad with stacked GND pins",
        "reference_prefix": "U",
        "default_value": "QUAD",
        "terminals": [
            {"id": "1", "name": "IN", "electrical_type": "input"},
            {"id": "2", "name": "GND", "electrical_type": "power_in"},
            {"id": "3", "name": "OUT", "electrical_type": "output"},
            {"id": "4", "name": "GND", "electrical_type": "power_in"}
        ],
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-2_540_000, -2_540_000], "max_nm": [2_540_000, 2_540_000]}],
            "pins": [
                {"terminal": "1", "at_nm": [-5_080_000, 0]},
                {"terminal": "2", "at_nm": [0, 5_080_000]},
                {"terminal": "3", "at_nm": [5_080_000, 0]},
                {"terminal": "4", "at_nm": [0, 5_080_000]}
            ]
        }]
    });

    for gnd_first in [true, false] {
        let (mut session, sheet1, sheet2, r1_pin1, gnd_id, primary) = two_sheet_gnd_fixture();
        session
            .execute(
                "library.load_source",
                &json!({
                    "source": "stacked-test",
                    "documents": {
                        "library.json": serde_json::to_string(&library_doc).unwrap(),
                        "symbols/quad-stacked-gnd.json": serde_json::to_string(&symbol_doc).unwrap()
                    }
                }),
            )
            .unwrap();
        let definition = session.libraries().symbol("stacked-test", "quad-stacked-gnd", 1).unwrap();
        let digest = crate::library::sources::symbol_digest(&definition).unwrap();

        let (part_pin2, before_wire) = if gnd_first {
            // Workaround order: place GND first, then land the stacked pins directly on GND's pin.
            place_gnd(&mut session, sheet2, 0, 5_080_000);
            apply(
                &mut session,
                crate::PLACE_SYMBOL,
                json!({
                    "sheet": sheet2.id(),
                    "library": "stacked-test",
                    "definition": "quad-stacked-gnd",
                    "definition_revision": 1,
                    "definition_digest": digest,
                    "x_nm": 0,
                    "y_nm": 0
                }),
            );
            let sym = session.project().unwrap().for_sheet(sheet2).unwrap().symbols().last().unwrap().id();
            (json!({"symbol": sym, "terminal": "2"}), None)
        } else {
            // Trigger order: place the stacked-pin part first, then GND, then draw_wire pin 2 -> GND.
            apply(
                &mut session,
                crate::PLACE_SYMBOL,
                json!({
                    "sheet": sheet2.id(),
                    "library": "stacked-test",
                    "definition": "quad-stacked-gnd",
                    "definition_revision": 1,
                    "definition_digest": digest,
                    "x_nm": 0,
                    "y_nm": 0
                }),
            );
            let sym = session.project().unwrap().for_sheet(sheet2).unwrap().symbols().last().unwrap().id();
            let pin2 = json!({"symbol": sym, "terminal": "2"});
            let gnd2 = place_gnd(&mut session, sheet2, 0, 25_400_000);
            let snap = session.project().unwrap().net_registry.clone();
            apply(&mut session, crate::DRAW_WIRE, json!({"sheet": sheet2.id(), "from": pin2, "to": gnd2, "bends": []}));
            (pin2, Some(snap))
        };

        let after_sheet1 = id_on_sheet(&session, sheet1, &r1_pin1);
        let after_sheet2 = id_on_sheet(&session, sheet2, &part_pin2);
        assert_eq!(after_sheet1, gnd_id, "gnd_first={gnd_first}: GND ID changed from {gnd_id} to {after_sheet1}");
        assert_eq!(after_sheet2, gnd_id, "gnd_first={gnd_first}: stacked pin 2 did not join GND {gnd_id}");
        assert_eq!(session.project().unwrap().net_registry.record(gnd_id).unwrap().primary, primary);
        round_trip(&session);

        if let Some(before_wire) = before_wire {
            let after_wire = session.project().unwrap().net_registry.clone();
            apply(&mut session, "edit.undo", json!({}));
            assert_eq!(session.project().unwrap().net_registry, before_wire);
            apply(&mut session, "edit.redo", json!({}));
            assert_eq!(session.project().unwrap().net_registry, after_wire);
        }
    }
}

/// Add a copper zone assigned to persistent net `net_id` on an initialized board.
fn add_zone_on_net(session: &mut Session, net_id: Uuid) {
    let project = session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let layer = board.setup().unwrap().layers().iter().find(|l| l.purpose == crate::board::setup::LayerPurpose::Copper).unwrap().id;
    let target = ClassTarget::Persistent { project: project.id(), scope: project.net_scope(), net: net_id };
    let points = json!([
        {"x_nm": 0, "y_nm": 0},
        {"x_nm": 10_000_000, "y_nm": 0},
        {"x_nm": 10_000_000, "y_nm": 10_000_000},
        {"x_nm": 0, "y_nm": 10_000_000}
    ]);
    apply(session, crate::board::zones::ADD_ZONE, json!({"layer": layer, "points": points, "target": target}));
}

/// An unnamed network carrying authored state (appearance, class binding, or a board zone) is not
/// treated as disposable anonymous geometry: joining it into GND still performs a real merge.
#[test]
fn unnamed_network_with_authored_state_still_merges_with_named_net() {
    #[derive(Clone, Copy, Debug)]
    enum Authored {
        Appearance,
        Class,
        Zone,
    }
    for kind in [Authored::Appearance, Authored::Class, Authored::Zone] {
        let (mut session, sheet1, sheet2, r1_pin1, gnd_id, _) = two_sheet_gnd_fixture();
        if matches!(kind, Authored::Zone) {
            apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2, "resolve_existing_footprints": true}));
        }
        apply(&mut session, crate::PLACE_RESISTOR, json!({"sheet": sheet2.id(), "x_nm": 0, "y_nm": 0}));
        apply(&mut session, crate::PLACE_RESISTOR, json!({"sheet": sheet2.id(), "x_nm": 25_400_000, "y_nm": 0}));
        let syms = session.project().unwrap().for_sheet(sheet2).unwrap().symbols().to_vec();
        let pin_a = json!({"symbol": syms[0].id(), "terminal": "1"});
        let pin_b = json!({"symbol": syms[1].id(), "terminal": "1"});
        apply(&mut session, crate::CONNECT_PINS, json!({"sheet": sheet2.id(), "from": pin_a, "to": pin_b}));
        let anon_id = id_on_sheet(&session, sheet2, &pin_a);
        assert_ne!(anon_id, gnd_id);

        match kind {
            Authored::Appearance => set_appearance(&mut session, anon_id, Appearance { color: Some([10, 20, 30]), width_cp: None }),
            Authored::Class => {
                apply(&mut session, crate::net_classes::CREATE, json!({"name": "Power", "rules": {"clearance_nm": 500_000}}));
                let class_id = session.project().unwrap().net_classes().definitions[0].id;
                let project = session.project().unwrap();
                let target = ClassTarget::Persistent { project: project.id(), scope: project.net_scope(), net: anon_id };
                apply(&mut session, crate::nets::SET_CLASSES, json!({"target": target, "classes": [class_id]}));
            }
            Authored::Zone => add_zone_on_net(&mut session, anon_id),
        }

        let pin_a_at = session.project().unwrap().for_sheet(sheet2).unwrap().terminal_position(syms[0].terminals()[0]).unwrap();
        let gnd2 = place_gnd(&mut session, sheet2, pin_a_at.x_nm, pin_a_at.y_nm + 25_400_000);
        apply(&mut session, crate::DRAW_WIRE, json!({"sheet": sheet2.id(), "from": pin_a, "to": gnd2, "bends": []}));
        let merged = id_on_sheet(&session, sheet1, &r1_pin1);
        assert_ne!(merged, gnd_id, "kind={kind:?}: authored unnamed net must force a real merge");
        assert_ne!(merged, anon_id, "kind={kind:?}: merged net must get a fresh ID");
        let registry = &session.project().unwrap().net_registry;
        for retired in [gnd_id, anon_id] {
            assert!(matches!(
                &registry.record(retired).unwrap().state,
                State::Retired { reason: Retirement::Merged, successors, .. } if successors == &vec![merged]
            ));
        }
        round_trip(&session);
    }
}

/// A board zone on GND stays on the original persistent ID without rewriting the board when an
/// anonymous network joins GND; joining two named nets still merges to a fresh ID; and a local
/// label net also retains its ID when joined by an anonymous network.
#[test]
fn board_zone_and_named_merge_boundaries_hold_for_anonymous_joins() {
    // 1. Board zone on GND keeps its ID and leaves the board Arc untouched when an anonymous pair joins.
    let (mut session, sheet1, sheet2, r1_pin1, gnd_id, primary) = two_sheet_gnd_fixture();
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2, "resolve_existing_footprints": true}));
    add_zone_on_net(&mut session, gnd_id);
    apply(&mut session, crate::PLACE_RESISTOR, json!({"sheet": sheet2.id(), "x_nm": 0, "y_nm": 0}));
    apply(&mut session, crate::PLACE_RESISTOR, json!({"sheet": sheet2.id(), "x_nm": 25_400_000, "y_nm": 0}));
    let syms = session.project().unwrap().for_sheet(sheet2).unwrap().symbols().to_vec();
    let pin_a = json!({"symbol": syms[0].id(), "terminal": "1"});
    let pin_b = json!({"symbol": syms[1].id(), "terminal": "1"});
    apply(&mut session, crate::CONNECT_PINS, json!({"sheet": sheet2.id(), "from": pin_a, "to": pin_b}));
    let anon_id = id_on_sheet(&session, sheet2, &pin_a);
    let pin_a_at = session.project().unwrap().for_sheet(sheet2).unwrap().terminal_position(syms[0].terminals()[0]).unwrap();
    let gnd2 = place_gnd(&mut session, sheet2, pin_a_at.x_nm, pin_a_at.y_nm + 25_400_000);
    let before = session.snapshot().unwrap();
    apply(&mut session, crate::DRAW_WIRE, json!({"sheet": sheet2.id(), "from": pin_a, "to": gnd2, "bends": []}));
    let after = session.snapshot().unwrap();
    assert_eq!(id_on_sheet(&session, sheet1, &r1_pin1), gnd_id);
    assert_eq!(after.board.zones[0].net, gnd_id);
    assert!(Arc::ptr_eq(&before.board, &after.board));
    assert_eq!(after.net_registry.record(gnd_id).unwrap().primary, primary);
    assert!(matches!(
        &after.net_registry.record(anon_id).unwrap().state,
        State::Retired { reason: Retirement::Merged, successors, .. } if successors == &vec![gnd_id]
    ));
    round_trip(&session);

    // 2. Joining two named nets (GND and local label SIG) still produces a fresh merged ID.
    apply(
        &mut session,
        crate::net_labels::ADD,
        json!({"sheet": sheet2.id(), "name": "SIG", "style": "local", "x_nm": pin_a_at.x_nm + 50_800_000, "y_nm": pin_a_at.y_nm + 25_400_000}),
    );
    let label_id = session.project().unwrap().for_sheet(sheet2).unwrap().net_labels().last().unwrap().id;
    let label_target = json!({"net_label": format!("net-label-{label_id}")});
    let sig_id = id_on_sheet(&session, sheet2, &label_target);
    assert_ne!(sig_id, gnd_id);
    apply(&mut session, crate::DRAW_WIRE, json!({"sheet": sheet2.id(), "from": label_target, "to": gnd2, "bends": []}));
    let merged = id_on_sheet(&session, sheet1, &r1_pin1);
    assert_ne!(merged, gnd_id);
    assert_ne!(merged, sig_id);
    assert_eq!(session.project().unwrap().board.zones[0].net, merged);
    round_trip(&session);

    // 3. A locally labelled net also retains its ID when an anonymous 2-pin network joins it.
    let (mut local_s, pins) = circuit(4, false);
    connect(&mut local_s, &pins[0], &pins[1]);
    let at = local_s.project().unwrap().terminal_position(crate::Terminal::parse(&pins[0]).unwrap()).unwrap();
    apply(&mut local_s, crate::net_labels::ADD, json!({"name": "CLK", "style": "local", "x_nm": at.x_nm, "y_nm": at.y_nm}));
    let clk_id = id_for(&local_s, &pins[0]);
    connect(&mut local_s, &pins[2], &pins[3]);
    let anon = id_for(&local_s, &pins[2]);
    connect(&mut local_s, &pins[1], &pins[2]);
    assert_eq!(id_for(&local_s, &pins[0]), clk_id);
    assert_eq!(id_for(&local_s, &pins[3]), clk_id);
    assert!(matches!(
        &local_s.project().unwrap().net_registry.record(anon).unwrap().state,
        State::Retired { reason: Retirement::Merged, successors, .. } if successors == &vec![clk_id]
    ));
    round_trip(&local_s);
}

/// Inspect an electrical intent requirement report for `target` through the command path.
fn inspect_intent_requirement(session: &mut Session, target: &Value) -> Value {
    session.execute(crate::nets::intent::INSPECT, &json!({"version": 1, "target": target})).unwrap()["requirement"].clone()
}

/// Splitting an unnamed net with a disconnected symbol move onto a named net must not drop split
/// lineage: a voltage requirement referencing the unnamed net (from either a net or a net class)
/// must still report `reference_split`, and splitting an unreferenced unnamed net onto a named net
/// must likewise force a fresh merged ID with lineage to both parents.
#[test]
fn disconnected_move_from_unnamed_net_onto_named_net_preserves_split_lineage() {
    // 1. Disconnected move splitting an unnamed net P that is referenced by working voltages on
    //    both a named net Q and a net class C must preserve split lineage so both report reference_split.
    let (mut session, sheet1, sheet2, r1_pin1, gnd_id, _) = two_sheet_gnd_fixture();
    for x in [0_i64, 25_400_000, 50_800_000] {
        apply(&mut session, crate::PLACE_RESISTOR, json!({"sheet": sheet2.id(), "x_nm": x, "y_nm": 0}));
    }
    let syms = session.project().unwrap().for_sheet(sheet2).unwrap().symbols().to_vec();
    let p_pin0 = json!({"symbol": syms[0].id(), "terminal": "1"});
    let p_pin1 = json!({"symbol": syms[1].id(), "terminal": "1"});
    let p_pin2 = json!({"symbol": syms[2].id(), "terminal": "1"});
    apply(&mut session, crate::CONNECT_PINS, json!({"sheet": sheet2.id(), "from": p_pin0, "to": p_pin1}));
    apply(&mut session, crate::CONNECT_PINS, json!({"sheet": sheet2.id(), "from": p_pin1, "to": p_pin2}));

    // Name P briefly so working voltages can select it as a reference, then remove the label so P
    // becomes an unnamed 3-pin network that keeps its persistent ID and external voltage references.
    let p0_at = session.project().unwrap().for_sheet(sheet2).unwrap().terminal_position(syms[0].terminals()[0]).unwrap();
    apply(
        &mut session,
        crate::net_labels::ADD,
        json!({"sheet": sheet2.id(), "name": "REF_P", "style": "local", "x_nm": p0_at.x_nm, "y_nm": p0_at.y_nm}),
    );
    let ref_label_id = session.project().unwrap().for_sheet(sheet2).unwrap().net_labels().last().unwrap().id;
    let p_id = id_on_sheet(&session, sheet2, &p_pin0);

    apply(&mut session, crate::net_labels::ADD, json!({"sheet": sheet2.id(), "name": "HV_Q", "style": "local", "x_nm": 0, "y_nm": 50_800_000}));
    let q_label_id = session.project().unwrap().for_sheet(sheet2).unwrap().net_labels().last().unwrap().id;
    let q_id = id_on_sheet(&session, sheet2, &json!({"net_label": format!("net-label-{q_label_id}")}));

    apply(&mut session, crate::net_classes::CREATE, json!({"name": "HVClass", "rules": {}}));
    let class_id = session.project().unwrap().net_classes().definitions[0].id;

    let project_id = session.project().unwrap().id();
    let scope = session.project().unwrap().net_scope();
    let ref_addr = NetAddress { project: project_id, scope, net: p_id };
    let q_target = json!({"kind": "net", "address": NetAddress { project: project_id, scope, net: q_id }});
    let class_target = json!({"kind": "net_class", "project": project_id, "class": class_id});
    let voltage_intent = json!({
        "working_voltage": {
            "magnitude": {"value": "48", "unit": "V"},
            "basis": "dc",
            "reference": {"kind": "net", "address": ref_addr}
        }
    });
    apply(&mut session, crate::nets::intent::SET, json!({"version": 1, "target": q_target, "intent": voltage_intent}));
    apply(&mut session, crate::nets::intent::SET, json!({"version": 1, "target": class_target, "intent": voltage_intent}));

    // Delete REF_P so P is now an unnamed 3-pin network keeping p_id.
    apply(&mut session, crate::net_labels::DELETE, json!({"sheet": sheet2.id(), "id": format!("net-label-{ref_label_id}")}));
    assert_eq!(id_on_sheet(&session, sheet2, &p_pin0), p_id);
    assert_eq!(inspect_intent_requirement(&mut session, &q_target)["review"], json!("current"));
    assert_eq!(inspect_intent_requirement(&mut session, &class_target)["review"], json!("current"));

    // Place a GND symbol on sheet 2 well clear of P, then move syms[2] with disconnect:true so its
    // pin 1 lands directly on GND's terminal, splitting P into {p_pin0, p_pin1} and {GND + p_pin2}.
    let _gnd2 = place_gnd(&mut session, sheet2, 101_600_000, 50_800_000);
    let view = session.project().unwrap().for_sheet(sheet2).unwrap();
    let gnd2_sym = view.symbols().last().unwrap();
    let gnd2_at = view.terminal_position(gnd2_sym.terminals()[0]).unwrap();
    let r3_sym = &syms[2];
    let r3_pin1_at = view.terminal_position(r3_sym.terminals()[0]).unwrap();
    let move_x = r3_sym.position.x_nm + (gnd2_at.x_nm - r3_pin1_at.x_nm);
    let move_y = r3_sym.position.y_nm + (gnd2_at.y_nm - r3_pin1_at.y_nm);
    apply(&mut session, crate::MOVE_SYMBOL, json!({"sheet": sheet2.id(), "symbol": r3_sym.id(), "x_nm": move_x, "y_nm": move_y, "disconnect": true}));

    assert_eq!(id_on_sheet(&session, sheet2, &p_pin0), p_id, "stationary remainder keeps P's ID");
    let joined = id_on_sheet(&session, sheet1, &r1_pin1);
    assert_eq!(id_on_sheet(&session, sheet2, &p_pin2), joined);
    assert_ne!(joined, gnd_id, "splitting parent P into GND must produce a fresh merged record with lineage");
    assert_ne!(joined, p_id);
    let q_req = inspect_intent_requirement(&mut session, &q_target);
    assert_eq!(q_req["review"], json!("needs_review"), "net voltage reference to split P must flag needs_review: {q_req}");
    assert_eq!(q_req["reasons"], json!(["reference_split"]), "net voltage reference must report reference_split: {q_req}");
    let class_req = inspect_intent_requirement(&mut session, &class_target);
    assert_eq!(class_req["review"], json!("needs_review"), "class voltage reference to split P must flag needs_review: {class_req}");
    assert_eq!(class_req["reasons"], json!(["reference_split"]), "class voltage reference must report reference_split: {class_req}");
    round_trip(&session);

    // 2. Even without any voltage reference, splitting an unreferenced unnamed net onto GND via a
    //    disconnected move must not drop split lineage.
    let (mut s2, sheet1_b, sheet2_b, r1_b, gnd_b, _) = two_sheet_gnd_fixture();
    for x in [0_i64, 25_400_000, 50_800_000] {
        apply(&mut s2, crate::PLACE_RESISTOR, json!({"sheet": sheet2_b.id(), "x_nm": x, "y_nm": 0}));
    }
    let syms_b = s2.project().unwrap().for_sheet(sheet2_b).unwrap().symbols().to_vec();
    let u0 = json!({"symbol": syms_b[0].id(), "terminal": "1"});
    let u1 = json!({"symbol": syms_b[1].id(), "terminal": "1"});
    let u2 = json!({"symbol": syms_b[2].id(), "terminal": "1"});
    apply(&mut s2, crate::CONNECT_PINS, json!({"sheet": sheet2_b.id(), "from": u0, "to": u1}));
    apply(&mut s2, crate::CONNECT_PINS, json!({"sheet": sheet2_b.id(), "from": u1, "to": u2}));
    let u_id = id_on_sheet(&s2, sheet2_b, &u0);
    let _gnd2_b = place_gnd(&mut s2, sheet2_b, 101_600_000, 50_800_000);
    let view_b = s2.project().unwrap().for_sheet(sheet2_b).unwrap();
    let gnd2_b_at = view_b.terminal_position(view_b.symbols().last().unwrap().terminals()[0]).unwrap();
    let u2_at = view_b.terminal_position(syms_b[2].terminals()[0]).unwrap();
    apply(
        &mut s2,
        crate::MOVE_SYMBOL,
        json!({
            "sheet": sheet2_b.id(),
            "symbol": syms_b[2].id(),
            "x_nm": syms_b[2].position.x_nm + (gnd2_b_at.x_nm - u2_at.x_nm),
            "y_nm": syms_b[2].position.y_nm + (gnd2_b_at.y_nm - u2_at.y_nm),
            "disconnect": true
        }),
    );
    assert_eq!(id_on_sheet(&s2, sheet2_b, &u0), u_id);
    let joined_b = id_on_sheet(&s2, sheet1_b, &r1_b);
    assert_eq!(id_on_sheet(&s2, sheet2_b, &u2), joined_b);
    assert_ne!(joined_b, gnd_b, "splitting an unnamed net onto GND must preserve split lineage");
    assert!(
        s2.project().unwrap().net_registry.record(joined_b).unwrap().lineage.iter().any(|entry| entry.net == Some(u_id)),
        "joined record must record split lineage back to unnamed parent U"
    );
    round_trip(&s2);

    // 3. Wholly joining an unnamed net referenced by a working voltage into GND forces a real merge,
    //    whereas a working voltage referencing GND itself does not stop an unreferenced anonymous net
    //    from joining GND while keeping GND's ID.
    let (mut s3, sheet1_c, sheet2_c, r1_c, gnd_c, _) = two_sheet_gnd_fixture();
    apply(&mut s3, crate::PLACE_RESISTOR, json!({"sheet": sheet2_c.id(), "x_nm": 0, "y_nm": 0}));
    apply(&mut s3, crate::PLACE_RESISTOR, json!({"sheet": sheet2_c.id(), "x_nm": 25_400_000, "y_nm": 0}));
    let syms_c = s3.project().unwrap().for_sheet(sheet2_c).unwrap().symbols().to_vec();
    let c0 = json!({"symbol": syms_c[0].id(), "terminal": "1"});
    let c1 = json!({"symbol": syms_c[1].id(), "terminal": "1"});
    apply(&mut s3, crate::CONNECT_PINS, json!({"sheet": sheet2_c.id(), "from": c0, "to": c1}));
    let c0_at = s3.project().unwrap().for_sheet(sheet2_c).unwrap().terminal_position(syms_c[0].terminals()[0]).unwrap();
    apply(
        &mut s3,
        crate::net_labels::ADD,
        json!({"sheet": sheet2_c.id(), "name": "REF_C", "style": "local", "x_nm": c0_at.x_nm, "y_nm": c0_at.y_nm}),
    );
    let ref_c_label = s3.project().unwrap().for_sheet(sheet2_c).unwrap().net_labels().last().unwrap().id;
    let c_id = id_on_sheet(&s3, sheet2_c, &c0);
    apply(&mut s3, crate::net_labels::ADD, json!({"sheet": sheet2_c.id(), "name": "SIG_C", "style": "local", "x_nm": 0, "y_nm": 50_800_000}));
    let sig_c_label = s3.project().unwrap().for_sheet(sheet2_c).unwrap().net_labels().last().unwrap().id;
    let sig_c_id = id_on_sheet(&s3, sheet2_c, &json!({"net_label": format!("net-label-{sig_c_label}")}));
    let p3 = s3.project().unwrap().id();
    let sc3 = s3.project().unwrap().net_scope();
    let sig_c_target = json!({"kind": "net", "address": NetAddress { project: p3, scope: sc3, net: sig_c_id }});
    apply(
        &mut s3,
        crate::nets::intent::SET,
        json!({
            "version": 1,
            "target": sig_c_target,
            "intent": {"working_voltage": {"magnitude": {"value": "24", "unit": "V"}, "basis": "dc", "reference": {"kind": "net", "address": NetAddress { project: p3, scope: sc3, net: c_id }}}}
        }),
    );
    apply(&mut s3, crate::net_labels::DELETE, json!({"sheet": sheet2_c.id(), "id": format!("net-label-{ref_c_label}")}));
    let gnd2_c = place_gnd(&mut s3, sheet2_c, c0_at.x_nm, c0_at.y_nm + 25_400_000);
    apply(&mut s3, crate::DRAW_WIRE, json!({"sheet": sheet2_c.id(), "from": c0, "to": gnd2_c, "bends": []}));
    let merged_c = id_on_sheet(&s3, sheet1_c, &r1_c);
    assert_ne!(merged_c, gnd_c, "unnamed net referenced by working voltage must force a real merge");
    assert_eq!(inspect_intent_requirement(&mut s3, &sig_c_target)["reasons"], json!(["reference_merged"]));
    round_trip(&s3);

    // Conversely, a working voltage referencing GND itself still lets an unreferenced anonymous net join GND.
    let (mut s4, sheet1_d, sheet2_d, r1_d, gnd_d, _) = two_sheet_gnd_fixture();
    apply(&mut s4, crate::net_labels::ADD, json!({"sheet": sheet2_d.id(), "name": "VCC_D", "style": "local", "x_nm": 0, "y_nm": 50_800_000}));
    let vcc_d_label = s4.project().unwrap().for_sheet(sheet2_d).unwrap().net_labels().last().unwrap().id;
    let vcc_d_id = id_on_sheet(&s4, sheet2_d, &json!({"net_label": format!("net-label-{vcc_d_label}")}));
    let p4 = s4.project().unwrap().id();
    let sc4 = s4.project().unwrap().net_scope();
    let vcc_d_target = json!({"kind": "net", "address": NetAddress { project: p4, scope: sc4, net: vcc_d_id }});
    apply(
        &mut s4,
        crate::nets::intent::SET,
        json!({
            "version": 1,
            "target": vcc_d_target,
            "intent": {"working_voltage": {"magnitude": {"value": "5", "unit": "V"}, "basis": "dc", "reference": {"kind": "net", "address": NetAddress { project: p4, scope: sc4, net: gnd_d }}}}
        }),
    );
    apply(&mut s4, crate::PLACE_RESISTOR, json!({"sheet": sheet2_d.id(), "x_nm": 0, "y_nm": 0}));
    apply(&mut s4, crate::PLACE_RESISTOR, json!({"sheet": sheet2_d.id(), "x_nm": 25_400_000, "y_nm": 0}));
    let syms_d = s4.project().unwrap().for_sheet(sheet2_d).unwrap().symbols().to_vec();
    let d0 = json!({"symbol": syms_d[0].id(), "terminal": "1"});
    let d1 = json!({"symbol": syms_d[1].id(), "terminal": "1"});
    apply(&mut s4, crate::CONNECT_PINS, json!({"sheet": sheet2_d.id(), "from": d0, "to": d1}));
    let d0_at = s4.project().unwrap().for_sheet(sheet2_d).unwrap().terminal_position(syms_d[0].terminals()[0]).unwrap();
    let gnd2_d = place_gnd(&mut s4, sheet2_d, d0_at.x_nm, d0_at.y_nm + 25_400_000);
    apply(&mut s4, crate::DRAW_WIRE, json!({"sheet": sheet2_d.id(), "from": d0, "to": gnd2_d, "bends": []}));
    assert_eq!(id_on_sheet(&s4, sheet1_d, &r1_d), gnd_d, "voltage reference on GND itself must not block anonymous join");
    assert_eq!(inspect_intent_requirement(&mut s4, &vcc_d_target)["review"], json!("current"));
    round_trip(&s4);
}

/// The wiring graph a commit leaves cached is the one a fresh build gives: the same groups,
/// authored names and display names, after a new net, a merge, a split and a label edit.
/// Reconciling checks the records once, because the edited snapshot was checked already. A merge
/// or split also hashes the earlier project for its history, and that encoding checks it again.
#[test]
fn a_commit_keeps_a_graph_equal_to_a_fresh_build_and_validates_once() {
    let validations = || super::super::validation::RECORD_VALIDATIONS.with(std::cell::Cell::get);
    let (mut s, pins) = circuit(6, true);
    connect(&mut s, &pins[0], &pins[1]);
    let check = |s: &Session, step: &str| {
        let project = s.project().unwrap();
        let cached = project.named_graph.get().unwrap_or_else(|| panic!("{step} left the graph cold"));
        let fresh = project.build_named_graph(None);
        assert_eq!(cached.nets, fresh.nets, "{step}");
        assert_eq!(cached.names, fresh.names, "{step}");
        assert_eq!(cached.display_names, fresh.display_names, "{step}");
        assert!(project.net_registry.has_records_proof(project), "{step}");
        project.net_registry.validate(project).unwrap();
    };
    check(&s, "first net");

    let before = validations();
    connect(&mut s, &pins[2], &pins[3]);
    assert_eq!(validations() - before, 1, "new net");
    check(&s, "new net");

    let before = validations();
    let middle = connect(&mut s, &pins[1], &pins[2]);
    assert_eq!(validations() - before, 2, "merge");
    check(&s, "merge");

    let before = validations();
    apply(&mut s, crate::DELETE_WIRE, json!({"wire": middle}));
    assert_eq!(validations() - before, 2, "split");
    check(&s, "split");

    let project = s.project().unwrap();
    let at = project.terminal_position(project.symbols()[4].terminals()[0]).unwrap();
    apply(&mut s, crate::net_labels::ADD, json!({"name": "SENSE", "style": "local", "x_nm": at.x_nm, "y_nm": at.y_nm}));
    check(&s, "label");
    round_trip(&s);
}

/// An edit of a snapshot that was never validated still checks the registry it starts from.
#[test]
fn an_unproven_source_registry_is_validated_before_reconciling() {
    let (mut s, pins) = circuit(4, true);
    connect(&mut s, &pins[0], &pins[1]);
    let before = s.snapshot().unwrap();
    connect(&mut s, &pins[2], &pins[3]);
    let mut after = Project::clone(&s.snapshot().unwrap());
    after.net_registry = before.net_registry.clone();
    after.named_graph = Arc::default();

    let mut unproven = Project::clone(&before);
    let mut records = unproven.net_registry.records.to_vec();
    records[0].generated_number = Some(0);
    Arc::make_mut(&mut unproven.net_registry).records = Arc::new(records);
    unproven.named_graph = Arc::default();
    assert!(!unproven.net_registry.has_records_proof(&unproven));
    let error = after.clone().reconcile_nets(Some(&unproven)).unwrap_err();
    assert!(error.to_string().contains("Generated net numbers must be positive"), "{error}");
    after.reconcile_nets(Some(&before)).unwrap();
}

/// Build three resistors joined only by same-name local labels on their first pins, promote the
/// net, delete its primary label and check that the surviving labels keep the ID; then move the
/// freed resistor away and wire its pin back to a neighbouring label. With `partner`, the freed
/// pin also stays wired to a fourth resistor, so the delete leaves an unnamed two-pin branch.
fn delete_primary_label_then_rejoin(board: bool, partner: bool) {
    let (mut s, pins) = circuit(4, board);
    let mut labels = Vec::new();
    for pin in &pins[..3] {
        let at = s.project().unwrap().terminal_position(crate::Terminal::parse(pin).unwrap()).unwrap();
        apply(&mut s, crate::net_labels::ADD, json!({"name": "SIG", "style": "local", "x_nm": at.x_nm, "y_nm": at.y_nm}));
        labels.push(s.project().unwrap().net_labels().last().unwrap().id);
    }
    let original = promote(&mut s, &pins[0]);
    let primary = s.project().unwrap().net_registry.record(original).unwrap().primary.clone();
    assert_eq!(primary.kind, AnchorKind::Label);
    let (index, deleted) = labels.iter().enumerate().find(|(_, label)| primary.object == **label).map(|(i, l)| (i, *l)).unwrap();
    if partner {
        connect(&mut s, &pins[index], &pins[3]);
        assert_eq!(id_for(&s, &pins[3]), original);
    }

    apply(&mut s, crate::net_labels::DELETE, json!({"id": format!("net-label-{deleted}")}));
    for label in labels.iter().filter(|label| **label != deleted) {
        let target = json!({"net_label": format!("net-label-{label}")});
        assert_eq!(id_for(&s, &target), original, "a surviving same-name label lost the net ID when the primary label was deleted");
    }
    let record = s.project().unwrap().net_registry.record(original).unwrap().clone();
    assert!(matches!(record.state, State::Active {}));
    assert_ne!(record.primary, primary);
    if partner {
        let branch = id_for(&s, &pins[3]);
        assert_ne!(branch, original, "the unnamed branch left by the deleted label must not take the net ID");
        let lineage = &s.project().unwrap().net_registry.record(branch).unwrap().lineage;
        assert!(lineage.iter().any(|source| source.net == Some(original)));
    }
    round_trip(&s);

    let freed = pins[index]["symbol"].as_str().unwrap().to_owned();
    apply(&mut s, crate::MOVE_SYMBOL, json!({"symbol": freed, "x_nm": index as i64 * 25_400_000, "y_nm": 20_000_000}));
    // Route to the label of a neighbouring resistor through the gap between the two columns.
    let neighbour = if index == 0 { 1 } else { index - 1 };
    let target = json!({"net_label": format!("net-label-{}", labels[neighbour])});
    let terminal_at = |s: &Session, pin: &Value| s.project().unwrap().terminal_position(crate::Terminal::parse(pin).unwrap()).unwrap();
    let (from, to) = (terminal_at(&s, &pins[index]), terminal_at(&s, &pins[neighbour]));
    let middle = (from.x_nm + to.x_nm) / 2;
    let bends = json!([{"x_nm": middle, "y_nm": from.y_nm}, {"x_nm": middle, "y_nm": to.y_nm}]);
    apply(&mut s, crate::DRAW_WIRE, json!({"from": pins[index], "to": target, "bends": bends}));
    let joined = if partner { &pins[..] } else { &pins[..3] };
    for pin in joined {
        assert_eq!(id_for(&s, pin), original, "wiring the freed pin back to a same-name label changed the net ID");
    }
    assert!(matches!(s.project().unwrap().net_registry.record(original).unwrap().state, State::Active {}));
    round_trip(&s);
}

/// Deleting the primary label of a label-only net keeps the ID on the other same-name labels.
#[test]
fn deleting_the_primary_label_keeps_the_id_on_same_name_labels() {
    delete_primary_label_then_rejoin(false, false);
}

/// The same edit on a project with a board keeps the ID in board scope too.
#[test]
fn deleting_the_primary_label_keeps_the_id_on_a_board_project() {
    delete_primary_label_then_rejoin(true, false);
}

/// A freed pin that stays wired to another part leaves an unnamed branch; the same-name labels
/// still keep the ID and the later re-join is a continuation, not a fresh merge.
#[test]
fn deleting_the_primary_label_of_a_wired_pin_keeps_the_id_on_same_name_labels() {
    delete_primary_label_then_rejoin(false, true);
}
