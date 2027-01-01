//! Synthetic current targets on routed layer changes away from the fixture pads.

use super::*;
use crate::{
    Project,
    board::{
        definition::{CircularNpth, CopperBinding, FootprintDefinition, USER_ARTWORK_FORMAT},
        post_machining::Operation,
        setup::{Stratum, ThicknessBasis},
        user_artwork::LocalSide,
    },
};

fn station(x_mm: i64) -> Point {
    Point { x_nm: x_mm * 1_000_000, y_nm: -15_000_000 }
}

fn place(session: &mut Session, net: Uuid, x: i64, drill: i64) -> Uuid {
    let address = net_target(session, net)["address"].clone();
    let target = json!({"kind":"persistent","project":address["project"],"scope":address["scope"],"net":net});
    session
        .apply(
            crate::ADD_VIA,
            &json!({
                "at":station(x),"target":target,"via_diameter_nm":drill+400_000,"via_drill_nm":drill,"expected_revision":session.revision()
            }),
        )
        .unwrap();
    view(session).vias().iter().find(|via| via.at == station(x)).unwrap().id
}

fn link(session: &mut Session, layer: Uuid, start: i64, end: i64) {
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer":layer,"points":[station(start),station(end)],"width_nm":1_400_000,"expected_revision":session.revision()
            }),
        )
        .unwrap();
}

/// The front track alone gives no transitions. Separate back tracks give two single-via
/// shortfalls; joining them gives one parallel transition that meets the target.
#[test]
fn only_vias_parallel_on_both_sides_clear_the_shortfall() {
    let mut session = routed_fixture();
    set_thickness(&mut session);
    let net = net_of(&session, routed_pad(&session).net_membership.unwrap());
    let layers = copper_layers(&session);
    let power = class(&mut session, "Feed");
    bind(&mut session, net, &[power]);
    let target = class_target(&session, power);
    set_intent(&mut session, target, inputs("2", "10"));
    let a = place(&mut session, net, -20, 300_000);
    let b = place(&mut session, net, -12, 300_000);
    link(&mut session, layers[0], -20, -12);
    let one_side = necks(&mut session);
    assert_eq!(row(&one_side, net)["via_transitions_checked"], 0);
    link(&mut session, layers[1], -20, -18);
    link(&mut session, layers[1], -14, -12);
    let separate = necks(&mut session);
    assert_eq!(row(&separate, net)["status"], "necks");
    assert_eq!(separate["totals"]["via_shortfalls"], 2);
    let findings = separate["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    for id in [a, b] {
        let finding = findings.iter().find(|f| f["items"] == json!([id])).unwrap();
        assert_eq!(finding["kind"], "via_count");
        let detail = &finding["detail"];
        assert_eq!(detail["net"], json!(net));
        assert_eq!(detail["source"], json!({"net_classes":[power]}));
        assert_eq!(detail["from_layer"], json!(layers[0]));
        assert_eq!(detail["to_layer"], json!(layers[1]));
        assert_eq!(detail["actual_vias"], 1);
        assert_eq!(detail["required_vias"], 2);
        assert_eq!(detail["additional_drill_nm"], 300_000);
        assert_eq!(detail["required_current_a"], 2.0);
    }
    link(&mut session, layers[1], -18, -14);
    let before = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    let together = necks(&mut session);
    assert_eq!(together["findings"], json!([]));
    assert_eq!(row(&together, net)["status"], "ok");
    assert_eq!(together["totals"]["via_transitions_checked"], 1);
    let transition = &together["via_transitions"][0];
    assert_eq!(transition["status"], "within");
    assert_eq!(transition["items"], json!([a.min(b), a.max(b)]));
    assert_eq!(transition["detail"]["actual_vias"], 2);
    assert_eq!(transition["detail"]["required_vias"], 2);
    assert_eq!(session.revision(), revision);
    assert_eq!(before, crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap());
    session.open_snapshot(crate::persistence::decode_documents(&before).unwrap());
    assert_eq!(necks(&mut session), together);
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("1", "10"));
    let overridden = necks(&mut session);
    let detail = &overridden["via_transitions"][0]["detail"];
    assert_eq!(detail["required_vias"], 1);
    assert_eq!(detail["source"], json!({"net":net}));
}

