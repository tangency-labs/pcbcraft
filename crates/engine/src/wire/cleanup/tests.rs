use std::sync::Arc;

use serde_json::{Value, json};

use super::*;
use crate::{DRAW_WIRE, PLACE_SYMBOL, Session, net_labels, wire::path_contains_point};

/// Evaluate fixture labels with the default project clearance.
fn default_label_box(label: &Label) -> Option<Obstacle> {
    label_box(label, net_labels::DEFAULT_CLEARANCE_NM)
}

/// Build a model point in schematic grid units.
fn p(x: i64, y: i64) -> Point {
    Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }
}

/// Execute a fixture edit against the session's current revision.
fn run(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// Open an empty project for command-driven cleanup fixtures.
fn session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Cleanup"})).unwrap();
    s
}

/// Draw a free-ended wire exactly as authored, without healing its jogs, and return its ID.
fn draw(s: &mut Session, from: Point, bends: &[Point], to: Point) -> String {
    run(s, DRAW_WIRE, json!({"from":from,"to":to,"bends":bends,"auto_heal":false}));
    s.project().unwrap().wires().last().unwrap().id()
}

/// Select only wires, as the cleanup commands require.
fn wires(ids: &[&str]) -> Value {
    json!({"symbols":[],"wires":ids})
}

/// The current drawn route of one wire.
fn route(s: &Session, id: &str) -> Vec<Point> {
    let project = s.project().unwrap();
    project.wire_path(project.wires().iter().find(|wire| wire.id() == id).unwrap())
}

