use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_engine::{
    ADD_TRACKS, CONNECT_PINS, DELETE_WIRE, PLACE_SYMBOL, REFILL_ZONES, UNFILL_ZONES,
    board::{
        reference_check::ReferenceTarget,
        reference_check::{Finding, MatchingComponent},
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
    let (layer, net) = (board.zones()[0].layers[0], board.zones()[0].net);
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
    let submitted = Submission { selection: selections[0], choice: Choice::Manual { layer, net, side: Side::Above }, minimum_edge_margin_nm: None };
    (h, target, selections, submitted)
}

/// Automatic review must wait for a reference check even outside the current render slot.
/// Explicit cancellation releases that hold immediately, without waiting for worker teardown.
#[test]
fn automatic_review_waits_for_another_views_reference_check() {
    let (mut h, target, _, submitted) = two_tracks();
    let app = h.state_mut();
    let owner = app.views.active.id();
    let other = app.views.open_beside(owner).unwrap();
    assert!(!app.views.has_pending_input(&app.session));
    app.views.active.board.reference_check.run(&app.session, target, submitted);
    assert!(app.views.active.board.reference_check.pending());
    app.views.bind(other);
    assert!(app.views.has_pending_input(&app.session));
    app.views.view_mut(owner).unwrap().board.reference_check.cancel();
    assert!(!app.views.has_pending_input(&app.session));
}

/// A saved profile drives the card end to end: the picker lists only profiles addressing the
/// selected signal layer, the check submits the profile, and the report carries its identity.
#[test]
fn saved_profile_drives_the_check_from_the_card() {
    use pcbcraft_engine::SET_BOARD_SETUP;
    let mut h = crate::tests::fill_harness();
    h.set_size(egui::vec2(1600., 1050.));
    let target = h.state().views.active.board.target.unwrap();
    let board = h.state().session.project().unwrap().board_view(target).unwrap();
    let (layer, net) = (board.zones()[0].layers[0], board.zones()[0].net);
    let signal = board.setup().unwrap().copper_stack().last().unwrap().layer;
    let session = &mut h.state_mut().session;
    session
        .apply(
            ADD_TRACKS,
            &json!({"board":target.board,"layer":signal,"width_nm":250_000,"points":[Point { x_nm: 2_000_000, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }],"expected_revision":session.revision()}),
        )
        .unwrap();
    session.execute(REFILL_ZONES, &json!({"board":target.board})).unwrap();
    let setup = h.state().session.project().unwrap().board_setup().unwrap().clone();
    let profile = uuid::Uuid::from_u128(0x1157);
    let mut params = json!({"board":target.board,"setup":setup,"expected_revision":h.state().session.revision(),
        "reference_intent":{"profiles":[{"id":profile,"name":"Front return","signals":[{"signal_layer":signal,"above":{"layer":layer,"net":net}}]}]}});
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().run(SET_BOARD_SETUP, &params);
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let board = h.state().session.project().unwrap().board_view(target).unwrap();
    let track = board.tracks().iter().find(|track| track.start.y_nm == 0).unwrap().id;
    {
        let view = &mut h.state_mut().views.active.board;
        view.reference_check.open = true;
        view.set_layer(&signal.to_string(), true, Some(true));
        view.tracks.selected = [track].into();
    }
    h.run();
    {
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
        app.automation.observing = true;
    }
    h.run();
    let rpc = |h: &mut Harness<'_, crate::PcbApp>, command: &str, params: Value| -> Result<Value, String> {
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        let result = pcbcraft_mcp::live::call_editor(
            &mut crate::live_control::LiveEditor { app, ctx: &ctx },
            &json!({"method":"engine.execute","params":{"command":command,"params":params}}),
        );
        let live = app.live_control.as_ref().unwrap();
        app.automation.authorize(live.automation_owner(false, live.current()));
        result.map_err(|error| error.to_string())
    };
    let handles = |h: &mut Harness<'_, crate::PcbApp>, prefix: &str| -> Vec<Value> {
        rpc(h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap()["handles"].as_array().unwrap().clone()
    };
    let named = |h: &mut Harness<'_, crate::PcbApp>, name: &str| {
        let rows = handles(h, name);
        assert_eq!(rows.iter().filter(|row| row["name"] == name && row["enabled"] == true).count(), 1, "{name}: {rows:?}");
        let ticket = rpc(h, "ui.click", json!({"window":0,"target":{"handle":name}})).unwrap()["ticket"].clone();
        let ctx = h.ctx.clone();
        for _ in 0..32 {
            let mut raw = std::mem::take(h.input_mut());
            h.state_mut().automation_input(&ctx, &mut raw);
            *h.input_mut() = raw;
            h.step();
            let operation = rpc(h, "ui.inspect", json!({})).unwrap()["operation"].clone();
            if operation["ticket"] == ticket && operation["state"] != "pending" {
                assert_eq!(operation["state"], "completed", "{name}: {operation}");
                break;
            }
        }
        h.run();
    };
    named(&mut h, "reference_copper:profile");
    let options = handles(&mut h, "reference_copper:profile:");
    assert!(options.iter().any(|row| row["name"] == format!("reference_copper:profile:{profile}") && row["enabled"] == true), "{options:?}");
    named(&mut h, &format!("reference_copper:profile:{profile}"));
    named(&mut h, "reference_copper:check");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while h.state().views.active.board.reference_check.pending() {
        assert!(std::time::Instant::now() < deadline, "reference check did not finish");
        let ctx = h.ctx.clone();
        let mut input = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut input);
        *h.input_mut() = input;
        h.step();
        std::thread::yield_now();
    }
    h.run();
    // The card itself must have published a report, not only finished pending: assert the
    // published report's identity and compare it with the engine oracle end to end.
    let published = {
        let view = &h.state().views.active.board;
        match &view.reference_check.check {
            Some(Check::Published { report, .. }) => serde_json::to_value(report).unwrap(),
            other => panic!("the card published no report: {other:?}"),
        }
    };
    assert_eq!(published["profile"], json!(profile), "the card's report carries the profile");
    assert_eq!(published["references"][0]["reference"], json!({"layer":layer,"net":net}));
    let reply = {
        let session = &mut h.state_mut().session;
        let mut oracle = json!({"board":target.board,"track":track,"profile":profile,"expected_revision":session.revision()});
        oracle["expected_revision"] = json!(session.revision());
        session.execute(pcbcraft_engine::board::reference_check::CHECK, &oracle).unwrap()["reference_copper"].clone()
    };
    assert_eq!(reply["profile"], published["profile"], "the engine oracle agrees with the card");
    assert_eq!(reply["references"], published["references"], "the engine oracle agrees with the card");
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
    let Choice::Manual { layer, net, .. } = submitted.choice else { panic!("the submitted choice is manual") };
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
        reference: ReferenceTarget { layer: zone.layers[0], net: Uuid::from_u128(1) },
        evidence: Evidence::Evaluated {
            geometry: Coverage {
                method: Method::ProjectedTrackCapsuleZoneFill,
                state: CoverageState::Uncovered,
                projected_bounds_nm: [0., 0., 300., 300.],
                findings: bounds.map(|bounds_nm| Finding { kind: FindingKind::WrongNet { net: zone.net, zone: zone.id }, bounds_nm }).to_vec(),
                matching: vec![],
                evidence_truncated: false,
                edge_margin: None,
            },
        },
    };
    let mut row_h = Harness::new_ui_state(|ui, focus| show_reference(ui, board, &row, units::Unit::Mm, &|_| "GND".into(), focus), None);
    row_h.run();
    row_h.get_by_label("Reveal GND zone · range 2 of 2").click();
    row_h.run();
    assert_eq!(*row_h.state(), Some(Location { bounds_nm: bounds[1], layer: zone.layers[0], zone: Some(zone.id), marker: Marker::Finding }));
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
                edge_margin: None,
            },
        },
    };
    let above = |component| row(Side::Above, 1, component);
    let below = |component| row(Side::Below, 2, component);
    assert_eq!(shared_zone_component(&[above(IslandComponent::Copper(1)), below(IslandComponent::Copper(2))]), Some(false));
    assert_eq!(shared_zone_component(&[above(IslandComponent::Copper(1)), below(IslandComponent::Copper(1))]), Some(true));
    assert_eq!(shared_zone_component(&[above(IslandComponent::Copper(1)), below(IslandComponent::Floating(1))]), Some(false));
    let mut rows = [above(IslandComponent::Copper(1)), below(IslandComponent::Copper(1))];
    let Evidence::Evaluated { geometry } = &mut rows[1].evidence else { panic!("the second row is evaluated") };
    geometry.evidence_truncated = true;
    assert_eq!(shared_zone_component(&rows), None);
    rows[1] = below(IslandComponent::Copper(1));
    rows[1].reference.net = Uuid::nil();
    assert_eq!(shared_zone_component(&rows), None);
    rows[1] = below(IslandComponent::Copper(1));
    rows[1].evidence = Evidence::Pending { reason: "fill pending".into() };
    assert_eq!(shared_zone_component(&rows), None);
}