/// An unloaded inner stub leaves one through transition. Connecting a second via to the
/// stub splits the first barrel into two transitions and adds a third on the branch.
#[test]
fn unloaded_inner_stub_does_not_split_a_through_barrel_but_a_branch_does() {
    let mut session = crate::board::ratsnest::tests::fixture();
    session
        .apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let layers = crate::board::track::copper_stack(session.project().unwrap());
    let net = net_of(&session, routed_pad(&session).net_membership.unwrap());
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("2", "10"));
    place(&mut session, net, -20, 300_000);
    for i in [0, 1, 3] {
        link(&mut session, layers[i], -20, -16);
    }
    let report = necks(&mut session);
    assert_eq!(report["totals"]["via_transitions_checked"], 1);
    let detail = &report["via_transitions"][0]["detail"];
    assert_eq!(detail["from_layer"], json!(layers[0]));
    assert_eq!(detail["to_layer"], json!(layers[3]));
    place(&mut session, net, -12, 300_000);
    link(&mut session, layers[1], -16, -12);
    link(&mut session, layers[2], -12, -10);
    let branched = necks(&mut session);
    assert_eq!(branched["totals"]["via_transitions_checked"], 3);
    assert_eq!(branched["totals"]["via_shortfalls"], 3);
}

/// Two nets with vias on a board of known thickness. The first has two linked vias that meet
/// 2 A only together when `joined`; otherwise each has its own stub on the back.
fn linked_vias(joined: bool) -> (Session, Uuid, Uuid) {
    let mut session = routed_fixture();
    set_thickness(&mut session);
    let layers = copper_layers(&session);
    let first = routed_pad(&session).net_membership.unwrap();
    let second =
        view(&session).footprints().flat_map(|footprint| footprint.pads).find_map(|pad| pad.net_membership.filter(|&index| index != first)).unwrap();
    let [net, other] = [first, second].map(|membership| net_of(&session, membership));
    for (net, current) in [(net, "2"), (other, "0.5")] {
        let target = net_target(&session, net);
        set_intent(&mut session, target, inputs(current, "10"));
    }
    place(&mut session, net, -20, 300_000);
    place(&mut session, net, -12, 300_000);
    link(&mut session, layers[0], -20, -12);
    if joined {
        link(&mut session, layers[1], -20, -12);
    } else {
        link(&mut session, layers[1], -20, -19);
        link(&mut session, layers[1], -13, -12);
    }
    place(&mut session, other, 0, 300_000);
    for layer in layers {
        link(&mut session, layer, 0, 2);
    }
    let mut project = session.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let setup = board.setup.as_ref().unwrap();
    let mut stack = setup.stackup().clone();
    for stratum in &mut stack.strata {
        match stratum {
            Stratum::Copper { thickness_basis, .. } => *thickness_basis = Some(ThicknessBasis::Minimum),
            Stratum::Dielectric { thickness_nm, .. } => *thickness_nm = Some(930_000),
        }
    }
    board.setup = Some(setup.with_physical_stackup(stack, setup.materials().to_vec()).unwrap());
    session.open_snapshot(project);
    (session, net, other)
}

/// Edit a new definition revision used only by the first placement.
fn edit_first(project: &Arc<Project>, edit: impl FnOnce(&mut FootprintDefinition, Point)) -> Arc<Project> {
    let mut project = project.clone();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let origin = board.footprints()[0].point(Point { x_nm: 0, y_nm: 0 });
    let key = board.footprints()[0].key().unwrap();
    let mut definition = board.definitions[&key].as_ref().clone();
    definition.revision += 1;
    definition.format = USER_ARTWORK_FORMAT.into();
    edit(&mut definition, origin);
    board.footprints[0].definition_revision = definition.revision;
    board.definitions.insert((key.0, key.1, definition.revision), Arc::new(definition));
    project
}

/// Add a 0.4 mm non-plated drill at a board point, with a 4 mm back counterbore of `depth_nm`.
fn recess(project: &Arc<Project>, x_nm: i64, y_nm: i64, depth_nm: i64) -> Arc<Project> {
    let recessed = edit_first(project, |definition, origin| {
        definition.non_plated_holes.push(CircularNpth {
            center: Point { x_nm: x_nm - origin.x_nm, y_nm: y_nm - origin.y_nm },
            diameter_nm: 400_000,
            machining: vec![Operation::Counterbore { side: LocalSide::Opposite, diameter_nm: 4_000_000, depth_nm }],
            finished_hole: None,
        });
    });
    let board = &recessed.board;
    let placed = &board.footprints()[0];
    let holes: Vec<_> = placed.non_plated_holes(board.definition_for(placed).unwrap()).collect();
    assert_eq!(holes.last().unwrap().center, Point { x_nm, y_nm });
    recessed
}