/// A hand-drawn block: a jogged wire straightens, a short detour removes a crossing, and the
/// unselected wire stays fixed. The preview reports the same result that apply commits, the
/// netlist is unchanged, undo restores the drawing in one step and a second run is a no-op.
#[test]
fn jogs_and_a_crossing_clean_up_around_a_fixed_wire() {
    let mut s = session();
    let jogged = draw(&mut s, p(0, 0), &[p(4, 0), p(4, 2), p(6, 2), p(6, 0)], p(10, 0));
    let fixed = draw(&mut s, p(5, 8), &[], p(5, 14));
    let crossing = draw(&mut s, p(0, 10), &[], p(10, 10));
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let nets = s.project().unwrap().connectivity().nets.clone();
    let items = wires(&[&jogged, &crossing, &fixed]);

    let preview = s.execute(PREVIEW, &json!({"items":wires(&[&jogged, &crossing])})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let report = &preview["wire_cleanup"];
    assert_eq!(report["before"], json!({"bends":4,"crossings":1,"length_nm":24 * GRID_NM}));
    assert_eq!(report["after"], json!({"bends":2,"crossings":0,"length_nm":26 * GRID_NM}));
    assert_eq!(report["wires"].as_array().unwrap().iter().map(|wire| wire["id"].as_str().unwrap()).collect::<Vec<_>>(), [&jogged, &crossing]);
    assert_eq!(report["wires"][0]["before"], json!([p(0, 0), p(4, 0), p(4, 2), p(6, 2), p(6, 0), p(10, 0)]));

    run(&mut s, CLEAN_UP, json!({"items":wires(&[&jogged, &crossing])}));
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(route(&s, &jogged), [p(0, 0), p(10, 0)]);
    assert_eq!(route(&s, &crossing), [p(0, 10), p(0, 7), p(10, 7), p(10, 10)]);
    assert_eq!(json!(route(&s, &crossing)), report["wires"][1]["after"]);
    assert_eq!(route(&s, &fixed), [p(5, 8), p(5, 14)]);
    assert_eq!(s.project().unwrap().connectivity().nets, nets);
    assert_eq!(s.project().unwrap().junctions().collect::<Vec<_>>(), before.junctions().collect::<Vec<_>>());

    let cleaned = s.revision();
    run(&mut s, CLEAN_UP, json!({"items":items}));
    assert_eq!(s.revision(), cleaned);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A wire drawn through a symbol or through a label's flag is rerouted around it, without
/// passing over the symbol's pins or the label's anchor.
#[test]
fn routes_leave_symbols_and_labels() {
    let mut s = session();
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":p(20, 0).x_nm,"y_nm":0}));
    let pins = s.project().unwrap().symbols()[0].pins();
    let across = if pins[0].y_nm == pins[1].y_nm { [p(20, -6), p(20, 6)] } else { [p(14, 0), p(26, 0)] };
    let through_symbol = draw(&mut s, across[0], &[], across[1]);
    run(&mut s, net_labels::ADD, json!({"name":"VCC","style":"global","x_nm":0,"y_nm":p(0, 20).y_nm}));
    let through_label = draw(&mut s, p(2, 17), &[], p(2, 23));

    run(&mut s, CLEAN_UP, json!({"items":wires(&[&through_symbol, &through_label])}));
    let rerouted = route(&s, &through_symbol);
    assert_eq!(rerouted.len(), 4);
    assert!(!path_contains_point(&rerouted, p(20, 0)) && pins.iter().all(|pin| !path_contains_point(&rerouted, *pin)));
    assert_eq!(route(&s, &through_label), [p(2, 17), p(4, 17), p(4, 23), p(2, 23)]);
}

/// A label connects every wire leg through its anchor, so a jog that carries one is tidied
/// only into a route that still runs through it; the shorter straight run is refused.
#[test]
fn a_route_keeps_the_named_anchors_it_runs_through() {
    let mut s = session();
    let jogged = draw(&mut s, p(0, 30), &[p(4, 30), p(4, 32), p(6, 32), p(6, 30)], p(10, 30));
    run(&mut s, net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":p(5, 32).x_nm,"y_nm":p(5, 32).y_nm}));
    let nets = s.project().unwrap().connectivity().nets.clone();

    run(&mut s, CLEAN_UP, json!({"items":wires(&[&jogged])}));
    assert_eq!(route(&s, &jogged), [p(0, 30), p(0, 32), p(10, 32), p(10, 30)]);
    assert_eq!(s.project().unwrap().connectivity().nets, nets);
}

/// A bus entry reaches the net of any wire through its wire end, so a jog that carries one
/// keeps running through it: the straight run would leave the entry unconnected.
#[test]
fn a_route_keeps_the_bus_entry_wire_ends_it_runs_through() {
    let mut s = session();
    let jogged = draw(&mut s, p(0, 30), &[p(4, 30), p(4, 32), p(6, 32), p(6, 30)], p(10, 30));
    run(&mut s, crate::buses::DRAW, json!({"points":[p(0, 34), p(10, 34)]}));
    run(&mut s, crate::buses::PLACE_ENTRY, json!({"x_nm":p(3, 34).x_nm,"y_nm":p(3, 34).y_nm,"direction":"up_right"}));
    assert_eq!(s.project().unwrap().bus_entries()[0].wire_end(), p(5, 32));

    run(&mut s, CLEAN_UP, json!({"items":wires(&[&jogged])}));
    let after = route(&s, &jogged);
    assert!(path_contains_point(&after, p(5, 32)), "{after:?}");
    assert_ne!(after, [p(0, 30), p(10, 30)]);
    assert_eq!(s.project().unwrap().bus_analysis().entries[0].status, crate::buses::EntryStatus::Unlabeled, "the entry still meets the wire");
}

/// A bus label makes no electrical contact, so a wire jog under one can straighten whenever
/// the shorter route clears the drawn bus stub and name.
#[test]
fn bus_label_over_wire_jog_lets_wire_straighten_when_clear() {
    let mut s = session();
    let jogged = draw(&mut s, p(0, 30), &[p(4, 30), p(4, 32), p(6, 32), p(6, 30)], p(10, 30));
    run(&mut s, net_labels::ADD, json!({"name":"D[0..7]","style":"bus","x_nm":p(5, 32).x_nm,"y_nm":p(5, 32).y_nm}));
    let nets = s.project().unwrap().connectivity().nets.clone();

    run(&mut s, CLEAN_UP, json!({"items":wires(&[&jogged])}));
    assert_eq!(route(&s, &jogged), [p(0, 30), p(10, 30)]);
    assert_eq!(s.project().unwrap().connectivity().nets, nets);
}

/// Cleanup routes wires around a bus label's drawn stub (also when the name is hidden), while
/// a wire across only the estimated name keeps its drawing, because the detour would make the
/// selection costlier. Two wires crossing at a bus label's anchor still count as a crossing.
#[test]
fn routes_leave_bus_labels_and_count_crossings_at_their_anchor() {
    let mut s = session();
    run(&mut s, net_labels::ADD, json!({"name":"D[0..7]","style":"bus","x_nm":p(5, 20).x_nm,"y_nm":p(5, 20).y_nm}));
    let through_stub = draw(&mut s, p(0, 20), &[], p(12, 20));
    run(&mut s, net_labels::ADD, json!({"name":"A[0..3]","style":"bus","x_nm":p(30, 20).x_nm,"y_nm":p(30, 20).y_nm}));
    let through_name = draw(&mut s, p(33, 17), &[], p(33, 23));
    let hidden = crate::schematic::fields::Layout { visible: false, ..Default::default() };
    run(&mut s, net_labels::ADD, json!({"name":"B[0..1]","style":"bus","x_nm":p(5, 40).x_nm,"y_nm":p(5, 40).y_nm,"text":hidden}));
    let through_hidden = draw(&mut s, p(0, 40), &[], p(10, 40));

    run(&mut s, CLEAN_UP, json!({"items":wires(&[&through_stub, &through_name, &through_hidden])}));
    assert_eq!(route(&s, &through_stub), [p(0, 20), p(0, 21), p(12, 21), p(12, 20)]);
    assert_eq!(route(&s, &through_name), [p(33, 17), p(33, 23)]);
    assert_eq!(route(&s, &through_hidden), [p(0, 40), p(0, 39), p(10, 39), p(10, 40)]);

    let flat = draw(&mut s, p(0, 60), &[], p(10, 60));
    draw(&mut s, p(5, 56), &[], p(5, 64));
    run(&mut s, net_labels::ADD, json!({"name":"C[0..3]","style":"bus","x_nm":p(5, 60).x_nm,"y_nm":p(5, 60).y_nm}));
    let preview = s.execute(PREVIEW, &json!({"items":wires(&[&flat])})).unwrap();
    assert_eq!(preview["wire_cleanup"]["before"]["crossings"], 1);
}

/// Refusals change nothing: a selection with anything but wires, an empty one, an unknown
/// wire and a stale revision.
#[test]
fn invalid_cleanups_change_nothing() {
    let mut s = session();
    let wire = draw(&mut s, p(0, 0), &[p(0, 3), p(4, 3)], p(4, 0));
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    for items in [
        json!({"symbols":["symbol-9"],"wires":[wire]}),
        json!({"symbols":[],"wires":[wire],"texts":["text-1"]}),
        json!({"symbols":[],"wires":[]}),
        wires(&["wire-999"]),
    ] {
        assert!(s.apply(CLEAN_UP, &json!({"items":items,"expected_revision":revision})).is_err());
        assert!(s.execute(PREVIEW, &json!({"items":items})).is_err());
    }
    assert!(matches!(
        s.apply(CLEAN_UP, &json!({"items":wires(&[&wire]),"expected_revision":revision + 1})),
        Err(CommandError::StaleRevision { current }) if current == revision
    ));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
}

/// Label boxes follow the canvas glyphs: a global flag and a bus stub extend along their
/// rotation, while local and bus names read horizontally one grid from their anchor.
#[test]
fn label_boxes_follow_style_and_rotation() {
    let label = |style, rotation| Label { id: 1, name: "ABCDE".into(), style, shape: None, at: p(10, 10), rotation, text: None };
    let flag = default_label_box(&label(Style::Global, 0)).unwrap();
    assert_eq!((flag.low.x_nm, flag.high.x_nm), (p(10, 0).x_nm, p(10, 0).x_nm + GRID_NM * 44 / 10));
    assert!(flag.blocks(p(12, 8), p(12, 12)) && !flag.blocks(p(9, 8), p(9, 12)) && !flag.blocks(p(10, 8), p(10, 12)));
    let turned = default_label_box(&label(Style::Global, 90)).unwrap();
    assert!(turned.blocks(p(8, 8), p(12, 8)) && !turned.blocks(p(8, 12), p(12, 12)));
    let name = default_label_box(&label(Style::Local, 180)).unwrap();
    assert!(name.blocks(p(8, 10), p(8, 12)) && !name.blocks(p(11, 10), p(11, 12)) && !name.blocks(p(0, 10), p(20, 10)));
    let bus = default_label_box(&label(Style::Bus, 0)).unwrap();
    assert!(bus.blocks(p(11, 8), p(11, 12)) && bus.blocks(p(8, 10), p(14, 10)) && bus.blocks(p(8, 9), p(14, 9)));
    assert!(!bus.blocks(p(8, 8), p(14, 8)) && !bus.blocks(p(8, 11), p(14, 11)) && !bus.blocks(p(10, 8), p(10, 12)));
    let bus_90 = default_label_box(&label(Style::Bus, 90)).unwrap();
    assert!(bus_90.blocks(p(8, 9), p(12, 9)) && !bus_90.blocks(p(8, 11), p(12, 11)));
    let bus_180 = default_label_box(&label(Style::Bus, 180)).unwrap();
    assert!(bus_180.blocks(p(8, 8), p(8, 12)) && !bus_180.blocks(p(11, 8), p(11, 12)) && !bus_180.blocks(p(6, 9), p(12, 9)));
    let bus_270 = default_label_box(&label(Style::Bus, 270)).unwrap();
    assert!(bus_270.blocks(p(8, 11), p(12, 11)) && !bus_270.blocks(p(8, 9), p(12, 9)));
}

/// A global flag is drawn at its default size whatever the name's height, so a smaller name
/// leaves the box as it is. An authored name is centred on its text anchor, so a larger one
/// widens the box to both sides, also back past the electrical anchor.
#[test]
fn an_authored_name_widens_its_label_box_around_the_text_anchor() {
    let label = |style, height_nm: Option<i64>| Label {
        id: 1,
        name: "ABCDE".into(),
        style,
        shape: None,
        at: p(10, 10),
        rotation: 0,
        text: height_nm.map(|height_nm| crate::schematic::fields::Layout { height_nm, ..Default::default() }),
    };
    let flag = default_label_box(&label(Style::Global, None)).unwrap();
    assert_eq!(default_label_box(&label(Style::Global, Some(GRID_NM / 2))).unwrap(), flag);
    let large = default_label_box(&label(Style::Global, Some(GRID_NM * 3))).unwrap();
    assert!(large.high.x_nm > flag.high.x_nm && large.blocks(p(8, 11), p(20, 11)));
    assert!(large.blocks(p(9, 8), p(9, 12)) && !flag.blocks(p(9, 8), p(9, 12)));
    // A local name with authored text is centred too, where the default one reads away.
    let (plain, centred) =
        (default_label_box(&label(Style::Local, None)).unwrap(), default_label_box(&label(Style::Local, Some(GRID_NM * 2))).unwrap());
    assert!(centred.blocks(p(8, 7), p(8, 11)) && !plain.blocks(p(8, 7), p(8, 11)) && plain.blocks(p(12, 7), p(12, 11)));
}

/// A body of one straight stroke still blocks a route across it over its whole length.
#[test]
fn a_stroke_only_symbol_blocks_over_its_whole_length() {
    let stroke = symbol_box([p(-4, 0), p(4, 0)]).unwrap();
    assert!(stroke.blocks(p(3, -2), p(3, 2)) && !stroke.blocks(p(5, -2), p(5, 2)) && !stroke.blocks(p(-6, 1), p(6, 1)));
    assert_eq!(symbol_box([p(0, 0), p(4, 3)]), Some(Obstacle::new(p(0, 0), p(4, 3))));
    assert_eq!(symbol_box([]), None);
}

/// Two wires crossing on a label anchor are connected there, so that point is no crossing.
#[test]
fn a_crossing_on_a_named_anchor_is_a_connection() {
    let mut s = session();
    let flat = draw(&mut s, p(0, 40), &[], p(10, 40));
    draw(&mut s, p(5, 36), &[], p(5, 44));
    let preview = s.execute(PREVIEW, &json!({"items":wires(&[&flat])})).unwrap();
    assert_eq!(preview["wire_cleanup"]["before"]["crossings"], 1);
    run(&mut s, net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":p(5, 40).x_nm,"y_nm":p(5, 40).y_nm}));
    let preview = s.execute(PREVIEW, &json!({"items":wires(&[&flat])})).unwrap();
    assert_eq!(preview["wire_cleanup"]["before"]["crossings"], 0);
    assert_eq!(preview["wire_cleanup"]["after"]["crossings"], 0);
}

/// A hidden name is not drawn, so it blocks nothing: a local label has no box, a bus label
/// keeps only its stub and a global one keeps only its flag.
#[test]
fn a_hidden_name_is_no_obstacle() {
    let label = |style| Label {
        id: 1,
        name: "ABCDE".into(),
        style,
        shape: None,
        at: p(10, 10),
        rotation: 0,
        text: Some(crate::schematic::fields::Layout { visible: false, height_nm: GRID_NM * 3, ..Default::default() }),
    };
    assert_eq!(default_label_box(&label(Style::Local)), None);
    assert_eq!(default_label_box(&label(Style::Global)), default_label_box(&Label { text: None, ..label(Style::Global) }));
    let bus_stub = default_label_box(&label(Style::Bus)).unwrap();
    assert!(bus_stub.blocks(p(11, 8), p(11, 12)) && bus_stub.blocks(p(8, 10), p(14, 10)));
    assert!(!bus_stub.blocks(p(8, 9), p(14, 9)) && !bus_stub.blocks(p(13, 8), p(13, 12)));
}

/// A wire through a sheet symbol is rerouted clear of its outline: the nearest channel lies
/// on the symbol's top border, where the route would be drawn over the border line.
#[test]
fn routes_do_not_run_along_a_sheet_symbol_outline() {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    let through = draw(&mut s, p(-3, 51), &[], p(30, 51));
    run(&mut s, crate::hierarchy::CREATE_CHILD, json!({"name":"Child","x_nm":0,"y_nm":p(0, 50).y_nm}));
    let project = s.project().unwrap().for_sheet(parent).unwrap();
    let block = &project.sheet_symbols()[0];
    assert_eq!((block.at, project.sheet_symbol_size(block).x_nm < 30 * GRID_NM), (p(0, 50), true));
    run(&mut s, CLEAN_UP, json!({"items":wires(&[&through]),"sheet":parent.id()}));
    let project = s.project().unwrap().for_sheet(parent).unwrap();
    let wire = project.wires().iter().find(|wire| wire.id() == through).unwrap();
    assert_eq!(project.wire_path(wire), [p(-3, 51), p(-3, 49), p(30, 49), p(30, 51)]);

    let outline = Obstacle::new(p(0, 0), p(8, 6)).outlined();
    assert!(outline.blocks(p(-2, 0), p(10, 0)) && outline.blocks(p(8, 2), p(8, 4)) && !Obstacle::new(p(0, 0), p(8, 6)).blocks(p(-2, 0), p(10, 0)));
    assert!(!outline.blocks(p(4, -3), p(4, 0)) && !outline.blocks(p(-2, -1), p(10, -1)) && !outline.blocks(p(8, 0), p(12, 0)));
}

/// Lock or unlock wires through the shared command at the current revision.
fn lock(s: &mut Session, ids: &[&str], locked: bool) {
    run(s, crate::wire::lock::SET_WIRES_LOCKED, json!({"items":{"symbols":[],"wires":ids},"locked":locked}));
}

/// A locked wire in the selection keeps its exact drawing, endpoints and ID while the
/// unlocked wires around it are cleaned. Preview and apply both list it as skipped, the
/// netlist is unchanged and one Undo restores the drawing. Unlocked again, cleanup redraws it.
#[test]
fn locked_wires_are_skipped_and_reported() {
    let mut s = session();
    let jogged = draw(&mut s, p(0, 0), &[p(4, 0), p(4, 2), p(6, 2), p(6, 0)], p(10, 0));
    let reviewed = draw(&mut s, p(0, 20), &[p(4, 20), p(4, 22), p(6, 22), p(6, 20)], p(10, 20));
    let fixed = draw(&mut s, p(5, 8), &[], p(5, 14));
    let crossing = draw(&mut s, p(0, 10), &[], p(10, 10));
    lock(&mut s, &[&reviewed], true);
    let locked_wire = s.project().unwrap().wires().iter().find(|wire| wire.id() == reviewed).unwrap().clone();
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let nets = s.project().unwrap().connectivity().nets.clone();
    let items = wires(&[&jogged, &reviewed, &crossing]);

    let preview = s.execute(PREVIEW, &json!({"items":items})).unwrap();
    let report = &preview["wire_cleanup"];
    assert_eq!(report["skipped_locked_wires"], json!([reviewed]));
    assert_eq!(report["wires"].as_array().unwrap().iter().map(|wire| wire["id"].as_str().unwrap()).collect::<Vec<_>>(), [&jogged, &crossing]);
    assert_eq!(report["before"], json!({"bends":4,"crossings":1,"length_nm":24 * GRID_NM}), "totals leave the locked wire out");
    assert_eq!(s.revision(), revision);

    let applied = s.execute(CLEAN_UP, &json!({"items":items,"expected_revision":revision})).unwrap();
    assert_eq!(applied["wire_cleanup"]["skipped_locked_wires"], json!([reviewed]));
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(route(&s, &jogged), [p(0, 0), p(10, 0)]);
    assert_eq!(json!(route(&s, &crossing)), report["wires"][1]["after"]);
    assert_eq!(route(&s, &fixed), [p(5, 8), p(5, 14)]);
    let kept = s.project().unwrap().wires().iter().find(|wire| wire.id() == reviewed).unwrap().clone();
    assert_eq!(kept, locked_wire, "the locked wire keeps its points, endpoints, ID and lock");
    assert_eq!(s.project().unwrap().connectivity().nets, nets);

    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    lock(&mut s, &[&reviewed], false);
    let reopened = s.execute(PREVIEW, &json!({"items":wires(&[&reviewed])})).unwrap();
    assert_eq!(reopened["wire_cleanup"]["skipped_locked_wires"], json!([]));
    assert_eq!(reopened["wire_cleanup"]["wires"][0]["id"], json!(reviewed));
}

/// A selection of only locked wires has nothing to apply: preview and apply say so and
/// nothing changes. Without inspection the apply reply still lists skipped wires.
#[test]
fn an_all_locked_selection_has_nothing_to_apply() {
    let mut s = session();
    let first = draw(&mut s, p(0, 0), &[p(4, 0), p(4, 2), p(6, 2), p(6, 0)], p(10, 0));
    let second = draw(&mut s, p(0, 6), &[p(4, 6), p(4, 8)], p(10, 8));
    lock(&mut s, &[&first, &second], true);
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let items = wires(&[&first, &second]);

    let preview = s.execute(PREVIEW, &json!({"items":items})).unwrap_err();
    assert_eq!(preview.to_string(), CommandError::InvalidParams(ALL_LOCKED.into()).to_string());
    let applied = s.execute(CLEAN_UP, &json!({"items":items,"expected_revision":revision})).unwrap_err();
    assert!(applied.to_string().contains("all selected wires are locked"), "{applied}");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    lock(&mut s, &[&second], false);
    let reply = s.execute_without_inspection(CLEAN_UP, &json!({"items":items,"expected_revision":s.revision()})).unwrap();
    assert_eq!(reply["wire_cleanup"]["skipped_locked_wires"], json!([first]));
    assert_eq!(route(&s, &first), [p(0, 0), p(4, 0), p(4, 2), p(6, 2), p(6, 0), p(10, 0)]);
}

/// Issue #915: redrawn one at a time, two short links under label names would detour around
/// them, one of them across an unselected wire, so the selection would gain bends and a
/// crossing. Those links keep their drawing while the jog still straightens, and applying
/// commits exactly what the preview reports, with the same obstruction list.
#[test]
fn cleanup_never_leaves_the_selection_costlier() {
    let mut s = session();
    let link = draw(&mut s, p(-1, 10), &[], p(4, 10));
    let crossing_link = draw(&mut s, p(20, 10), &[], p(25, 10));
    let fence = draw(&mut s, p(23, 1), &[], p(23, 9));
    let jogged = draw(&mut s, p(0, 30), &[p(4, 30), p(4, 32), p(6, 32), p(6, 30)], p(10, 30));
    // Each name box covers its link; the anchors sit just below, off the links.
    for x in [0, 20] {
        run(&mut s, net_labels::ADD, json!({"name":"VOUT","style":"local","x_nm":p(x, 11).x_nm,"y_nm":p(x, 11).y_nm}));
    }
    let items = wires(&[&link, &crossing_link, &jogged]);
    let revision = s.revision();

    let preview = s.execute(PREVIEW, &json!({"items":items})).unwrap();
    let report = &preview["wire_cleanup"];
    assert_eq!(report["before"], json!({"bends":4,"crossings":0,"length_nm":24 * GRID_NM}));
    assert_eq!(report["after"], json!({"bends":0,"crossings":0,"length_nm":20 * GRID_NM}));
    assert_eq!(report["wires"].as_array().unwrap().iter().map(|wire| wire["id"].as_str().unwrap()).collect::<Vec<_>>(), [&jogged]);
    assert_eq!(report["obstructed"], json!([]));

    let applied = s.execute(CLEAN_UP, &json!({"items":items,"expected_revision":revision})).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(applied["wire_cleanup"]["obstructed"], report["obstructed"]);
    assert_eq!(json!(route(&s, &jogged)), report["wires"][0]["after"]);
    assert_eq!(route(&s, &link), [p(-1, 10), p(4, 10)]);
    assert_eq!(route(&s, &crossing_link), [p(20, 10), p(25, 10)]);
    assert_eq!(route(&s, &fence), [p(23, 1), p(23, 9)]);
}

/// A wire cleanup cannot clear is listed with the symbol in its way: one between a resistor's
/// pins runs through its body, and one held on a label anchor runs over a pin and ends inside
/// another body. Pins a wire ends on are not listed. Apply, with or without the project
/// inspection, replies with the same list as the preview.
#[test]
fn wires_left_through_a_body_or_over_a_pin_are_listed() {
    let mut s = session();
    let across = draw(&mut s, p(16, 0), &[], p(24, 0));
    let held = draw(&mut s, p(32, 0), &[], p(40, 0));
    let routes = s.snapshot().unwrap();
    for x in [20, 40] {
        run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":p(x, 0).x_nm,"y_nm":0}));
    }
    let symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| (symbol.id(), symbol.pins())).collect();
    assert_eq!(symbols[0].1, [p(16, 0), p(24, 0)]);
    assert_eq!(symbols[1].1, [p(36, 0), p(44, 0)]);
    // Simulate routes already present in a saved drawing. Normal edits can attach pins
    // to these runs and remove the span between pins before cleanup can inspect it.
    let mut project = s.project().unwrap().clone();
    let sheet = project.sheet_mut();
    sheet.wires = Arc::clone(&routes.wires);
    sheet.junctions = Arc::clone(&routes.junctions);
    sheet.connectivity = Arc::default();
    s.change(project).unwrap();
    run(&mut s, net_labels::ADD, json!({"name":"TAP","style":"local","x_nm":p(34, 0).x_nm,"y_nm":0}));
    let items = wires(&[&across, &held]);

    let preview = s.execute(PREVIEW, &json!({"items":items})).unwrap();
    let report = &preview["wire_cleanup"];
    assert_eq!(report["wires"], json!([]));
    let listed: Vec<_> = report["obstructed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["id"].as_str().unwrap(), entry["symbol"].as_str().unwrap(), entry.get("pin").and_then(Value::as_str)))
        .collect();
    assert_eq!(
        listed,
        [
            (across.as_str(), symbols[0].0.as_str(), None),
            (held.as_str(), symbols[1].0.as_str(), None),
            (held.as_str(), symbols[1].0.as_str(), Some("1"))
        ]
    );
    assert!(report["obstructed"].as_array().unwrap().iter().all(|entry| entry["reference"].is_string()));

    let revision = s.revision();
    let applied = s.execute(CLEAN_UP, &json!({"items":items,"expected_revision":revision})).unwrap();
    assert_eq!(s.revision(), revision);
    assert_eq!(applied["wire_cleanup"]["obstructed"], report["obstructed"]);
    let compact = s.execute_without_inspection(CLEAN_UP, &json!({"items":items,"expected_revision":revision})).unwrap();
    assert_eq!(compact, json!({"revision":revision,"wire_cleanup":{"obstructed":report["obstructed"],"skipped_locked_wires":[]}}));
}

/// Neither planner follows a legacy displacement. A justified name turns with the contact.
#[test]
fn label_clearance_ignores_old_offsets_and_turns_with_justification() {
    use crate::schematic::fields::{Layout, VerticalAlign};
    let mut label = Label {
        id: 1,
        name: "ABCDE".into(),
        style: Style::Local,
        shape: None,
        at: p(0, 0),
        rotation: 90,
        text: Some(Layout { align: TextAlign::Start, ..Default::default() }),
    };
    let before = label_extents(&label, net_labels::DEFAULT_CLEARANCE_NM).next().unwrap();
    label.text.as_mut().unwrap().offset = Some(p(50, 50));
    assert_eq!(label_extents(&label, net_labels::DEFAULT_CLEARANCE_NM).next().unwrap(), before);
    label.text.as_mut().unwrap().vertical_align = Some(VerticalAlign::Bottom);
    let area = default_label_box(&label).unwrap();
    let wider = label_box(&label, 20).unwrap();
    assert_eq!(wider.high, Point { x_nm: -GRID_NM / 5, y_nm: -GRID_NM / 5 });
    assert_eq!(area.high, Point { x_nm: -GRID_NM / 10, y_nm: -GRID_NM / 10 });
    assert_eq!(label_extents(&label, net_labels::DEFAULT_CLEARANCE_NM).next().unwrap(), [area.low, area.high]);
}