/// Edge-margin findings render their measured/minimum summary and expose a clickable locator.
#[test]
fn edge_margin_finding_renders_summary_and_locator() {
    let h = crate::tests::fill_harness();
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let layer = board.zones()[0].layers[0];
    let bounds = [2_600_000., 5_875_000., 2_850_000., 6_225_000.];
    let row = ResultRow {
        side: Side::Below,
        reference: ReferenceTarget { layer, net: Uuid::from_u128(1) },
        evidence: Evidence::Evaluated {
            geometry: Coverage {
                method: Method::ProjectedTrackCapsuleZoneFill,
                state: CoverageState::Covered,
                projected_bounds_nm: [2_600_000., 5_875_000., 18_400_000., 6_125_000.],
                findings: vec![Finding {
                    kind: FindingKind::InsufficientEdgeMargin {
                        measured_nm: 100_000,
                        minimum_nm: 200_000,
                        centerline_offset_nm: 0,
                        centerline_point: Point { x_nm: 2_725_000, y_nm: 6_000_000 },
                        boundary_point: Point { x_nm: 2_725_000, y_nm: 6_225_000 },
                    },
                    bounds_nm: bounds,
                }],
                matching: vec![],
                evidence_truncated: false,
                edge_margin: Some(EdgeMargin::BelowMinimum {
                    minimum_nm: 200_000,
                    measured_nm: 100_000,
                    centerline_offset_nm: 0,
                    centerline_point: Point { x_nm: 2_725_000, y_nm: 6_000_000 },
                    boundary_point: Point { x_nm: 2_725_000, y_nm: 6_225_000 },
                }),
            },
        },
    };
    let mut row_h = Harness::new_ui_state(|ui, focus| show_reference(ui, board, &row, units::Unit::Mm, &|_| "GND".into(), focus), None);
    row_h.run();
    row_h.get_by_label("Edge margin 0.1 mm is below 0.2 mm minimum.");
    row_h.get_by_label("Show edge-margin site (0.1 mm < 0.2 mm)").click();
    row_h.run();
    assert_eq!(*row_h.state(), Some(Location { bounds_nm: bounds, layer, zone: None, marker: Marker::Finding }));

    let second_bounds = [13_800_000., 5_675_000., 14_200_000., 5_735_000.];
    let multi = ResultRow {
        side: Side::Below,
        reference: ReferenceTarget { layer, net: Uuid::from_u128(1) },
        evidence: Evidence::Evaluated {
            geometry: Coverage {
                method: Method::ProjectedTrackCapsuleZoneFill,
                state: CoverageState::Covered,
                projected_bounds_nm: [2_600_000., 5_875_000., 18_400_000., 6_125_000.],
                findings: vec![
                    Finding {
                        kind: FindingKind::InsufficientEdgeMargin {
                            measured_nm: 100_000,
                            minimum_nm: 200_000,
                            centerline_offset_nm: 3_275_000,
                            centerline_point: Point { x_nm: 6_000_000, y_nm: 6_000_000 },
                            boundary_point: Point { x_nm: 6_000_000, y_nm: 6_225_000 },
                        },
                        bounds_nm: bounds,
                    },
                    Finding {
                        kind: FindingKind::InsufficientEdgeMargin {
                            measured_nm: 140_000,
                            minimum_nm: 200_000,
                            centerline_offset_nm: 11_275_000,
                            centerline_point: Point { x_nm: 14_000_000, y_nm: 6_000_000 },
                            boundary_point: Point { x_nm: 14_000_000, y_nm: 5_735_000 },
                        },
                        bounds_nm: second_bounds,
                    },
                ],
                matching: vec![],
                evidence_truncated: false,
                edge_margin: Some(EdgeMargin::BelowMinimum {
                    minimum_nm: 200_000,
                    measured_nm: 100_000,
                    centerline_offset_nm: 3_275_000,
                    centerline_point: Point { x_nm: 6_000_000, y_nm: 6_000_000 },
                    boundary_point: Point { x_nm: 6_000_000, y_nm: 6_225_000 },
                }),
            },
        },
    };
    let mut multi_h = Harness::new_ui_state(|ui, focus| show_reference(ui, board, &multi, units::Unit::Mm, &|_| "GND".into(), focus), None);
    multi_h.run();
    multi_h.get_by_label("Show edge-margin site 1 of 2 (0.1 mm < 0.2 mm)");
    multi_h.get_by_label("Show edge-margin site 2 of 2 (0.14 mm < 0.2 mm)").click();
    multi_h.run();
    assert_eq!(*multi_h.state(), Some(Location { bounds_nm: second_bounds, layer, zone: None, marker: Marker::Finding }));
}

