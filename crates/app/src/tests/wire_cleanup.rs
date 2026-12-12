//! Cleaning up selected wires through its review: opening it from the Modify menu, the
//! before/after counts and drawings, applying as one undo step, Cancel, and a selection
//! with nothing to improve.
use super::*;
use pcbcraft_engine::{DRAW_WIRE, selection::Selection};

/// One free wire from the origin through the given bends to ten grid steps right, selected.
fn wire_harness(bends: &[(i64, i64)]) -> Harness<'static, PcbApp> {
    wire_harness_to(10, bends)
}

/// One free wire from the origin through the given bends to `end` grid steps right, selected.
fn wire_harness_to(end: i64, bends: &[(i64, i64)]) -> Harness<'static, PcbApp> {
    let p = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
    let bends: Vec<_> = bends.iter().map(|(x, y)| p(*x, *y)).collect();
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Cleanup"}));
    app.run(DRAW_WIRE, &json!({"from":p(0, 0),"to":p(end, 0),"bends":bends,"auto_heal":false,"expected_revision":app.session.revision()}));
    let wire = app.session.project().unwrap().wires()[0].id();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.state_mut().select(Selection::one_wire(wire));
    h.run();
    h
}

/// Open the review through the Modify group's menu.
fn open(h: &mut Harness<'_, PcbApp>) {
    click(h, "Modify menu");
    click(h, "Clean Up Wires…");
    assert!(matches!(h.state().dialog, Dialog::WireCleanup(_)));
}

/// The review shows the bend and crossing counts with both drawings and changes nothing;
/// Clean Up redraws the wire as one undo step and keeps it selected, also when it was
/// selected by clicking one of its legs.
#[test]
fn cleanup_review_shows_counts_and_applies_as_one_undo_step() {
    let mut h = wire_harness(&[(4, 0), (4, 2), (6, 2), (6, 0)]);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let wire = &before.wires()[0];
    let leg = schematic_canvas::LegTarget {
        wire: wire.id(),
        route: before.wire_path(wire),
        leg: 0,
        split: None,
        breakable: false,
        junction: None,
        revision,
        detaching: false,
    };
    h.state_mut().select_leg(leg);
    h.run();
    open(&mut h);
    h.get_by_label("Redraws 1 wire of 1 selected wire. Endpoints, junctions and other wires stay as they are.");
    h.get_by_label("Bends: 4 → 0");
    h.get_by_label("Crossings: 0 → 0");
    h.get_by_label("Before drawing");
    h.get_by_label("After drawing");
    assert_eq!(h.state().session.revision(), revision);
    click(&mut h, "Clean Up");
    assert!(matches!(h.state().dialog, Dialog::None));
    let project = h.state().session.project().unwrap();
    assert_eq!(project.wire_path(&project.wires()[0]).len(), 2);
    assert_eq!(h.state().views.active.schematic.selection.wires.len(), 1);
    click(&mut h, "Undo");
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// A project change behind the open review leaves the plan on screen with the reason and
/// without Clean Up, so the plan shown is never replaced by one the action would not apply.
#[test]
fn cleanup_review_stops_offering_a_stale_plan() {
    let mut h = wire_harness(&[(4, 0), (4, 2), (6, 2), (6, 0)]);
    open(&mut h);
    let revision = h.state().session.revision();
    let far = json!({"from":{"x_nm":0,"y_nm":25_400_000},"to":{"x_nm":12_700_000,"y_nm":25_400_000},"bends":[],"expected_revision":revision});
    h.state_mut().session.apply(DRAW_WIRE, &far).unwrap();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::WireCleanup(_)));
    h.get_by_label("View or project changed. Cancel, then choose Clean Up Wires again.");
    h.get_by_label("Bends: 4 → 0");
    assert!(h.get_by_label("Clean Up").accesskit_node().is_disabled());
}

/// Cancel changes nothing, and a wire with no better route offers no Clean Up.
#[test]
fn cleanup_review_cancels_and_reports_nothing_to_improve() {
    let mut h = wire_harness(&[(4, 0), (4, 2), (6, 2), (6, 0)]);
    let before = h.state().session.snapshot().unwrap();
    open(&mut h);
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    let mut h = wire_harness(&[]);
    open(&mut h);
    h.get_by_label("Cleanup found no better route for the selected wires.");
    assert!(h.get_by_label("Clean Up").accesskit_node().is_disabled());
}

/// A review that has to zoom out for a long route names the net labels it draws as diamonds
/// in a legend, so the names do not depend on pointing at a marker; a short route needs none.
#[test]
fn cleanup_review_lists_the_net_labels_it_marks() {
    let mut h = wire_harness_to(60, &[(4, 0), (4, 2), (6, 2), (6, 0)]);
    for (name, style, x, y) in [("VBUS", "global", 30, 4), ("SIG", "local", 45, -2)] {
        let revision = h.state().session.revision();
        let params = json!({"name":name,"style":style,"x_nm":x * 1_270_000_i64,"y_nm":y * 1_270_000_i64,"expected_revision":revision});
        h.state_mut().run(pcbcraft_engine::net_labels::ADD, &params);
    }
    let wire = h.state().session.project().unwrap().wires()[0].id();
    h.state_mut().select(Selection::one_wire(wire));
    h.run();
    open(&mut h);
    h.get_by_label("Diamonds mark net labels: SIG, VBUS.");

    let mut h = wire_harness(&[(4, 0), (4, 2), (6, 2), (6, 0)]);
    open(&mut h);
    h.get_by_label("Bends: 4 → 0");
    assert!(h.query_by_label_contains("Diamonds mark net labels").is_none());
    assert_eq!(crate::wire_cleanup::marker_legend(&["A"; 10]), "Diamonds mark net labels: A, A, A, A, A, A, A, A and 2 more.");
}

/// The review names a selected locked wire as skipped while it redraws the rest, and a
/// selection of only locked wires explains why there is nothing to apply.
#[test]
fn cleanup_review_reports_locked_wires() {
    let mut h = wire_harness(&[(4, 0), (4, 2), (6, 2), (6, 0)]);
    let p = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
    let revision = h.state().session.revision();
    let params =
        json!({"from":p(0, 20),"to":p(10, 20),"bends":[p(4, 20), p(4, 22), p(6, 22), p(6, 20)],"auto_heal":false,"expected_revision":revision});
    h.state_mut().session.apply(DRAW_WIRE, &params).unwrap();
    let ids: Vec<String> = h.state().session.project().unwrap().wires().iter().map(|wire| wire.id()).collect();
    let revision = h.state().session.revision();
    let lock = json!({"items":{"symbols":[],"wires":[ids[1]]},"locked":true,"expected_revision":revision});
    h.state_mut().session.apply(pcbcraft_engine::wire::lock::SET_WIRES_LOCKED, &lock).unwrap();
    h.state_mut().select(Selection { wires: ids.iter().cloned().collect(), ..Selection::default() });
    h.run();
    open(&mut h);
    h.get_by_label("Redraws 1 wire of 2 selected wires. Endpoints, junctions and other wires stay as they are.");
    h.get_by_label(&format!("Skipped 1 locked wire: {}.", ids[1]));
    click(&mut h, "Cancel");

    h.state_mut().select(Selection::one_wire(ids[1].clone()));
    h.run();
    open(&mut h);
    h.get_by_label(pcbcraft_engine::wire::cleanup::ALL_LOCKED);
    assert!(h.get_by_label("Clean Up").accesskit_node().is_disabled());
}