/// A recess can sever the copper that makes two vias parallel. Only a cut on that copper's own
/// layer leaves the net unknown, and other nets keep their counts.
#[test]
fn cut_copper_between_vias_is_unchecked() {
    let (mut session, net, other) = linked_vias(true);
    let original = session.snapshot().unwrap();
    let intact = necks(&mut session);
    assert_eq!([net, other].map(|net| row(&intact, net)["status"].clone()), ["ok", "ok"]);
    assert_eq!(intact["totals"]["via_transitions_checked"], 2);

    session.open_snapshot(recess(&original, -16_000_000, -25_000_000, 500_000));
    view(&session).require_post_machining_support().unwrap();
    assert_eq!(necks(&mut session)["via_transitions"], intact["via_transitions"], "a distant recess changes nothing");

    session.open_snapshot(recess(&original, -16_000_000, -14_000_000, 500_000));
    view(&session).require_post_machining_support().unwrap();
    let cut = necks(&mut session);
    let affected = row(&cut, net);
    assert_eq!(affected["status"], "vias_unchecked");
    assert!(affected["vias_unchecked_reason"].as_str().unwrap().contains("non-plated opening"));
    assert_eq!(affected["via_transitions_checked"], 0);
    assert_eq!(row(&cut, other), row(&intact, other));
    assert_eq!(cut["totals"]["nets_with_unchecked_vias"], 1);

    // The same recess passes between the back stubs and misses the front track with its pilot.
    let (mut session, net, _) = linked_vias(false);
    let separate = recess(&session.snapshot().unwrap(), -16_000_000, -14_000_000, 500_000);
    session.open_snapshot(separate);
    let report = necks(&mut session);
    assert_eq!(row(&report, net)["status"], "necks");
    assert_eq!(row(&report, net)["vias_unchecked_reason"], json!(null));
    assert_eq!(report["totals"]["via_shortfalls"], 2);
}

/// A recess that may disconnect a plated land or leaves no stock is refused without arcs too.
#[test]
fn unsupported_machining_leaves_via_counts_unchecked_on_linear_boards() {
    let (mut session, net, other) = linked_vias(true);
    let original = session.snapshot().unwrap();
    let intact = necks(&mut session);
    let plated = |depth_nm| {
        edit_first(&original, |definition, _| {
            let pad = &mut definition.pads[0];
            pad.copper = CopperBinding::AllCopper;
            pad.drill_nm = Some(200_000);
            pad.machining = vec![Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: 300_000, depth_nm }];
            assert!(pad.valid());
        })
    };
    session.open_snapshot(plated(20_000));
    assert!(view(&session).arc_tracks().is_empty());
    view(&session).require_post_machining_support().unwrap();
    assert_eq!(necks(&mut session)["via_transitions"], intact["via_transitions"]);

    for (project, expected) in
        [(plated(40_000), "disconnect it from the plated barrel"), (recess(&original, -16_000_000, -25_000_000, 2_000_000), "positive stock")]
    {
        session.open_snapshot(project);
        assert!(view(&session).arc_tracks().is_empty());
        let reason = view(&session).require_post_machining_support().unwrap_err();
        assert!(reason.contains(expected), "{reason}");
        let report = necks(&mut session);
        assert_eq!(report["via_transitions"], json!([]));
        for net in [net, other] {
            assert_eq!(row(&report, net)["status"], "vias_unchecked");
            assert_eq!(row(&report, net)["vias_unchecked_reason"], json!(reason));
        }
    }
}

/// A board cut-out severs routed copper as a drill does.
#[test]
fn board_cut_out_through_joining_copper_is_unchecked() {
    let (mut session, net, other) = linked_vias(true);
    let intact = necks(&mut session);
    let outline = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    let mut draw = |x: [i64; 2], y: [i64; 2]| {
        let points = [[x[0], y[0]], [x[1], y[0]], [x[1], y[1]], [x[0], y[1]]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        session
            .apply(
                crate::ADD_DRAWING,
                &json!({"layer":outline,"points":points,"closed":true,"stroke_nm":100_000,"expected_revision":session.revision()}),
            )
            .unwrap();
        necks(&mut session)
    };
    let inside = draw([-40_000_000, 40_000_000], [-40_000_000, 40_000_000]);
    assert_eq!(inside["via_transitions"], intact["via_transitions"]);
    let cut = draw([-16_500_000, -15_500_000], [-17_000_000, -13_000_000]);
    assert_eq!(row(&cut, net)["status"], "vias_unchecked");
    assert!(row(&cut, net)["vias_unchecked_reason"].as_str().unwrap().contains("board edge"));
    assert_eq!(row(&cut, other), row(&intact, other));
}