/// Switching display units preserves the physical minimum edge margin across mm -> mil -> mm
/// round trips (so a bare draft cannot silently shrink and flip fail to pass), while leaving
/// blank and partly edited/invalid drafts intact.
#[test]
fn edge_margin_display_unit_switch_preserves_physical_value_and_partly_edited_draft() {
    let (mut h, _, _, _) = two_tracks();
    h.state_mut().preferences.units = units::Unit::Mm;
    h.run();
    // Bare value entered in mm keeps its physical value when switching to mil and back.
    h.state_mut().views.active.board.reference_check.edge_margin_text = "0.2".into();
    h.run();
    assert_eq!(h.state().views.active.board.reference_check.parsed_edge_margin(), Ok(Some(200_000)));
    h.state_mut().preferences.units = units::Unit::Mil;
    h.run();
    assert_eq!(h.state().views.active.board.reference_check.edge_margin_text, "7.87402 mil");
    assert_eq!(h.state().views.active.board.reference_check.parsed_edge_margin(), Ok(Some(200_000)));
    h.state_mut().preferences.units = units::Unit::Mm;
    h.run();
    assert_eq!(h.state().views.active.board.reference_check.edge_margin_text, "0.2 mm");
    assert_eq!(h.state().views.active.board.reference_check.parsed_edge_margin(), Ok(Some(200_000)));
    // Submitting after a unit switch sends the preserved 2 mm (2_000_000 nm) minimum instead
    // of reinterpreting a bare "2" as 2 mil (50_800 nm), and switching back keeps the report current.
    h.state_mut().views.active.board.reference_check.edge_margin_text = "2".into();
    h.run();
    h.state_mut().preferences.units = units::Unit::Mil;
    h.run();
    assert_eq!(h.state().views.active.board.reference_check.edge_margin_text, "78.74016 mil");
    assert_eq!(h.state().views.active.board.reference_check.parsed_edge_margin(), Ok(Some(2_000_000)));
    h.get_by_label("Check reference copper").click();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        h.step();
        if matches!(h.state().views.active.board.reference_check.check, Some(Check::Published { .. })) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "reference check did not finish");
        std::thread::yield_now();
    }
    h.run();
    let Some(Check::Published { submitted, report, .. }) = &h.state().views.active.board.reference_check.check else {
        panic!("expected published edge-margin report");
    };
    assert_eq!(submitted.minimum_edge_margin_nm, Some(2_000_000));
    let Evidence::Evaluated { geometry } = &report.references[0].evidence else { panic!("expected evaluated row") };
    assert!(matches!(geometry.edge_margin, Some(EdgeMargin::BelowMinimum { minimum_nm: 2_000_000, .. })), "{:?}", geometry.edge_margin);
    h.state_mut().preferences.units = units::Unit::Mm;
    h.run();
    assert_eq!(h.state().views.active.board.reference_check.edge_margin_text, "2 mm");
    assert_eq!(h.state().views.active.board.reference_check.parsed_edge_margin(), Ok(Some(2_000_000)));
    assert!(
        h.query_by_label("Selection or reference choice changed. Check again before using the result.").is_none(),
        "unit switch should preserve physical minimum without invalidating the published report"
    );
    // Blank and partly edited / invalid drafts stay untouched across mm -> mil -> mm switches.
    for draft in ["", "0.2 m", ".", "-0.2", "1000"] {
        h.state_mut().views.active.board.reference_check.edge_margin_text = draft.into();
        h.run();
        h.state_mut().preferences.units = units::Unit::Mil;
        h.run();
        let card = &h.state().views.active.board.reference_check;
        assert_eq!(card.edge_margin_text, draft);
        assert_eq!(card.parsed_edge_margin().is_err(), !draft.is_empty());
        h.state_mut().preferences.units = units::Unit::Mm;
        h.run();
        assert_eq!(h.state().views.active.board.reference_check.edge_margin_text, draft);
    }
}

