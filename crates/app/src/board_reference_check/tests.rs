use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_engine::{
    ADD_TRACKS, CONNECT_PINS, DELETE_WIRE, PLACE_SYMBOL, REFILL_ZONES, UNFILL_ZONES,
    board::{
        reference_check::{Finding, MatchingComponent},
        reference_intent::ReferenceTarget,
    },
    persistence::encode_documents,
    schematic::Point,
};

/// Build two visible straight-track selections over the real cached fill, with one exact manual choice.
fn two_tracks() -> (Harness<'static, crate::PcbApp>, BoardTarget, [Selection; 2], Submission) {
    let mut h = crate::tests::fill_harness();
    h.set_size(egui::vec2(1600., 1050.));
    let target = h.state().views.active.board.target.unwrap();
    let board = h.state().session.project().unwrap().board_view(target).unwrap();
    let (layer, net) = (board.zones()[0].layer, board.zones()[0].net);
    let signal = board.setup().unwrap().copper_stack().last().unwrap().layer;
    for y_nm in [-2_000_000, 2_000_000] {
        let points = [Point { x_nm: 2_000_000, y_nm }, Point { x_nm: 5_000_000, y_nm }];
        let session = &mut h.state_mut().session;
        session
            .apply(
                ADD_TRACKS,
                &json!({"board":target.board,"layer":signal,"width_nm":250_000,"points":points,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board":target.board})).unwrap();
    let board = h.state().session.project().unwrap().board_view(target).unwrap();
    let [a, b] = [-2_000_000, 2_000_000].map(|y| board.tracks().iter().find(|track| track.start.y_nm == y).unwrap().id);
    let selections = [a, b].map(|id| Selection::Track { id, layer: signal });
    {
        let view = &mut h.state_mut().views.active.board;
        view.reference_check.open = true;
        view.set_layer(&signal.to_string(), true, Some(true));
        view.tracks.selected = [a].into();
    }
    h.run();
    let app = h.state_mut();
    let card = &mut app.views.active.board.reference_check;
    card.manual_layer = Some(layer);
    card.manual_net = ManualReferenceNet::choose(app.session.project().unwrap().board_view(target).unwrap(), net);
    assert!(card.manual_net.is_some());
    h.run();
    let submitted = Submission { selection: selections[0], choice: Choice::Manual { layer, net, side: Side::Above } };
    (h, target, selections, submitted)
}

/// A real canvas pick in the publication pass retires an unfinished check even when the
/// document and fill stay fixed. A previously published current report can still be revisited.
#[test]
fn native_reference_check_retires_pending_submission_on_canvas_pick() {
    let (mut h, target, [Selection::Track { id: a, .. }, Selection::Track { id: b, .. }], submitted) = two_tracks();
    let revision = h.state().session.revision();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let (generation, fill) = h.state().session.project().unwrap().board_view(target).unwrap().completed_zone_fill().unwrap();
    let position = |h: &Harness<'_, crate::PcbApp>, y_nm| {
        let canvas = h.get_by_label("PCB canvas").rect();
        h.state().views.active.camera.screen(Point { x_nm: 3_500_000, y_nm }, canvas)
    };
    let pos = position(&h, 2_000_000);
    h.hover_at(pos);
    h.run();
    let app = h.state_mut();
    app.views.active.board.reference_check.run(&app.session, target, submitted);
    assert!(app.views.active.board.reference_check.pending());
    // Harness::event would let the queue poll between the two pointer events.
    h.input_mut().events.extend([true, false].map(|pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }));
    h.step();
    let app = h.state();
    assert_eq!(app.views.active.board.tracks.selected, [b].into(), "test must select B on the real canvas");
    assert_eq!(app.session.revision(), revision);
    let (after, after_fill) = app.session.project().unwrap().board_view(target).unwrap().completed_zone_fill().unwrap();
    assert_eq!(after, generation);
    assert!(std::sync::Arc::ptr_eq(&fill, &after_fill));
    let card = &app.views.active.board.reference_check;
    assert!(!card.pending());
    assert!(card.check.is_none(), "the unpublished A report must be retired on the B pick");

    let pos = position(&h, -2_000_000);
    crate::tests::click_canvas_at(&mut h, pos);
    let app = h.state_mut();
    assert_eq!(app.views.active.board.tracks.selected, [a].into());
    assert!(app.views.active.board.reference_check.check.is_none());
    app.views.active.board.reference_check.run(&app.session, target, submitted);
    h.run();
    let app = h.state();
    let Some(Check::Published { report, .. }) = &app.views.active.board.reference_check.check else { panic!("expected current track report") };
    assert_eq!(report.track, a);
    assert_eq!(report.fill_generation, Some(generation));
    let Evidence::Evaluated { geometry } = &report.references[0].evidence else { panic!("expected evaluated fill evidence") };
    let focus =
        Location { bounds_nm: geometry.projected_bounds_nm, layer: report.references[0].reference.layer, zone: None, marker: Marker::Finding };
    let app = h.state_mut();
    app.views.active.board.reference_check.focused = Some(focus);
    h.get_by_label("Collapse Reference copper").click();
    h.run();
    assert!(h.state().views.active.board.reference_check.collapsed);
    let pos = position(&h, 2_000_000);
    crate::tests::click_canvas_at(&mut h, pos);
    assert_eq!(h.state().views.active.board.tracks.selected, [b].into());
    let pos = position(&h, -2_000_000);
    crate::tests::click_canvas_at(&mut h, pos);
    let app = h.state();
    assert_eq!(app.views.active.board.tracks.selected, [a].into());
    let card = &app.views.active.board.reference_check;
    assert!(matches!(card.check, Some(Check::Published { .. })));
    assert_eq!(card.location(&app.session, target, Some(submitted.selection)), None, "returning to A cannot resurrect a locator while collapsed");
    assert_eq!(encode_documents(app.session.snapshot().unwrap()).unwrap(), bytes);
}

/// A collapsed card with no selected track still observes the Undo/Redo sequence: removing
/// and restoring a meaningful branch requires the surviving manual UUID to be chosen again.
#[test]
fn collapsed_unselected_card_retires_manual_choice_when_redo_restores_a_branch() {
    let mut h = crate::tests::fill_harness();
    let app = h.state_mut();
    let target = app.views.active.board.target.unwrap();
    let project = app.session.project().unwrap();
    let board = project.board_view(target).unwrap();
    let net = board.zones()[0].net;
    let wire = project.wires()[0].id();
    let pins: Vec<_> = project.symbols().iter().take(2).map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect();
    let edit = |session: &mut Session, command, mut params: Value| {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params).unwrap();
    };
    for (i, pin) in pins.into_iter().enumerate() {
        edit(&mut app.session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":i as i64 * 25_400_000,"y_nm":-25_400_000}));
        let branch = app.session.project().unwrap().symbols().last().unwrap().id();
        edit(&mut app.session, CONNECT_PINS, json!({"from":pin,"to":{"symbol":branch,"terminal":"1"}}));
    }
    edit(&mut app.session, DELETE_WIRE, json!({"wire":wire}));
    let board = app.session.project().unwrap().board_view(target).unwrap();
    assert_eq!(board.reference_net_names().count(), 2, "fixture must create two meaningful branches");
    let view = &mut app.views.active.board;
    view.tracks.selected.clear();
    let card = &mut view.reference_check;
    card.open = true;
    card.collapsed = true;
    card.sync(&app.session, Some(board), None);
    card.manual_net = Some(ManualReferenceNet::choose(board, net).expect("one branch must preserve the chosen UUID"));
    h.run();
    h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    h.run();
    assert!(h.state().views.active.board.reference_check.manual_net.is_some(), "Undo may remove branch evidence without invalidating the choice");
    h.state_mut().session.apply("edit.redo", &Value::Null).unwrap();
    h.run();
    let card = &h.state().views.active.board.reference_check;
    assert!(card.manual_net.is_none(), "Redo is a new branch relative to the most recent attestation");
    assert!(card.nets.is_none(), "retaining an attestation must not activate net discovery");
}

/// A repour/removal invalidates both an unpublished result and a locator already published
/// from a Ready slot, despite no authored revision or document bytes changing.
#[test]
fn same_revision_fill_removal_revokes_pending_result_and_published_locator() {
    let (mut h, target, [a, b], submitted) = two_tracks();
    let (layer, net) = match submitted.choice {
        Choice::Manual { layer, net, .. } => (layer, net),
        Choice::Profile(_) => unreachable!(),
    };
    let app = h.state_mut();
    let card = &mut app.views.active.board.reference_check;
    let revision = app.session.revision();
    let bytes = encode_documents(app.session.snapshot().unwrap()).unwrap();
    card.run(&app.session, target, submitted);
    assert!(card.pending());
    app.session.execute(UNFILL_ZONES, &json!({"board":target.board})).unwrap();
    card.poll(&app.session, Some(target));
    assert!(!card.pending());
    assert!(card.check.is_none());
    app.session.execute(REFILL_ZONES, &json!({"board":target.board})).unwrap();
    card.run(&app.session, target, submitted);
    h.run();
    let app = h.state_mut();
    let card = &mut app.views.active.board.reference_check;
    let Some(Check::Published { report, .. }) = &card.check else { panic!("expected current track report") };
    assert!(report.fill_generation.is_some());
    let row = &report.references[0];
    assert_eq!(row.reference, ReferenceTarget { layer, net });
    let Evidence::Evaluated { geometry } = &row.evidence else { panic!("expected evaluated fill evidence") };
    let locator = Location { bounds_nm: geometry.projected_bounds_nm, layer, zone: None, marker: Marker::Finding };
    card.focused = Some(locator);
    assert_eq!(card.location(&app.session, target, Some(a)), Some(locator));
    assert_eq!(card.location(&app.session, target, Some(b)), None);
    app.session.execute(UNFILL_ZONES, &json!({"board":target.board})).unwrap();
    assert_eq!(card.location(&app.session, target, Some(a)), None);
    assert_eq!(app.session.revision(), revision);
    assert_eq!(encode_documents(app.session.snapshot().unwrap()).unwrap(), bytes);
}

/// Foreign-fill diagnostics locate the bound, layer and authored zone of the exact reported range.
#[test]
fn wrong_net_ranges_keep_exact_locator_and_zone_identity() {
    let h = crate::tests::fill_harness();
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let zone = &board.zones()[0];
    let bounds = [[0., 0., 100., 100.], [200., 200., 300., 300.]];
    let row = ResultRow {
        side: Side::Above,
        reference: ReferenceTarget { layer: zone.layer, net: Uuid::from_u128(1) },
        evidence: Evidence::Evaluated {
            geometry: Coverage {
                method: Method::ProjectedTrackCapsuleZoneFill,
                state: CoverageState::Uncovered,
                projected_bounds_nm: [0., 0., 300., 300.],
                findings: bounds.map(|bounds_nm| Finding { kind: FindingKind::WrongNet { net: zone.net, zone: zone.id }, bounds_nm }).to_vec(),
                matching: vec![],
                evidence_truncated: false,
            },
        },
    };
    let mut row_h = Harness::new_ui_state(|ui, focus| show_reference(ui, board, &row, &|_| "GND".into(), focus), None);
    row_h.run();
    row_h.get_by_label("Reveal GND zone · range 2 of 2").click();
    row_h.run();
    assert_eq!(*row_h.state(), Some(Location { bounds_nm: bounds[1], layer: zone.layer, zone: Some(zone.id), marker: Marker::Finding }));
}

/// Equal counts (or equal numeric IDs from different namespaces) cannot stand in for a group.
#[test]
fn reference_component_summary_requires_complete_comparable_witnesses() {
    let row = |side, layer, component| ResultRow {
        side,
        reference: ReferenceTarget { layer: Uuid::from_u128(layer), net: Uuid::from_u128(3) },
        evidence: Evidence::Evaluated {
            geometry: Coverage {
                method: Method::ProjectedTrackCapsuleZoneFill,
                state: CoverageState::Covered,
                projected_bounds_nm: [0., 0., 1., 1.],
                findings: vec![],
                matching: vec![MatchingComponent { zone: Uuid::from_u128(layer + 3), component, bounds_nm: [0., 0., 1., 1.] }],
                evidence_truncated: false,
            },
        },
    };
    let above = |component| row(Side::Above, 1, component);
    let below = |component| row(Side::Below, 2, component);
    assert_eq!(shared_zone_component(&[above(IslandComponent::Copper(1)), below(IslandComponent::Copper(2))]), Some(false));
    assert_eq!(shared_zone_component(&[above(IslandComponent::Copper(1)), below(IslandComponent::Copper(1))]), Some(true));
    assert_eq!(shared_zone_component(&[above(IslandComponent::Copper(1)), below(IslandComponent::Floating(1))]), Some(false));
    let mut rows = [above(IslandComponent::Copper(1)), below(IslandComponent::Copper(1))];
    let Evidence::Evaluated { geometry } = &mut rows[1].evidence else { unreachable!() };
    geometry.evidence_truncated = true;
    assert_eq!(shared_zone_component(&rows), None);
    rows[1] = below(IslandComponent::Copper(1));
    rows[1].reference.net = Uuid::nil();
    assert_eq!(shared_zone_component(&rows), None);
    rows[1] = below(IslandComponent::Copper(1));
    rows[1].evidence = Evidence::Pending { reason: "fill pending".into() };
    assert_eq!(shared_zone_component(&rows), None);
}