/// Below-minimum summary and locator labels stay distinguishable when coarse display rounding
/// would otherwise format measured_nm and minimum_nm identically (e.g. 99_999 vs 100_000 nm).
#[test]
fn edge_margin_below_minimum_labels_stay_distinguishable_when_rounded_equal() {
    let h = crate::tests::fill_harness();
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let layer = board.zones()[0].layers[0];
    let bounds = [2_600_000., 5_875_000., 2_850_000., 6_225_000.];
    let row = ResultRow {
        side: Side::Below,
        reference: ReferenceTarget { layer, net: Uuid::from_u128(1) },
        evidence: Evidence::Evaluated {
            geometry: Coverage {
                method: Method::ProjectedTrackCapsuleZoneFill,
                state: CoverageState::Covered,
                projected_bounds_nm: [2_600_000., 5_875_000., 18_400_000., 6_125_000.],
                findings: vec![Finding {
                    kind: FindingKind::InsufficientEdgeMargin {
                        measured_nm: 99_999,
                        minimum_nm: 100_000,
                        centerline_offset_nm: 0,
                        centerline_point: Point { x_nm: 2_725_000, y_nm: 6_000_000 },
                        boundary_point: Point { x_nm: 2_725_000, y_nm: 6_225_000 },
                    },
                    bounds_nm: bounds,
                }],
                matching: vec![],
                evidence_truncated: false,
                edge_margin: Some(EdgeMargin::BelowMinimum {
                    minimum_nm: 100_000,
                    measured_nm: 99_999,
                    centerline_offset_nm: 0,
                    centerline_point: Point { x_nm: 2_725_000, y_nm: 6_000_000 },
                    boundary_point: Point { x_nm: 2_725_000, y_nm: 6_225_000 },
                }),
            },
        },
    };
    let mut mm_h = Harness::new_ui_state(|ui, focus| show_reference(ui, board, &row, units::Unit::Mm, &|_| "GND".into(), focus), None);
    mm_h.run();
    mm_h.get_by_label("Edge margin 0.099999 mm is below 0.1 mm minimum.");
    mm_h.get_by_label("Show edge-margin site (0.099999 mm < 0.1 mm)").click();
    mm_h.run();
    assert_eq!(*mm_h.state(), Some(Location { bounds_nm: bounds, layer, zone: None, marker: Marker::Finding }));
    let mut mil_h = Harness::new_ui_state(|ui, focus| show_reference(ui, board, &row, units::Unit::Mil, &|_| "GND".into(), focus), None);
    mil_h.run();
    mil_h.get_by_label("Edge margin 3.93697 mil is below 3.93701 mil minimum.");
    mil_h.get_by_label("Show edge-margin site (3.93697 mil < 3.93701 mil)").click();
    mil_h.run();
    assert_eq!(*mil_h.state(), Some(Location { bounds_nm: bounds, layer, zone: None, marker: Marker::Finding }));
    assert_eq!(below_minimum_labels(0, 1, units::Unit::Mm), ("0 mm".into(), "0.000001 mm".into()));
    assert_eq!(below_minimum_labels(100_000, 200_000, units::Unit::Mm), ("0.1 mm".into(), "0.2 mm".into()));
}
