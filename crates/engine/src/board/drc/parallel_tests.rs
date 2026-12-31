//! Parallel run limits (#1372): coupled length per pair of nets, layers and planes, net classes,
//! differential pairs, parity with the resumable job, and storage.
use super::*;
use crate::board::{
    assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
    definition::basic_components,
    rules::Values,
    track::tests::{copper_layers, view},
    update::INITIALIZE_BASELINE,
};
use crate::nets::{Anchor, AnchorKind, CREATE_PAIR, ClassTarget, PROMOTE, SET_CLASSES, new_pair_id};
use crate::persistence::{decode_documents, encode_documents};
use crate::{
    ADD_TRACKS, ADD_VIA, CONNECT_PINS, CommandError, GLOSS_TRACKS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, RETRACE_TRACKS, SET_RULES, net_classes,
};
use serde_json::{Value, json};
use uuid::Uuid;

const MM: i64 = 1_000_000;
const WIDTH: i64 = 250_000;

/// A missing class (normally refused) before a working limit exercises saved indices.
pub(super) fn report_board() -> Session {
    let mut s = side_by_side();
    apply(&mut s, net_classes::CREATE, json!({"name":"Gone","rules":{}}));
    let class = s.project().unwrap().net_classes().definitions.last().unwrap().id;
    limits(&mut s, &[limit([Some(class), None], "same", 300, 20), limit([None, None], "same", 300, 20)]);
    let mut project = s.project().unwrap().clone();
    std::sync::Arc::make_mut(&mut project.net_classes).definitions.clear();
    s.open_snapshot(std::sync::Arc::new(project));
    s
}

/// Apply one command at the current revision.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
}

/// Four placed 0402 resistors. Terminal 2 of the part at (5, 5) mm joins terminal 1 of the part
/// at (45, 5) mm, and the parts at y = 15 mm carry a second net in the same way.
fn fixture(copper_layers: usize) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let places = [(5, 5), (5, 15), (45, 5), (45, 15)];
    for index in 0..places.len() {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":index as i64 * 10 * MM,"y_nm":0}));
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = basic_components("resistor-0402").unwrap();
    for ((_, component), (x, y)) in symbols.iter().zip(places) {
        let component = format!("component-{component}");
        apply(
            &mut s,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
        );
        apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":x * MM,"y_nm":y * MM}));
    }
    for (from, to) in [(0, 2), (1, 3)] {
        let terminal = |index: usize, number: &str| json!({"symbol":symbols[index].0,"terminal":number});
        apply(&mut s, CONNECT_PINS, json!({"from":terminal(from, "2"),"to":terminal(to, "1")}));
    }
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":copper_layers,"resolve_existing_footprints":true}));
    apply(&mut s, INITIALIZE_BASELINE, json!({}));
    s
}

/// Pad 2 of the part at (5, `y`) mm.
fn pad(s: &Session, y: i64) -> Point {
    let footprint = view(s).footprints().find(|footprint| footprint.position == Point { x_nm: 5 * MM, y_nm: y * MM }).unwrap();
    footprint.pads.iter().find(|pad| pad.number == "2").unwrap().center
}

/// Route from the part at (5, `row`) mm through (8 mm, `row`) and along `points`.
fn route(s: &mut Session, row: i64, points: &[(i64, i64)]) {
    let layer = copper_layers(s)[0];
    let start = [pad(s, row), Point { x_nm: 8 * MM, y_nm: row * MM }];
    let points: Vec<_> = start.into_iter().chain(points.iter().map(|&(x_nm, y_nm)| Point { x_nm, y_nm })).collect();
    apply(s, ADD_TRACKS, json!({"layer":layer,"width_nm":WIDTH,"points":points}));
}

/// Two nets 0.2 mm apart, edge to edge, for 30 mm on the front.
fn side_by_side() -> Session {
    let mut s = fixture(2);
    route(&mut s, 5, &[(8 * MM, 9_800_000), (38 * MM, 9_800_000)]);
    route(&mut s, 15, &[(8 * MM, 10_250_000), (38 * MM, 10_250_000)]);
    s
}

/// One limit of `gap_um` and `length_mm`.
fn limit(classes: [Option<Uuid>; 2], layers: &str, gap_um: i64, length_mm: i64) -> Value {
    json!({"classes":classes,"layers":layers,"gap_nm":gap_um * 1_000,"length_nm":length_mm * MM})
}

/// Save the limits beside the built-in defaults.
fn limits(s: &mut Session, runs: &[Value]) {
    let board = view(s).target.board;
    apply(s, SET_RULES, json!({"board":board,"rules":Values::default(),"parallel_runs":runs}));
}

/// The parallel run findings of the synchronous check, after the resumable job gave the same
/// report for several batch sizes.
fn findings(s: &Session) -> Vec<Value> {
    let expected = s.check_design(&json!({})).unwrap();
    for budget in [1, 7, 4096] {
        let mut job = s.design_check_job(&json!({})).unwrap();
        while !job.step(budget) {}
        assert_eq!(json!(job.take_report().unwrap()), expected, "budget {budget}");
    }
    expected["violations"].as_array().unwrap().iter().filter(|v| v["kind"].as_str().unwrap().starts_with("parallel_run")).cloned().collect()
}

/// Two tracks 0.2 mm apart for 30 mm break a 0.3 mm / 20 mm limit and pass 0.3 mm / 40 mm, a
/// limit of exactly their length, and a gap of exactly their distance.
#[test]
fn a_run_longer_than_the_limit_is_one_finding() {
    let mut s = side_by_side();
    assert!(findings(&s).is_empty(), "nothing is checked without a limit");
    limits(&mut s, &[limit([None, None], "same", 300, 20)]);
    let found = findings(&s);
    assert_eq!(found.len(), 1, "{found:#?}");
    let message = found[0]["message"].as_str().unwrap();
    assert!(message.contains("30.000 mm on") && message.contains("0.200 mm apart") && message.contains("20.000 mm"), "{message}");
    assert_eq!(found[0]["items"].as_array().unwrap().len(), 2);
    assert_eq!(found[0]["nets"].as_array().unwrap().len(), 2);
    assert_eq!(found[0]["at"]["x_nm"], 23 * MM, "the middle of the run");
    for (gap_um, length_mm) in [(300, 40), (300, 30), (200, 0)] {
        limits(&mut s, &[limit([None, None], "same", gap_um, length_mm)]);
        assert!(findings(&s).is_empty(), "{gap_um} um, {length_mm} mm");
    }
}

/// Two 12 mm stretches with a wide part between them add up, and neither alone is enough.
#[test]
fn separate_stretches_add_up() {
    let mut s = fixture(2);
    route(&mut s, 5, &[(8 * MM, 9_800_000), (38 * MM, 9_800_000)]);
    let near = 10_250_000;
    route(&mut s, 15, &[(8 * MM, near), (20 * MM, near), (20 * MM, 12 * MM), (26 * MM, 12 * MM), (26 * MM, near), (38 * MM, near)]);
    limits(&mut s, &[limit([None, None], "same", 300, 20)]);
    let found = findings(&s);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0]["message"].as_str().unwrap().contains("24.000 mm on"), "{}", found[0]["message"]);
    limits(&mut s, &[limit([None, None], "same", 300, 24)]);
    assert!(findings(&s).is_empty());
}

/// Tracks over each other on neighbouring layers have their own limit. A plane between their
/// layers, and a crossing, leave nothing to report.
#[test]
fn neighbouring_layers_have_their_own_limit() {
    for (below, expected) in [(1, 1), (2, 0)] {
        let mut s = fixture(4);
        route(&mut s, 5, &[(8 * MM, 10 * MM), (38 * MM, 10 * MM)]);
        let layers = crate::board::padstack::copper_order(view(&s).setup().unwrap());
        route(&mut s, 15, &[]);
        let at = Point { x_nm: 8 * MM, y_nm: 15 * MM };
        apply(&mut s, ADD_VIA, json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
        let points = [at, Point { x_nm: 10 * MM, y_nm: 15 * MM }, Point { x_nm: 10 * MM, y_nm: 10 * MM }, Point { x_nm: 38 * MM, y_nm: 10 * MM }];
        apply(&mut s, ADD_TRACKS, json!({"layer":layers[below],"width_nm":WIDTH,"points":points}));
        limits(&mut s, &[limit([None, None], "same", 300, 1)]);
        assert!(findings(&s).is_empty(), "the limit for one layer does not apply");
        limits(&mut s, &[limit([None, None], "neighboring", 100, 5)]);
        let found = findings(&s);
        assert_eq!(found.len(), expected, "layer {below}: {found:#?}");
        if let Some(found) = found.first() {
            let message = found["message"].as_str().unwrap();
            assert!(message.contains("28.000 mm on") && message.contains("overlapping"), "{message}");
        }
    }
    let mut s = fixture(2);
    route(&mut s, 5, &[(30 * MM, 5 * MM)]);
    route(&mut s, 15, &[]);
    let at = Point { x_nm: 8 * MM, y_nm: 15 * MM };
    apply(&mut s, ADD_VIA, json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let points = [at, Point { x_nm: 20 * MM, y_nm: 15 * MM }, Point { x_nm: 20 * MM, y_nm: 0 }];
    let back = copper_layers(&s)[1];
    apply(&mut s, ADD_TRACKS, json!({"layer":back,"width_nm":WIDTH,"points":points}));
    limits(&mut s, &[limit([None, None], "neighboring", 300, 0)]);
    assert!(findings(&s).is_empty(), "a right-angle crossing is not a parallel run");
}

/// A limit between classes covers only their nets, in either order. A class it names is kept
/// until the limit changes, or replaced in it.
#[test]
fn classes_choose_the_nets() {
    let mut s = side_by_side();
    let class = |s: &mut Session, name: &str| {
        apply(s, net_classes::CREATE, json!({"name":name,"rules":{}}));
        s.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id
    };
    let (noisy, quiet, spare) = (class(&mut s, "Noisy"), class(&mut s, "Quiet"), class(&mut s, "Spare"));
    for (part, own) in [(0, noisy), (1, quiet)] {
        let project = s.project().unwrap();
        let object = *project.components.keys().nth(part).unwrap();
        let anchor = Anchor {
            kind: AnchorKind::Terminal,
            project: project.id,
            scope: project.net_scope(),
            occurrence: Uuid::nil(),
            object,
            terminal: "2".into(),
        };
        apply(&mut s, SET_CLASSES, json!({"target":ClassTarget::Derived { anchor },"classes":[own]}));
    }
    for (classes, expected) in [
        ([Some(noisy), Some(quiet)], 1),
        ([Some(quiet), Some(noisy)], 1),
        ([None, Some(quiet)], 1),
        ([Some(noisy), Some(noisy)], 0),
        ([Some(spare), None], 0),
    ] {
        limits(&mut s, &[limit(classes, "same", 300, 20)]);
        assert_eq!(findings(&s).len(), expected, "{classes:?}");
    }
    let both = [limit([Some(noisy), Some(quiet)], "same", 300, 20), limit([Some(quiet), Some(noisy)], "same", 300, 20)];
    let params = json!({"board":view(&s).target.board,"rules":Values::default(),"parallel_runs":both,"expected_revision":s.revision()});
    assert!(s.apply(SET_RULES, &params).unwrap_err().to_string().contains("different limits"), "the order of the classes does not matter");
    let error = s.apply(net_classes::REMOVE, &json!({"class":spare,"expected_revision":s.revision()})).unwrap_err().to_string();
    assert!(error.contains("parallel run limit"), "{error}");
    apply(&mut s, net_classes::REMOVE, json!({"class":spare,"rebind":noisy}));
    assert_eq!(view(&s).effective_rules().parallel_runs[0].classes, [Some(noisy), None]);
    assert_eq!(findings(&s).len(), 1, "the limit now covers the replacement class");
}

/// The two nets of a differential pair are meant to run together.
#[test]
fn a_differential_pair_is_exempt() {
    let mut s = side_by_side();
    limits(&mut s, &[limit([None, None], "same", 300, 20)]);
    assert_eq!(findings(&s).len(), 1);
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    for symbol in &symbols[..2] {
        apply(&mut s, PROMOTE, json!({"anchor":{"symbol":symbol,"terminal":"2"}}));
    }
    let nets: Vec<_> = s.project().unwrap().net_registry.records.iter().map(|record| record.id).collect();
    assert_eq!(nets.len(), 2);
    apply(&mut s, CREATE_PAIR, json!({"pair":new_pair_id().unwrap(),"name":"USB_D","positive":nets[0],"negative":nets[1]}));
    assert!(findings(&s).is_empty());
}

/// The nets of a pair stay exempt while the schematic has a change that the board has not taken
/// over: a third part joins one of them before Update PCB.
#[test]
fn a_pair_stays_exempt_while_an_update_is_pending() {
    let mut s = side_by_side();
    limits(&mut s, &[limit([None, None], "same", 300, 20)]);
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    for symbol in &symbols[..2] {
        apply(&mut s, PROMOTE, json!({"anchor":{"symbol":symbol,"terminal":"2"}}));
    }
    let nets: Vec<_> = s.project().unwrap().net_registry.records.iter().map(|record| record.id).collect();
    apply(&mut s, CREATE_PAIR, json!({"pair":new_pair_id().unwrap(),"name":"USB_D","positive":nets[0],"negative":nets[1]}));
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":50 * MM,"y_nm":0}));
    let added = s.project().unwrap().symbols.last().unwrap().id();
    apply(&mut s, CONNECT_PINS, json!({"from":{"symbol":symbols[2],"terminal":"1"},"to":{"symbol":added,"terminal":"1"}}));
    assert!(findings(&s).is_empty());
}

/// Two nets that change places between the same two layers add up: 12 mm one way round and
/// 12 mm the other way are one run of 24 mm.
#[test]
fn nets_that_swap_layers_add_up() {
    let mut s = fixture(2);
    let layers = copper_layers(&s);
    let via = |s: &mut Session, x: i64, y: i64| {
        apply(s, ADD_VIA, json!({"at":Point { x_nm: x, y_nm: y },"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    };
    let track = |s: &mut Session, layer: usize, points: [(i64, i64); 2]| {
        let points = points.map(|(x_nm, y_nm)| Point { x_nm, y_nm });
        apply(s, ADD_TRACKS, json!({"layer":layers[layer],"width_nm":WIDTH,"points":points}));
    };
    let row = 10 * MM;
    // The first net: 12 mm on the front, 2 mm aside, then 12 mm on the back.
    route(&mut s, 5, &[(8 * MM, row), (20 * MM, row), (20 * MM, 8 * MM), (26 * MM, 8 * MM)]);
    via(&mut s, 26 * MM, 8 * MM);
    track(&mut s, 1, [(26 * MM, 8 * MM), (26 * MM, row)]);
    track(&mut s, 1, [(26 * MM, row), (38 * MM, row)]);
    // The second net under and then over it.
    route(&mut s, 15, &[]);
    via(&mut s, 8 * MM, 15 * MM);
    track(&mut s, 1, [(8 * MM, 15 * MM), (8 * MM, row)]);
    track(&mut s, 1, [(8 * MM, row), (20 * MM, row)]);
    track(&mut s, 1, [(20 * MM, row), (20 * MM, 13 * MM)]);
    via(&mut s, 20 * MM, 13 * MM);
    track(&mut s, 0, [(20 * MM, 13 * MM), (26 * MM, 13 * MM)]);
    track(&mut s, 0, [(26 * MM, 13 * MM), (26 * MM, row)]);
    track(&mut s, 0, [(26 * MM, row), (38 * MM, row)]);
    limits(&mut s, &[limit([None, None], "neighboring", 100, 20)]);
    let found = findings(&s);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0]["message"].as_str().unwrap().contains("24.000 mm on"), "{}", found[0]["message"]);
}

/// Where tracks of one net lie over each other the length counts once. Here 15 mm and 15 mm
/// cover 20 mm.
#[test]
fn overlapping_tracks_of_a_net_count_once() {
    let mut s = fixture(2);
    route(&mut s, 5, &[(8 * MM, 9_800_000), (23 * MM, 9_800_000)]);
    let layer = copper_layers(&s)[0];
    let points = [(13 * MM, 9_800_000), (28 * MM, 9_800_000)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    apply(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":WIDTH,"points":points}));
    route(&mut s, 15, &[(8 * MM, 10_250_000), (28 * MM, 10_250_000)]);
    limits(&mut s, &[limit([None, None], "same", 300, 19)]);
    let found = findings(&s);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0]["message"].as_str().unwrap().contains("20.000 mm on"), "{}", found[0]["message"]);
    limits(&mut s, &[limit([None, None], "same", 300, 20)]);
    assert!(findings(&s).is_empty());
}

/// The marker is the middle of the whole unbroken run, however many tracks it is drawn with.
#[test]
fn the_marker_is_in_the_middle_of_a_run_of_several_tracks() {
    use super::parallel::path::{Coverage, Path};
    let point = |x: i64, y: i64| Point { x_nm: x * MM, y_nm: y * MM };
    let corners = [point(0, 0), point(12, 0), point(22, 0), point(30, 0)];
    let lines: Vec<_> = corners.windows(2).map(|ends| (0, Path::Line(ends[0], ends[1]), [0., (ends[1].x_nm - ends[0].x_nm) as f64])).collect();
    let (at, length) = Coverage::new(lines.iter().rev().copied()).longest().unwrap();
    assert!((at[0] - 15. * MM as f64).abs() < 1e-3 && at[1].abs() < 1e-3 && (length - 30. * MM as f64).abs() < 1e-3, "{at:?} {length}");

    // Around a corner and through an arc, 10 mm + 5π mm + 10 mm, drawn in mixed directions.
    let arc = arc(point(10, 10), point(10, 0), point(20, 10));
    let quarter = std::f64::consts::FRAC_PI_2 * 10. * MM as f64;
    let bent = [
        (0, Path::Line(point(20, 20), point(20, 10)), [0., 10. * MM as f64]),
        (0, arc, [0., quarter]),
        (0, Path::Line(point(0, 0), point(10, 0)), [0., 10. * MM as f64]),
        // A longer single stretch elsewhere is still shorter than the bent one.
        (0, Path::Line(point(0, 50), point(20, 50)), [0., 20. * MM as f64]),
    ];
    let (at, length) = Coverage::new(bent).longest().unwrap();
    assert!((length - 20. * MM as f64 - quarter).abs() < 1e-2, "{length}");
    let middle = 10. * MM as f64 * std::f64::consts::FRAC_1_SQRT_2;
    assert!((at[0] - 10. * MM as f64 - middle).abs() < 1. && (at[1] - 10. * MM as f64 + middle).abs() < 1., "{at:?}");
}

/// A clockwise arc as a measured path.
fn arc(center: Point, start: Point, end: Point) -> super::parallel::path::Path {
    let arc = super::super::arc::geometry::ArcGeometry::from_stroke(center, start, end, crate::board::arc::Direction::Clockwise, WIDTH);
    super::parallel::path::Path::Arc(arc.unwrap())
}

/// Concentric quarter arcs 0.2 mm apart, edge to edge: the outer one is covered over its whole
/// length, and a gap of exactly 0.2 mm passes.
#[test]
fn concentric_arcs_are_measured_exactly() {
    let at = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let inner = arc(at(0, 0), at(10 * MM, 0), at(0, 10 * MM));
    let outer = arc(at(0, 0), at(10_450_000, 0), at(0, 10_450_000));
    let reach = |gap: i64| (gap + WIDTH) as f64 - 0.01;
    let (stretches, nearest) = outer.facing(&inner, reach(210_000)).unwrap();
    let [[from, to]] = stretches[..] else { panic!("{stretches:?}") };
    assert!((to - from - 16_414_821.6).abs() < 1., "{stretches:?}");
    assert!((nearest - 450_000.).abs() < 1e-3, "{nearest}");
    assert!(outer.facing(&inner, reach(200_000)).is_none() && inner.facing(&outer, reach(200_000)).is_none());
}

/// Two straight tracks at exactly 45° cross, however long they are; any smaller angle counts.
#[test]
fn straight_tracks_just_below_45_degrees_are_measured() {
    use super::parallel::path::Path;
    let at = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let level = Path::Line(at(-MM, 0), at(500 * MM, 0));
    let steep = |y_nm: i64| Path::Line(at(0, 0), at(500 * MM, y_nm));
    for rise in [1, -1] {
        assert!(level.facing(&steep(rise * 500 * MM), MM as f64).is_none());
        for (own, other) in [(&level, &steep(rise * (500 * MM - 1))), (&steep(rise * (500 * MM - 1)), &level)] {
            assert!(own.facing(other, MM as f64).is_some(), "rise {rise}");
        }
    }
}

/// Every kind of path against every other agrees with stepping along it and testing each point.
#[test]
fn facing_stretches_agree_with_stepping_along_the_path() {
    use super::parallel::path::Path;
    let at = |x: f64, y: f64| Point { x_nm: (x * MM as f64) as i64, y_nm: (y * MM as f64) as i64 };
    let paths = [
        Path::Line(at(-12., 1.), at(14., 2.)),
        Path::Line(at(9., 8.), at(-3., -7.)),
        Path::Line(at(4., -11.), at(4., 12.)),
        arc(at(0., 0.), at(8., 0.), at(0., 8.)),
        arc(at(0., 0.), at(0., 8.5), at(8.5, 0.)),
        arc(at(1.5, 0.5), at(-6.5, 0.5), at(1.5, 8.5)),
        arc(at(5., 9.), at(5., 2.), at(12., 9.)),
        arc(at(-9., 0.), at(-9., -1.5), at(-9., 1.5)),
    ];
    let unit = |v: [f64; 2]| [v[0] / v[0].hypot(v[1]), v[1] / v[0].hypot(v[1])];
    // The nearest foot of `point` on `other`, by its definition.
    let foot = |other: &Path, point: [f64; 2]| -> Option<([f64; 2], f64)> {
        let steps = 4_000;
        let size = other.length();
        let near = (0..=steps).map(|step| size * step as f64 / steps as f64).min_by(|a, b| {
            let away = |at: f64| (other.position(at).0[0] - point[0]).hypot(other.position(at).0[1] - point[1]);
            away(*a).total_cmp(&away(*b))
        })?;
        let ((spot, along), step) = (other.position(near), size / steps as f64);
        let offset = [point[0] - spot[0], point[1] - spot[1]];
        let ahead = offset[0] * along[0] + offset[1] * along[1];
        ((near > 0. || ahead >= 0.) && (near < size || ahead <= 0.) && ahead.abs() <= 2. * step)
            .then(|| (along, (offset[0] * along[1] - offset[1] * along[0]).abs()))
    };
    let mut measured = 0;
    for (a, own) in paths.iter().enumerate() {
        for (b, other) in paths.iter().enumerate().filter(|(b, _)| *b != a) {
            for reach in [400_000., 2_500_000.] {
                let count = 800;
                let step = own.length() / count as f64;
                let stepped = (0..count)
                    .filter(|index| {
                        let (point, along) = own.position((*index as f64 + 0.5) * step);
                        foot(other, point).is_some_and(|(across, away)| {
                            let (along, across) = (unit(along), unit(across));
                            away < reach && (along[0] * across[0] + along[1] * across[1]).abs() > std::f64::consts::FRAC_1_SQRT_2
                        })
                    })
                    .count() as f64
                    * step;
                let exact: f64 = own.facing(other, reach).map_or(0., |(stretches, _)| stretches.iter().map(|[from, to]| to - from).sum());
                // Two ends of each of a few stretches may fall within a step.
                assert!((exact - stepped).abs() <= 6. * step + 20_000., "path {a} along {b} within {reach}: {exact} or {stepped}");
                measured += usize::from(exact > 0.);
            }
        }
    }
    assert!(measured > 20, "only {measured} pairs run along each other");
}

/// A board with an arc keeps its limits editable, and rebinding a class changes the limit that
/// names it. Copper rules can change there too.
#[test]
fn limits_can_change_on_a_board_with_arcs() {
    let mut s = side_by_side();
    let board = view(&s).target.board;
    let layer = copper_layers(&s)[0];
    let id = Uuid::from_u128(1372);
    let center = Point { x_nm: 38 * MM, y_nm: 12 * MM };
    let edge = json!({"id":id,"layer":layer,"width_nm":WIDTH,"center":center,
        "start":{"x_nm":38 * MM,"y_nm":10_250_000},"end":{"x_nm":39_750_000,"y_nm":12 * MM},"direction":"clockwise"});
    apply(&mut s, crate::board::arc::SET_ARCS, json!({"board":board,"arcs":[edge]}));
    for name in ["Noisy", "Quiet"] {
        apply(&mut s, net_classes::CREATE, json!({"name":name,"rules":{}}));
    }
    let class =
        |s: &Session, name: &str| s.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).map(|class| class.id);
    let (noisy, quiet) = (class(&s, "Noisy").unwrap(), class(&s, "Quiet").unwrap());
    limits(&mut s, &[limit([Some(noisy), None], "same", 300, 20)]);
    apply(&mut s, net_classes::REMOVE, json!({"class":noisy,"rebind":quiet}));
    assert_eq!(view(&s).effective_rules().parallel_runs[0].classes, [Some(quiet), None]);
    assert_eq!(class(&s, "Noisy"), None);
    assert_eq!(view(&s).arc_tracks().len(), 1);
    let wider = json!({"board":board,"rules":Values { clearance_nm: 180_000, ..Values::default() },"expected_revision":s.revision()});
    s.apply(SET_RULES, &wider).unwrap();
    assert_eq!(view(&s).effective_rules().values.clearance_nm, 180_000);
}

/// Limits are saved under their own board format, kept by commands that do not mention them, and
/// removing them restores the exact bytes.
#[test]
fn limits_round_trip_and_clear() {
    let mut s = side_by_side();
    let board = view(&s).target.board;
    apply(&mut s, SET_RULES, json!({"board":board,"rules":Values::default()}));
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    limits(&mut s, &[limit([None, None], "same", 300, 20)]);
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = saved.keys().find(|path| path.ends_with("/board.json")).unwrap().clone();
    let text = String::from_utf8(saved[&path].clone()).unwrap();
    let header = "\"format\": \"pcbcraft-board/92\"";
    assert!(text.contains(header) && text.contains("\"parallel_runs\":["), "{text}");
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    // Readability takes precedence without losing the format-92 rules.
    let mut readable = (*s.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut readable.board).silkscreen =
        Some(crate::board::silkscreen::Settings { text_readability: crate::board::silkscreen::TextReadability::BottomOrLeft, ..Default::default() });
    let combined = encode_documents(std::sync::Arc::new(readable)).unwrap();
    let combined_board: Value = serde_json::from_slice(&combined[&path]).unwrap();
    assert_eq!(combined_board["format"], "pcbcraft-board/94");
    assert_eq!(combined_board["rules"]["parallel_runs"].as_array().unwrap().len(), 1);
    assert_eq!(encode_documents(decode_documents(&combined).unwrap()).unwrap(), combined);

    let mut relabelled = saved.clone();
    relabelled.insert(path.clone(), text.replacen(header, "\"format\": \"pcbcraft-board/90\"", 1).into_bytes());
    assert!(decode_documents(&relabelled).unwrap_err().contains("parallel run limits require board format pcbcraft-board/92"));

    apply(&mut s, SET_RULES, json!({"board":board,"rules":Values { clearance_nm: 190_000, ..Values::default() }}));
    assert_eq!(view(&s).effective_rules().parallel_runs.len(), 1, "omitted limits are kept");
    let same = limit([None, None], "same", 300, 20);
    let unknown = limit([Some(Uuid::from_u128(7)), None], "same", 300, 20);
    for bad in [json!([same, same]), json!([unknown]), json!([limit([None, None], "same", 0, 20)]), json!([{"gap_nm":1}]), json!({})] {
        let params = json!({"board":board,"rules":Values::default(),"parallel_runs":bad,"expected_revision":s.revision()});
        assert!(s.apply(SET_RULES, &params).is_err(), "{params}");
    }
    let params = json!({"board":board,"rules":null,"parallel_runs":[same],"expected_revision":s.revision()});
    assert!(s.apply(SET_RULES, &params).is_err(), "limits need board defaults");
    apply(&mut s, SET_RULES, json!({"board":board,"rules":Values::default(),"parallel_runs":[]}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);
}

/// Save a preferred track width and one limit on tracks closer than 0.15 mm for over 20 mm.
fn width_limits(s: &mut Session, preferred_nm: i64) {
    let board = view(s).target.board;
    let rules = Values { clearance_nm: 90_000, preferred_track_width_nm: preferred_nm, ..Values::default() };
    apply(s, SET_RULES, json!({"board":board,"rules":rules,"parallel_runs":[limit([None, None], "same", 150, 20)]}));
}

/// The two 30 mm tracks of [`side_by_side`], upper one first.
fn long_tracks(s: &Session) -> [Uuid; 2] {
    let find = |y| view(s).tracks().iter().find(|track| track.start.y_nm == y && track.end.y_nm == y).unwrap().id;
    [find(9_800_000), find(10_250_000)]
}

/// Set the width of one track in place.
fn set_width(s: &mut Session, id: Uuid, width_nm: i64) {
    let mut project = (*s.snapshot().unwrap()).clone();
    let board = std::sync::Arc::make_mut(&mut project.board);
    board.tracks.iter_mut().find(|track| track.id == id).unwrap().width_nm = width_nm;
    s.open_snapshot(std::sync::Arc::new(project));
}

/// Run a retrace; apply when `reviewed` is given, preview otherwise.
fn retrace(s: &mut Session, mut params: Value, reviewed: Option<&Value>) -> Result<Value, CommandError> {
    params["board"] = json!(view(s).target.board);
    params["expected_revision"] = json!(s.revision());
    params["dry_run"] = json!(reviewed.is_none());
    if let Some(reviewed) = reviewed {
        params["reviewed"] = reviewed.clone();
    }
    s.execute(RETRACE_TRACKS, &params).map(|result| result["retrace_tracks"].clone())
}

/// The width of one track now.
fn width(s: &Session, id: Uuid) -> i64 {
    view(s).tracks().iter().find(|track| track.id == id).unwrap().width_nm
}

/// Two tracks 0.2 mm apart may each grow to 0.30 mm before they run closer than a 0.15 mm limit
/// allows, though plain clearance has room for more. Exact retracing leaves both alone; a partial
/// fit stops there, names the other net's track, adds no finding and has nothing left to do.
#[test]
fn retracing_stops_before_a_run_gets_too_long() {
    let mut s = side_by_side();
    width_limits(&mut s, 320_000);
    let ids = long_tracks(&s);
    let before = s.check_design(&json!({})).unwrap()["counts"].clone();
    for (largest_fit, expected) in [(false, WIDTH), (true, 300_000)] {
        let params = json!({"tracks":ids,"largest_fit":largest_fit});
        let shown = retrace(&mut s, params.clone(), None).unwrap();
        for row in shown["segments"].as_array().unwrap() {
            let own = if row["track"] == json!(ids[0]) { 0 } else { 1 };
            assert_eq!(row["new_width_nm"], expected, "{shown}");
            assert_eq!(row["stop"], json!({"reason":"parallel_run","blocker":ids[1 - own]}), "{shown}");
        }
        assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
        assert_eq!(ids.map(|id| width(&s, id)), [expected; 2]);
        assert!(findings(&s).is_empty());
        assert_eq!(s.check_design(&json!({})).unwrap()["counts"], before);
        assert_eq!(retrace(&mut s, params, None).unwrap()["changed"], false);
    }
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(ids.map(|id| width(&s, id)), [WIDTH; 2]);
}

/// Bring pad 1's edge to 0.280 mm above A. The opening reaches to 0.140 mm from
/// its centerline, just beyond the original 0.125 mm radius.
fn mask_above_first_track(s: &mut Session) -> Value {
    use crate::board::pad_process::Process;
    use std::sync::Arc;
    let far = view(s).footprints().find(|f| f.position == Point { x_nm: 45 * MM, y_nm: 15 * MM }).unwrap().id;
    apply(s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":far,"x_nm":20 * MM,"y_nm":9_220_000,"rotation":0}));
    let mut project = s.snapshot().unwrap();
    for definition in Arc::make_mut(&mut Arc::make_mut(&mut project).board).definitions.values_mut() {
        let pad = Arc::make_mut(definition).pads.iter_mut().find(|pad| pad.number == "1").unwrap();
        pad.process = Some(Process { mask_margin_nm: Some(140_000), ..Process::default() });
    }
    s.open_snapshot(project);
    json!({"reason":"solder_mask_bridge","blocker":format!("{far}:1")})
}

/// Both raised minima together leave 0.085 mm instead of 0.090 mm. Neither gets
/// priority until A's mask obstruction rules out even its minimum in isolation.
#[test]
fn retrace_largest_fit_releases_minimum_rival_after_mask_bridge_exclusion() {
    let mut s = side_by_side();
    let [a, b] = long_tracks(&s);
    let board = view(&s).target.board;
    let rules = Values { clearance_nm: 90_000, min_track_width_nm: 365_000, preferred_track_width_nm: 370_000, ..Values::default() };
    apply(&mut s, SET_RULES, json!({"board":board,"rules":rules,"parallel_runs":[]}));
    for ids in [[a, b], [b, a]] {
        let shown = retrace(&mut s, json!({"tracks":ids,"largest_fit":true}), None).unwrap();
        assert_eq!(shown["changes"], json!({}), "{shown}");
        for row in shown["segments"].as_array().unwrap() {
            assert_eq!(row["stop"]["reason"], "clearance", "{shown}");
        }
    }
    let mask = mask_above_first_track(&mut s);
    let mut expected = s.check_design(&json!({})).unwrap()["counts"].clone();
    let errors = expected["track_width"].as_u64().unwrap();
    assert!(errors >= 2, "{expected}");
    expected["track_width"] = json!(errors - 1);
    for ids in [[a, b], [b, a]] {
        let params = json!({"tracks":ids,"largest_fit":true});
        let history = (s.revision(), s.undo.len());
        let shown = retrace(&mut s, params.clone(), None).unwrap();
        let segment = |id: Uuid| shown["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap();
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "{shown}");
        assert_eq!(segment(a)["stop"], mask, "{shown}");
        assert_eq!(segment(a)["new_width_nm"], WIDTH, "{shown}");
        assert_eq!(segment(b)["stop"]["reason"], "last_step", "{shown}");
        assert_eq!(shown["changes"][b.to_string()]["new_width_nm"], 370_000, "{shown}");
        assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
        assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
        assert_eq!([width(&s, a), width(&s, b)], [WIDTH, 370_000]);
        assert_eq!(s.check_design(&json!({})).unwrap()["counts"], expected);
        assert_eq!(retrace(&mut s, params, None).unwrap()["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!([width(&s, a), width(&s, b)], [WIDTH; 2]);
    }
}

/// Branch D touches B at 0.330 mm and needs B to reach 0.370 mm before D can shrink from
/// 0.500 mm to 0.370 mm. Once A's mask bridge removes the joint-minimum rivalry and B grows
/// during ordinary replanning, D's Fixed attachment hold must release in the same apply.
#[test]
fn retrace_largest_fit_releases_dependent_shrink_after_rival_recovery() {
    use crate::board::geometry::Contour;
    let mut s = side_by_side();
    let [a, b] = long_tracks(&s);
    let layer = copper_layers(&s)[0];
    let before_ids: Vec<_> = view(&s).tracks().iter().map(|track| track.id).collect();
    apply(
        &mut s,
        ADD_TRACKS,
        json!({"layer":layer,"width_nm":500_000,"points":[{"x_nm":30 * MM,"y_nm":10_580_000},{"x_nm":30 * MM,"y_nm":12 * MM}]}),
    );
    let d = view(&s).tracks().iter().find(|track| !before_ids.contains(&track.id)).unwrap().id;
    let board = view(&s).target.board;
    let rules = Values { clearance_nm: 90_000, min_track_width_nm: 365_000, preferred_track_width_nm: 370_000, ..Values::default() };
    apply(&mut s, SET_RULES, json!({"board":board,"rules":rules,"parallel_runs":[]}));
    let capsule = |s: &Session, id: Uuid, width_nm: i64| {
        let track = view(s).tracks().iter().find(|track| track.id == id).unwrap();
        Contour::capsule(track.start, track.end, width_nm as f64 / 2.)
    };
    let contact = |s: &Session| capsule(s, b, width(s, b)).touches(&capsule(s, d, width(s, d)));
    assert!(contact(&s));
    assert!(!capsule(&s, b, WIDTH).touches(&capsule(&s, d, 370_000)));
    assert!(capsule(&s, b, 370_000).touches(&capsule(&s, d, 370_000)));
    for ids in [[a, b, d], [d, b, a]] {
        let shown = retrace(&mut s, json!({"tracks":ids,"match_preferred":true,"largest_fit":true}), None).unwrap();
        let segment = |id: Uuid| shown["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap();
        assert_eq!(shown["changes"], json!({}), "{shown}");
        assert_eq!(segment(a)["stop"]["reason"], "clearance", "{shown}");
        assert_eq!(segment(b)["stop"]["reason"], "clearance", "{shown}");
        assert_eq!(segment(d)["stop"], json!({"reason":"attachment","blocker":b}), "{shown}");
    }
    let mask = mask_above_first_track(&mut s);
    let mut expected = s.check_design(&json!({})).unwrap()["counts"].clone();
    let errors = expected["track_width"].as_u64().unwrap();
    assert!(errors >= 2, "{expected}");
    expected["track_width"] = json!(errors - 1);
    for ids in [[a, b, d], [d, b, a]] {
        let params = json!({"tracks":ids,"match_preferred":true,"largest_fit":true});
        let history = (s.revision(), s.undo.len());
        let shown = retrace(&mut s, params.clone(), None).unwrap();
        let segment = |id: Uuid| shown["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap();
        assert_eq!(shown["changes"].as_object().unwrap().len(), 2, "{shown}");
        assert_eq!(segment(a)["stop"], mask, "{shown}");
        assert_eq!(segment(a)["new_width_nm"], WIDTH, "{shown}");
        assert_eq!(segment(b)["stop"]["reason"], "last_step", "{shown}");
        assert_eq!(segment(b)["narrowed"], false, "{shown}");
        assert_eq!(shown["changes"][b.to_string()]["new_width_nm"], 370_000, "{shown}");
        assert_eq!(segment(d)["stop"]["reason"], "last_step", "{shown}");
        assert_eq!(segment(d)["narrowed"], true, "{shown}");
        assert_eq!(shown["changes"][d.to_string()]["new_width_nm"], 370_000, "{shown}");
        assert_eq!(shown["narrowed"], json!([{"track":a,"preferred_nm":370_000,"retrace_width_nm":WIDTH,"stop":mask}]), "{shown}");
        assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
        assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
        assert_eq!([width(&s, a), width(&s, b), width(&s, d)], [WIDTH, 370_000, 370_000]);
        assert!(contact(&s));
        assert_eq!(s.check_design(&json!({})).unwrap()["counts"], expected);
        let repeat = retrace(&mut s, params, None).unwrap();
        assert_eq!(repeat["changed"], false, "{repeat}");
        assert_eq!(repeat["changes"], json!({}), "{repeat}");
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!([width(&s, a), width(&s, b), width(&s, d)], [WIDTH, WIDTH, 500_000]);
        assert!(contact(&s));
    }
}

/// A's mask lets B grow, keeping D attached when it shrinks. Only then does E's
/// raised minimum clear D. With a second such row F, E and F still veto each other.
#[test]
fn retrace_largest_fit_rechecks_minimum_rivals_after_dependent_shrink() {
    use crate::board::{geometry::Contour, track::Track};
    use std::sync::Arc;
    for order in [[1, 2, 3, 4, 5], [5, 4, 3, 2, 1]] {
        let [a, b, d, e, f] = order.map(Uuid::from_u128);
        let mut s = fixture(2);
        route(&mut s, 5, &[(8 * MM, 9_800_000), (38 * MM, 9_800_000)]);
        route(&mut s, 15, &[(8 * MM, 10_250_000), (30 * MM, 10_250_000)]);
        let layer = copper_layers(&s)[0];
        let [upper, lower] = long_tracks(&s);
        let mut project = s.snapshot().unwrap();
        let tracks = &mut Arc::make_mut(&mut Arc::make_mut(&mut project).board).tracks;
        tracks.iter_mut().find(|t| t.id == upper).unwrap().id = a;
        tracks.iter_mut().find(|t| t.id == lower).unwrap().id = b;
        let horizontal = |id, x_nm, y_nm| {
            let start = Point { x_nm, y_nm };
            Track { id, layer, width_nm: WIDTH, start, end: Point { x_nm: 38 * MM, y_nm }, locked: false }
        };
        tracks.push(Track {
            id: d,
            layer,
            width_nm: 500_000,
            start: Point { x_nm: 30_120_000, y_nm: 10_580_000 },
            end: Point { x_nm: 30_120_000, y_nm: 12 * MM },
            locked: false,
        });
        tracks.push(horizontal(e, 30_500_000, 10_250_000));
        tracks.sort_by_key(|t| t.id);
        s.open_snapshot(project);
        let board = view(&s).target.board;
        let rules = Values { clearance_nm: 90_000, min_track_width_nm: 365_000, preferred_track_width_nm: 370_000, ..Values::default() };
        apply(&mut s, SET_RULES, json!({"board":board,"rules":rules,"parallel_runs":[]}));
        let mask = mask_above_first_track(&mut s);
        let mut ids = vec![a, b, d, e];
        for competing in [false, true] {
            if competing {
                let mut project = s.snapshot().unwrap();
                let tracks = &mut Arc::make_mut(&mut Arc::make_mut(&mut project).board).tracks;
                tracks.push(horizontal(f, 30_620_000, 10_700_000));
                tracks.sort_by_key(|t| t.id);
                s.open_snapshot(project);
                ids.push(f);
            }
            ids.sort_unstable();
            let params = json!({"tracks":ids,"match_preferred":true,"largest_fit":true});
            let before = view(&s).tracks().to_vec();
            let history = (s.revision(), s.undo.len());
            let mut expected = s.check_design(&json!({})).unwrap()["counts"].clone();
            let changed = if competing { vec![b, d] } else { vec![b, d, e] };
            let fixed = (changed.len() - 1) as u64; // D shrinks but was already above the minimum.
            expected["track_width"] = json!(expected["track_width"].as_u64().unwrap() - fixed);
            let shown = retrace(&mut s, params.clone(), None).unwrap();
            let segment = |id: Uuid| shown["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap();
            assert_eq!(segment(a)["stop"], mask, "{shown}");
            assert_eq!(segment(a)["new_width_nm"], WIDTH, "{shown}");
            if competing {
                for (own, rival) in [(e, f), (f, e)] {
                    assert_eq!(segment(own)["stop"], json!({"reason":"clearance","blocker":rival}), "{shown}");
                    assert_eq!(segment(own)["new_width_nm"], WIDTH, "{shown}");
                }
            } else {
                assert_eq!(shown["narrowed"], json!([{"track":a,"preferred_nm":370_000,"retrace_width_nm":WIDTH,"stop":mask}]), "{shown}");
            }
            assert_eq!(shown["changes"].as_object().unwrap().len(), changed.len(), "{shown}");
            assert_eq!((s.revision(), s.undo.len()), history);
            assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
            assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
            for id in changed {
                assert_eq!(segment(id)["stop"]["reason"], "last_step", "{shown}");
                assert_eq!(width(&s, id), 370_000, "{shown}");
            }
            let copper = |id| {
                let t = view(&s).tracks().iter().find(|t| t.id == id).unwrap();
                Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.)
            };
            assert!(copper(b).touches(&copper(d)));
            assert_eq!(s.check_design(&json!({})).unwrap()["counts"], expected);
            assert_eq!(retrace(&mut s, params, None).unwrap()["changes"], json!({}));
            s.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(view(&s).tracks(), before);
        }
    }
}

/// E's raised minimum starts clear locally against held D, but breaks the parallel-run limit
/// until B grows and lets D shrink. Keep board-dependent parallel stops eligible when the
/// surviving board changes, while retaining A's independent mask stop and joint symmetry.
#[test]
fn retrace_largest_fit_rechecks_parallel_blocked_minimum_rival_after_dependent_shrink() {
    use crate::board::{geometry::Contour, track::Track};
    use std::sync::Arc;
    for order in [[1, 2, 3, 4], [4, 3, 2, 1]] {
        let [a, b, d, e] = order.map(Uuid::from_u128);
        let [leg1, leg2] = [101, 102].map(Uuid::from_u128);
        let mut s = fixture(2);
        route(&mut s, 5, &[(8 * MM, 9_800_000), (38 * MM, 9_800_000)]);
        route(&mut s, 15, &[(8 * MM, 10_250_000), (30 * MM, 10_250_000)]);
        let layer = copper_layers(&s)[0];
        let [upper, lower] = long_tracks(&s);
        let mut project = s.snapshot().unwrap();
        let tracks = &mut Arc::make_mut(&mut Arc::make_mut(&mut project).board).tracks;
        tracks.iter_mut().find(|t| t.id == upper).unwrap().id = a;
        tracks.iter_mut().find(|t| t.id == lower).unwrap().id = b;
        tracks.push(Track {
            id: d,
            layer,
            width_nm: 500_000,
            start: Point { x_nm: 30_120_000, y_nm: 10_580_000 },
            end: Point { x_nm: 30_120_000, y_nm: 12 * MM },
            locked: false,
        });
        tracks.push(Track {
            id: e,
            layer,
            width_nm: WIDTH,
            start: Point { x_nm: 30_660_000, y_nm: 10_150_000 },
            end: Point { x_nm: 30_660_000, y_nm: 13 * MM },
            locked: false,
        });
        tracks.push(Track {
            id: leg1,
            layer,
            width_nm: WIDTH,
            start: Point { x_nm: 38 * MM, y_nm: 9_800_000 },
            end: Point { x_nm: 38 * MM, y_nm: 13 * MM },
            locked: false,
        });
        tracks.push(Track {
            id: leg2,
            layer,
            width_nm: WIDTH,
            start: Point { x_nm: 38 * MM, y_nm: 13 * MM },
            end: Point { x_nm: 30_660_000, y_nm: 13 * MM },
            locked: false,
        });
        tracks.sort_by_key(|t| t.id);
        s.open_snapshot(project);
        let board = view(&s).target.board;
        let rules = Values { clearance_nm: 90_000, min_track_width_nm: 365_000, preferred_track_width_nm: 370_000, ..Values::default() };
        apply(&mut s, SET_RULES, json!({"board":board,"rules":rules,"parallel_runs":[limit([None, None], "same", 125, 1)]}));
        let params = json!({"tracks":[a, b, d, e],"match_preferred":true,"largest_fit":true});
        let symmetric = retrace(&mut s, params.clone(), None).unwrap();
        let sym_seg = |id: Uuid| symmetric["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap();
        assert_eq!(symmetric["changes"], json!({}), "{symmetric}");
        assert_eq!(sym_seg(a)["stop"], json!({"reason":"clearance","blocker":b}), "{symmetric}");
        assert_eq!(sym_seg(b)["stop"], json!({"reason":"clearance","blocker":a}), "{symmetric}");
        assert_eq!(sym_seg(d)["stop"], json!({"reason":"attachment","blocker":b}), "{symmetric}");
        assert_eq!(sym_seg(e)["stop"], json!({"reason":"parallel_run","blocker":d}), "{symmetric}");

        let mask = mask_above_first_track(&mut s);
        let before = view(&s).tracks().to_vec();
        let history = (s.revision(), s.undo.len());
        let mut expected = s.check_design(&json!({})).unwrap()["counts"].clone();
        expected["track_width"] = json!(expected["track_width"].as_u64().unwrap() - 2);
        let shown = retrace(&mut s, params.clone(), None).unwrap();
        let segment = |id: Uuid| shown["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap();
        assert_eq!(segment(a)["stop"], mask, "{shown}");
        assert_eq!(segment(a)["new_width_nm"], WIDTH, "{shown}");
        assert_eq!(shown["narrowed"], json!([{"track":a,"preferred_nm":370_000,"retrace_width_nm":WIDTH,"stop":mask}]), "{shown}");
        assert_eq!(shown["changes"].as_object().unwrap().len(), 3, "{shown}");
        assert_eq!((s.revision(), s.undo.len()), history);
        assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
        assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
        for id in [b, d, e] {
            assert_eq!(segment(id)["stop"]["reason"], "last_step", "{shown}");
            assert_eq!(width(&s, id), 370_000, "{shown}");
        }
        let copper = |id| {
            let t = view(&s).tracks().iter().find(|t| t.id == id).unwrap();
            Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.)
        };
        assert!(copper(b).touches(&copper(d)));
        assert!(findings(&s).is_empty());
        assert_eq!(s.check_design(&json!({})).unwrap()["counts"], expected);
        assert_eq!(retrace(&mut s, params, None).unwrap()["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(view(&s).tracks(), before);
    }
}

/// When a capped row (either held below minimum or partially widened) still cannot grow during
/// recovery because a grown neighbour now blocks it locally, replace a disappeared board-dependent
/// parallel stop with the current blocker.
#[test]
fn retrace_largest_fit_refreshes_stale_cap_stop_when_recovery_hits_new_blocker() {
    use crate::board::{geometry::Contour, track::Track};
    use std::sync::Arc;
    let cases = [(365_000, 30_457_000, WIDTH, 2, 1_u64), (200_000, 30_425_000, 300_000, 3, 0_u64)];
    for (min_width, e_x, e_width, change_count, width_drop) in cases {
        for order in [[1, 2, 3], [3, 2, 1]] {
            let [b, d, e] = order.map(Uuid::from_u128);
            let [leg1, leg2] = [101, 102].map(Uuid::from_u128);
            let mut s = fixture(2);
            route(&mut s, 5, &[(38 * MM, 5 * MM)]);
            route(&mut s, 15, &[(8 * MM, 10_250_000), (30 * MM, 10_250_000)]);
            let layer = copper_layers(&s)[0];
            let lower = view(&s).tracks().iter().find(|t| t.start.y_nm == 10_250_000 && t.end.y_nm == 10_250_000).unwrap().id;
            let mut project = s.snapshot().unwrap();
            let tracks = &mut Arc::make_mut(&mut Arc::make_mut(&mut project).board).tracks;
            tracks.iter_mut().find(|t| t.id == lower).unwrap().id = b;
            tracks.push(Track {
                id: d,
                layer,
                width_nm: 500_000,
                start: Point { x_nm: 29_900_000, y_nm: 10_619_900 },
                end: Point { x_nm: 29_900_000, y_nm: 12 * MM },
                locked: false,
            });
            tracks.push(Track {
                id: e,
                layer,
                width_nm: WIDTH,
                start: Point { x_nm: e_x, y_nm: 10_250_000 },
                end: Point { x_nm: e_x, y_nm: 12 * MM },
                locked: false,
            });
            tracks.push(Track {
                id: leg1,
                layer,
                width_nm: WIDTH,
                start: Point { x_nm: 38 * MM, y_nm: 5 * MM },
                end: Point { x_nm: 38 * MM, y_nm: 12 * MM },
                locked: false,
            });
            tracks.push(Track {
                id: leg2,
                layer,
                width_nm: WIDTH,
                start: Point { x_nm: 38 * MM, y_nm: 12 * MM },
                end: Point { x_nm: e_x, y_nm: 12 * MM },
                locked: false,
            });
            tracks.sort_by_key(|t| t.id);
            s.open_snapshot(project);
            let board = view(&s).target.board;
            let rules = Values { clearance_nm: 90_000, min_track_width_nm: min_width, preferred_track_width_nm: 370_000, ..Values::default() };
            apply(&mut s, SET_RULES, json!({"board":board,"rules":rules,"parallel_runs":[limit([None, None], "same", 125, 1)]}));
            let params = json!({"tracks":[b, d, e],"match_preferred":true,"largest_fit":true});
            let before = view(&s).tracks().to_vec();
            let history = (s.revision(), s.undo.len());
            let mut expected = s.check_design(&json!({})).unwrap()["counts"].clone();
            if width_drop > 0 {
                expected["track_width"] = json!(expected["track_width"].as_u64().unwrap() - width_drop);
            }
            let shown = retrace(&mut s, params.clone(), None).unwrap();
            let segment = |id: Uuid| shown["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap();
            let clearance = json!({"reason":"clearance","blocker":b});
            assert_eq!(segment(e)["stop"], clearance, "{shown}");
            assert_eq!(segment(e)["new_width_nm"], e_width, "{shown}");
            assert_eq!(shown["narrowed"], json!([{"track":e,"preferred_nm":370_000,"retrace_width_nm":e_width,"stop":clearance}]), "{shown}");
            assert_eq!(shown["changes"].as_object().unwrap().len(), change_count, "{shown}");
            assert_eq!((s.revision(), s.undo.len()), history);
            assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
            assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
            for id in [b, d] {
                assert_eq!(segment(id)["stop"]["reason"], "last_step", "{shown}");
                assert_eq!(width(&s, id), 370_000, "{shown}");
            }
            assert_eq!(width(&s, e), e_width);
            let copper = |id| {
                let t = view(&s).tracks().iter().find(|t| t.id == id).unwrap();
                Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.)
            };
            assert!(copper(b).touches(&copper(d)));
            assert!(findings(&s).is_empty());
            assert_eq!(s.check_design(&json!({})).unwrap()["counts"], expected);
            let repeat = retrace(&mut s, params, None).unwrap();
            assert_eq!(repeat["changes"], json!({}));
            let repeat_e = repeat["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(e)).unwrap();
            assert_eq!(repeat_e["stop"], clearance, "{repeat}");
            s.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(view(&s).tracks(), before);
        }
    }
}

/// In exact Match mode, provisional parallel-run removals while a dependent shrink is held
/// must be jointly reconsidered against pinned accepted widths once surviving widths change:
/// an unopposed track (F) and its mutually dependent contact/clearance cycle (X, Y, Z) reach
/// their targets on the first apply, while a newly locally-blocked track (E) refreshes its
/// stale parallel_run(D) stop to clearance(B).
#[test]
fn exact_match_reconsiders_provisional_parallel_removals_and_refreshes_stale_stop() {
    use crate::board::{geometry::Contour, track::Track};
    use std::sync::Arc;
    for (with_f, cycle) in [(false, false), (true, false), (true, true)] {
        for reverse in [false, true] {
            let [b, d, e, f, x, y, z] = if reverse { [7, 6, 5, 4, 3, 2, 1] } else { [1, 2, 3, 4, 5, 6, 7] }.map(Uuid::from_u128);
            let [leg1, leg2, leg3, leg4] = [101, 102, 103, 104].map(Uuid::from_u128);
            let mut s = fixture(2);
            route(&mut s, 5, &[(38 * MM, 5 * MM)]);
            route(&mut s, 15, &[(8 * MM, 10_250_000), (30 * MM, 10_250_000)]);
            let layer = copper_layers(&s)[0];
            let lower = view(&s).tracks().iter().find(|t| t.start.y_nm == 10_250_000 && t.end.y_nm == 10_250_000).unwrap().id;
            let mut project = s.snapshot().unwrap();
            let tracks = &mut Arc::make_mut(&mut Arc::make_mut(&mut project).board).tracks;
            tracks.iter_mut().find(|t| t.id == lower).unwrap().id = b;
            tracks.push(Track {
                id: d,
                layer,
                width_nm: 500_000,
                start: Point { x_nm: 29_900_000, y_nm: 10_619_900 },
                end: Point { x_nm: 29_900_000, y_nm: 12 * MM },
                locked: false,
            });
            tracks.push(Track {
                id: e,
                layer,
                width_nm: WIDTH,
                start: Point { x_nm: 30_457_000, y_nm: 10_250_000 },
                end: Point { x_nm: 30_457_000, y_nm: 12 * MM },
                locked: false,
            });
            tracks.push(Track {
                id: leg1,
                layer,
                width_nm: WIDTH,
                start: Point { x_nm: 38 * MM, y_nm: 5 * MM },
                end: Point { x_nm: 38 * MM, y_nm: 12 * MM },
                locked: false,
            });
            tracks.push(Track {
                id: leg2,
                layer,
                width_nm: WIDTH,
                start: Point { x_nm: 38 * MM, y_nm: 12 * MM },
                end: Point { x_nm: 30_457_000, y_nm: 12 * MM },
                locked: false,
            });
            if with_f {
                tracks.push(Track {
                    id: leg3,
                    layer,
                    width_nm: WIDTH,
                    start: Point { x_nm: 30_457_000, y_nm: 12 * MM },
                    end: Point { x_nm: 30_457_000, y_nm: 13 * MM },
                    locked: false,
                });
                tracks.push(Track {
                    id: leg4,
                    layer,
                    width_nm: WIDTH,
                    start: Point { x_nm: 30_457_000, y_nm: 13 * MM },
                    end: Point { x_nm: 29_343_000, y_nm: 13 * MM },
                    locked: false,
                });
                tracks.push(Track {
                    id: f,
                    layer,
                    width_nm: WIDTH,
                    start: Point { x_nm: 29_343_000, y_nm: 10_800_000 },
                    end: Point { x_nm: 29_343_000, y_nm: 13 * MM },
                    locked: false,
                });
            }
            if cycle {
                // F needs X to shrink, X needs Y to grow, Y needs Z to shrink, and Z needs F to grow.
                tracks.push(Track {
                    id: x,
                    layer,
                    width_nm: 600_000,
                    start: Point { x_nm: 26 * MM, y_nm: 11_250_000 },
                    end: Point { x_nm: 28_820_000, y_nm: 11_250_000 },
                    locked: false,
                });
                tracks.push(Track {
                    id: y,
                    layer,
                    width_nm: WIDTH,
                    start: Point { x_nm: 26_500_000, y_nm: 11_600_000 },
                    end: Point { x_nm: 26_500_000, y_nm: 13 * MM },
                    locked: false,
                });
                tracks.push(Track {
                    id: z,
                    layer,
                    width_nm: 600_000,
                    start: Point { x_nm: 27_023_000, y_nm: 12_500_000 },
                    end: Point { x_nm: 28_993_000, y_nm: 12_500_000 },
                    locked: false,
                });
            }
            tracks.sort_by_key(|t| t.id);
            s.open_snapshot(project);
            let board = view(&s).target.board;
            let rules = Values { clearance_nm: 90_000, min_track_width_nm: 365_000, preferred_track_width_nm: 370_000, ..Values::default() };
            apply(&mut s, SET_RULES, json!({"board":board,"rules":rules,"parallel_runs":[limit([None, None], "same", 125, 1)]}));
            let mut changed = vec![b, d];
            if with_f {
                changed.push(f);
            }
            if cycle {
                changed.extend([x, y, z]);
            }
            let mut selected = changed.clone();
            selected.push(e);
            let params = json!({"tracks":selected,"match_preferred":true});
            let before = view(&s).tracks().to_vec();
            let history = (s.revision(), s.undo.len());
            let mut expected = s.check_design(&json!({})).unwrap()["counts"].clone();
            let width_drop = 1 + u64::from(with_f) + u64::from(cycle);
            expected["track_width"] = json!(expected["track_width"].as_u64().unwrap() - width_drop);
            let shown = retrace(&mut s, params.clone(), None).unwrap();
            let segment = |id: Uuid| shown["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap();
            let clearance = json!({"reason":"clearance","blocker":b});
            assert_eq!(segment(e)["stop"], clearance, "{shown}");
            assert_eq!(segment(e)["new_width_nm"], WIDTH, "{shown}");
            assert_eq!(shown["narrowed"], json!([]), "{shown}");
            assert_eq!(shown["changes"].as_object().unwrap().len(), changed.len(), "{shown}");
            assert_eq!((s.revision(), s.undo.len()), history);
            assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
            assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
            for id in changed {
                assert_eq!(segment(id)["new_width_nm"], 370_000, "{shown}");
                assert_eq!(segment(id)["stop"]["reason"], "last_step", "{shown}");
                assert_eq!(width(&s, id), 370_000, "{shown}");
            }
            assert_eq!(width(&s, e), WIDTH);
            let copper = |id| {
                let t = view(&s).tracks().iter().find(|t| t.id == id).unwrap();
                Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.)
            };
            assert!(copper(b).touches(&copper(d)));
            if cycle {
                assert!(copper(x).touches(&copper(y)));
                assert!(copper(z).touches(&copper(f)));
            }
            assert!(findings(&s).is_empty());
            assert_eq!(s.check_design(&json!({})).unwrap()["counts"], expected);
            let repeat = retrace(&mut s, params, None).unwrap();
            assert_eq!(repeat["changes"], json!({}));
            let repeat_e = repeat["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(e)).unwrap();
            assert_eq!(repeat_e["stop"], clearance, "{repeat}");
            s.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(view(&s).tracks(), before);
        }
    }
}

/// Either track alone meets the parallel limit. A cannot grow into B's pad opening, so
/// the joint parallel veto must not survive as a stop on B's otherwise legal growth.
#[test]
fn retrace_exact_releases_parallel_rival_after_mask_bridge_exclusion() {
    let mut s = side_by_side();
    width_limits(&mut s, 320_000);
    let [a, b] = long_tracks(&s);
    let mask = mask_above_first_track(&mut s);
    let before = s.check_design(&json!({})).unwrap()["counts"].clone();
    let solo = retrace(&mut s, json!({"tracks":[a]}), None).unwrap();
    assert_eq!(solo["segments"][0]["stop"], mask, "{solo}");
    for ids in [[a, b], [b, a]] {
        let params = json!({"tracks":ids});
        let history = (s.revision(), s.undo.len());
        let shown = retrace(&mut s, params.clone(), None).unwrap();
        let segment = |id: Uuid| shown["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap();
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "{shown}");
        assert_eq!(segment(a)["stop"], mask, "{shown}");
        assert_eq!(segment(b)["stop"]["reason"], "last_step", "{shown}");
        assert_eq!(segment(b)["new_width_nm"], 320_000, "{shown}");
        assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
        assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
        assert_eq!([width(&s, a), width(&s, b)], [WIDTH, 320_000]);
        assert!(findings(&s).is_empty());
        assert_eq!(s.check_design(&json!({})).unwrap()["counts"], before);
        assert_eq!(retrace(&mut s, params, None).unwrap()["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!([width(&s, a), width(&s, b)], [WIDTH; 2]);
    }
}

/// A alone would leave only 0.13 mm, but B alone leaves 0.155 mm. Exact retrace must
/// not turn the common partial-fit allowance into a veto on both proposals.
#[test]
fn retrace_exact_parallel_run_retries_the_feasible_neighbour() {
    for reverse in [false, true] {
        let mut s = side_by_side();
        width_limits(&mut s, 340_000);
        let [a, b] = long_tracks(&s);
        set_width(&mut s, b, 300_000);
        let ids = if reverse { [b, a] } else { [a, b] };
        let params = json!({"tracks":ids});
        let before = s.check_design(&json!({})).unwrap()["counts"].clone();
        let undo = s.undo.len();
        let shown = retrace(&mut s, params.clone(), None).unwrap();
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "{shown}");
        assert_eq!(shown["changes"][b.to_string()]["new_width_nm"], 340_000, "{shown}");
        let segment = |id: Uuid| shown["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap();
        assert_eq!(segment(a)["new_width_nm"], 250_000, "{shown}");
        assert_eq!(segment(a)["stop"], json!({"reason":"parallel_run","blocker":b}), "{shown}");
        assert_eq!(segment(b)["stop"], json!({"reason":"last_step"}), "{shown}");
        assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
        assert_eq!([width(&s, a), width(&s, b)], [250_000, 340_000]);
        assert_eq!(s.undo.len(), undo + 1);
        assert!(findings(&s).is_empty());
        assert_eq!(s.check_design(&json!({})).unwrap()["counts"], before);
        assert_eq!(retrace(&mut s, params, None).unwrap()["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!([width(&s, a), width(&s, b)], [250_000, 300_000]);
    }
}

/// The first 10 mm already count toward the 20 mm limit. Widening that stretch does not
/// extend it. Only the two competing widths on the next 17 mm would make the run too long.
#[test]
fn retrace_exact_parallel_rivals_do_not_block_an_unchanged_run_length() {
    let mut s = fixture(2);
    width_limits(&mut s, 320_000);
    route(&mut s, 5, &[(8 * MM, 9_835_000), (18 * MM, 9_835_000), (18 * MM, 8 * MM), (21 * MM, 8 * MM), (21 * MM, 9_800_000), (38 * MM, 9_800_000)]);
    route(&mut s, 15, &[(8 * MM, 10_250_000), (38 * MM, 10_250_000)]);
    let [second, other] = long_tracks(&s);
    let first = view(&s).tracks().iter().find(|track| track.start.y_nm == 9_835_000 && track.end.y_nm == 9_835_000).unwrap().id;
    set_width(&mut s, first, 300_000);
    for ids in [[first, second, other], [other, second, first]] {
        let params = json!({"tracks":ids});
        let shown = retrace(&mut s, params.clone(), None).unwrap();
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "{shown}");
        assert_eq!(shown["changes"][first.to_string()]["new_width_nm"], 320_000, "{shown}");
        assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
        assert_eq!([first, second, other].map(|id| width(&s, id)), [320_000, WIDTH, WIDTH]);
        assert!(findings(&s).is_empty());
        assert_eq!(retrace(&mut s, params, None).unwrap()["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(width(&s, first), 300_000);
    }
}

/// The first 25 mm are already over the limit. Beyond the detour, a 0.37 mm pitch leaves
/// room for 0.24 mm opposite 0.20 mm before the second stretch joins the same finding.
#[test]
fn retrace_largest_fit_beside_an_existing_parallel_run() {
    let mut s = fixture(2);
    width_limits(&mut s, 300_000);
    route(&mut s, 5, &[(8 * MM, 9_800_000), (33 * MM, 9_800_000), (33 * MM, 8 * MM), (36 * MM, 8 * MM), (36 * MM, 9_880_000), (42 * MM, 9_880_000)]);
    route(&mut s, 15, &[(8 * MM, 10_250_000), (42 * MM, 10_250_000)]);
    let [first, other] = long_tracks(&s);
    let grow = view(&s).tracks().iter().find(|track| track.start.y_nm == 9_880_000 && track.end.y_nm == 9_880_000).unwrap().id;
    set_width(&mut s, first, 440_000);
    set_width(&mut s, other, 200_000);
    set_width(&mut s, grow, 200_000);
    let original = findings(&s);
    assert_eq!(original.len(), 1);
    assert!(original[0]["message"].as_str().unwrap().contains("25.000 mm on"), "{original:?}");
    let exact = retrace(&mut s, json!({"tracks":[grow]}), None).unwrap();
    assert_eq!(exact["changes"], json!({}), "{exact}");
    let params = json!({"tracks":[grow],"largest_fit":true});
    let shown = retrace(&mut s, params.clone(), None).unwrap();
    assert_eq!(shown["segments"][0]["stop"], json!({"reason":"parallel_run","blocker":other}), "{shown}");
    assert_eq!(shown["segments"][0]["new_width_nm"], 240_000, "{shown}");
    assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
    assert_eq!(width(&s, grow), 240_000);
    assert_eq!(findings(&s), original);
    assert_eq!(retrace(&mut s, params, None).unwrap()["changes"], json!({}));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(width(&s, grow), 200_000);
    set_width(&mut s, grow, 240_001);
    assert!(findings(&s)[0]["items"].as_array().unwrap().contains(&json!(grow)));
}

/// The angled leg already contributes 15 µm to the old run. Even one more nm of width adds
/// a measured nm of length, so a repeated fit must not creep past the original width.
#[test]
fn retrace_keeps_an_existing_parallel_run_from_growing_on_repeat() {
    let mut s = fixture(2);
    width_limits(&mut s, 280_000);
    let corner = (36 * MM, 9_909_000);
    let end = (36_800_000, 9_309_000);
    route(&mut s, 5, &[(8 * MM, 9_800_000), (33 * MM, 9_800_000), (33 * MM, 8 * MM), (36 * MM, 8 * MM), corner, end]);
    route(&mut s, 15, &[(8 * MM, 10_250_000), (42 * MM, 10_250_000)]);
    let [first, other] = long_tracks(&s);
    let leg = view(&s).tracks().iter().find(|track| track.start.x_nm == end.0 || track.end.x_nm == end.0).unwrap().id;
    set_width(&mut s, first, 440_000);
    set_width(&mut s, other, 200_000);
    set_width(&mut s, leg, 200_000);
    let original = findings(&s);
    assert_eq!(original.len(), 1);
    assert!(original[0]["items"].as_array().unwrap().contains(&json!(leg)));
    assert_eq!(original[0]["measure"]["value"], 25_015_000);
    let params = json!({"tracks":[leg],"largest_fit":true});
    let revision = s.revision();
    for _ in 0..2 {
        let shown = retrace(&mut s, params.clone(), None).unwrap();
        assert_eq!(shown["segments"][0]["stop"], json!({"reason":"parallel_run","blocker":other}), "{shown}");
        assert_eq!(shown["changes"], json!({}), "{shown}");
        assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
        assert_eq!(width(&s, leg), 200_000);
        assert_eq!(s.revision(), revision);
        assert_eq!(findings(&s), original);
    }
    set_width(&mut s, leg, 200_001);
    assert_eq!(findings(&s)[0]["measure"]["value"], 25_015_001);
}

/// Waiving an existing overlong parallel run does not let recovery grow past the raw parallel
/// limit within waiver slack, nor behave differently between full and reduced reviewed sets.
#[test]
fn retrace_waived_parallel_run_keeps_raw_guard_during_recovery_and_review() {
    let mut s = fixture(2);
    width_limits(&mut s, 280_000);
    let corner = (36 * MM, 9_909_000);
    let end = (36_800_000, 9_309_000);
    route(&mut s, 5, &[(8 * MM, 9_800_000), (33 * MM, 9_800_000), (33 * MM, 8 * MM), (36 * MM, 8 * MM), corner, end]);
    route(&mut s, 15, &[(8 * MM, 10_250_000), (42 * MM, 10_250_000)]);
    let [first, other] = long_tracks(&s);
    let leg = view(&s).tracks().iter().find(|track| track.start.x_nm == end.0 || track.end.x_nm == end.0).unwrap().id;
    let layer = copper_layers(&s)[0];
    let before_free: std::collections::BTreeSet<_> = view(&s).tracks().iter().map(|track| track.id).collect();
    apply(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":200_000,"points":[{"x_nm":10*MM,"y_nm":20*MM},{"x_nm":15*MM,"y_nm":20*MM}]}));
    let free = view(&s).tracks().iter().find(|track| !before_free.contains(&track.id)).unwrap().id;
    set_width(&mut s, first, 440_000);
    set_width(&mut s, other, 200_000);
    set_width(&mut s, leg, 200_000);
    let original = findings(&s);
    assert_eq!(original.len(), 1);
    assert_eq!(original[0]["measure"]["value"], 25_015_000);

    let board = view(&s).target.board;
    apply(&mut s, super::waivers::WAIVE_FINDING, json!({"board":board,"finding":original[0],"reason":"Accepted existing run"}));
    assert!(findings(&s).is_empty());
    let waived_value = |s: &Session| s.check_design(&json!({})).unwrap()["waived"][0]["finding"]["measure"]["value"].as_i64().unwrap();
    assert_eq!(waived_value(&s), 25_015_000);

    // Selecting the angled leg alone keeps it capped at 200_000 across repeated fits.
    let solo = json!({"tracks":[leg],"largest_fit":true});
    let revision = s.revision();
    for _ in 0..2 {
        let shown = retrace(&mut s, solo.clone(), None).unwrap();
        assert_eq!(shown["segments"][0]["new_width_nm"], 200_000, "{shown}");
        assert_eq!(shown["segments"][0]["stop"], json!({"reason":"parallel_run","blocker":other}), "{shown}");
        assert_eq!(shown["changes"], json!({}), "{shown}");
        assert_eq!(retrace(&mut s, solo.clone(), Some(&shown["changes"])).unwrap(), shown);
        assert_eq!(width(&s, leg), 200_000);
        assert_eq!(s.revision(), revision);
        assert_eq!(waived_value(&s), 25_015_000);
    }

    // With an unrelated track selected too, full review and excluding the unrelated track agree:
    // `leg` stays at 200_000 and only `free` grows.
    let both = json!({"tracks":[leg, free],"largest_fit":true});
    let shown = retrace(&mut s, both.clone(), None).unwrap();
    let seg = |report: &Value, id: Uuid| report["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap().clone();
    assert_eq!(seg(&shown, leg)["new_width_nm"], 200_000, "{shown}");
    assert_eq!(seg(&shown, leg)["stop"], json!({"reason":"parallel_run","blocker":other}), "{shown}");
    assert_eq!(seg(&shown, free)["new_width_nm"], 280_000, "{shown}");
    assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["changes"][free.to_string()]["new_width_nm"], 280_000, "{shown}");

    let excluded = retrace(&mut s, both.clone(), Some(&json!({}))).unwrap();
    assert_eq!(excluded["changed"], false, "{excluded}");
    assert_eq!(seg(&excluded, free)["stop"]["reason"], "excluded");
    assert_eq!([width(&s, leg), width(&s, free)], [200_000, 200_000]);
    assert_eq!(s.revision(), revision);

    assert_eq!(retrace(&mut s, both.clone(), Some(&shown["changes"])).unwrap(), shown);
    assert_eq!([width(&s, leg), width(&s, free)], [200_000, 280_000]);
    assert_eq!(waived_value(&s), 25_015_000);
    assert!(findings(&s).is_empty());
    assert_eq!(retrace(&mut s, both, None).unwrap()["changes"], json!({}));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!([width(&s, leg), width(&s, free)], [200_000, 200_000]);

    // Global waiver semantics are unchanged: +1 nm still matches the waiver within 100 nm slack.
    set_width(&mut s, leg, 200_001);
    assert!(findings(&s).is_empty());
    assert_eq!(waived_value(&s), 25_015_001);

    // A separate stretch beside a waived run still keeps its valid capped width rather than failing preview.
    let mut s = fixture(2);
    width_limits(&mut s, 300_000);
    route(&mut s, 5, &[(8 * MM, 9_800_000), (33 * MM, 9_800_000), (33 * MM, 8 * MM), (36 * MM, 8 * MM), (36 * MM, 9_880_000), (42 * MM, 9_880_000)]);
    route(&mut s, 15, &[(8 * MM, 10_250_000), (42 * MM, 10_250_000)]);
    let [first, other] = long_tracks(&s);
    let grow = view(&s).tracks().iter().find(|track| track.start.y_nm == 9_880_000 && track.end.y_nm == 9_880_000).unwrap().id;
    set_width(&mut s, first, 440_000);
    set_width(&mut s, other, 200_000);
    set_width(&mut s, grow, 200_000);
    let original = findings(&s);
    let board = view(&s).target.board;
    apply(&mut s, super::waivers::WAIVE_FINDING, json!({"board":board,"finding":original[0],"reason":"Accepted existing run"}));
    let params = json!({"tracks":[grow],"largest_fit":true});
    let shown = retrace(&mut s, params.clone(), None).unwrap();
    assert_eq!(shown["segments"][0]["new_width_nm"], 240_000, "{shown}");
    assert_eq!(shown["segments"][0]["stop"], json!({"reason":"parallel_run","blocker":other}), "{shown}");
    assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
    assert_eq!(width(&s, grow), 240_000);
    assert!(findings(&s).is_empty());
    assert_eq!(retrace(&mut s, params, None).unwrap()["changes"], json!({}));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(width(&s, grow), 200_000);
}

/// An explicit widening step that would make a run too long is not taken; the preferred width
/// below it still is.
#[test]
fn a_widening_step_stops_before_a_run_gets_too_long() {
    let mut s = side_by_side();
    width_limits(&mut s, 280_000);
    let ids = long_tracks(&s);
    let layer = copper_layers(&s)[0];
    let params = json!({"tracks":ids,"widen":{"steps_nm":{(layer.to_string()):[320_000]}}});
    let shown = retrace(&mut s, params.clone(), None).unwrap();
    for row in shown["segments"].as_array().unwrap() {
        assert_eq!((&row["new_width_nm"], &row["stop"]["reason"]), (&json!(280_000), &json!("parallel_run")), "{shown}");
    }
    retrace(&mut s, params, Some(&shown["changes"])).unwrap();
    assert!(findings(&s).is_empty());
}

/// An optional widening step in largest-fit mode must not displace a neighbour's legal preferred
/// width before discrete steps are evaluated against the safe retraced widths.
#[test]
fn partial_retrace_fits_preferred_widths_before_optional_widening_steps() {
    for reverse in [false, true] {
        let mut s = side_by_side();
        width_limits(&mut s, 300_000);
        let [a, b] = long_tracks(&s);
        set_width(&mut s, a, 250_000);
        set_width(&mut s, b, 200_000);
        assert!(findings(&s).is_empty());
        let layer = copper_layers(&s)[0];
        let order = if reverse { [b, a] } else { [a, b] };
        let params = json!({"tracks":order,"largest_fit":true,"widen":{"steps_nm":{(layer.to_string()):[320_000]}}});
        let shown = retrace(&mut s, params.clone(), None).unwrap();
        for row in shown["segments"].as_array().unwrap() {
            assert_eq!(row["new_width_nm"], 300_000, "{shown}");
            assert_eq!(row["steps_taken_nm"], json!([]), "{shown}");
            assert_eq!(row["stop"]["reason"], "parallel_run", "{shown}");
        }
        assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
        assert_eq!([width(&s, a), width(&s, b)], [300_000, 300_000]);
        assert!(findings(&s).is_empty());
        assert_eq!(retrace(&mut s, params, None).unwrap()["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!([width(&s, a), width(&s, b)], [250_000, 200_000]);
    }
}

/// Many rejected optional widening steps on one track must not exhaust a shared retry budget and
/// discard already-safe preferred widths on other tracks.
#[test]
fn exact_retrace_step_rollbacks_preserve_safe_preferred_widths() {
    let mut s = fixture(2);
    width_limits(&mut s, 300_000);
    route(&mut s, 5, &[(8 * MM, 9_800_000), (38 * MM, 9_800_000), (38 * MM, 8 * MM), (42 * MM, 8 * MM), (42 * MM, 9_790_000), (72 * MM, 9_790_000)]);
    route(
        &mut s,
        15,
        &[(8 * MM, 10_250_000), (38 * MM, 10_250_000), (38 * MM, 12 * MM), (42 * MM, 12 * MM), (42 * MM, 10_250_000), (72 * MM, 10_250_000)],
    );
    let track_at = |s: &Session, x0: i64, y: i64| {
        view(s).tracks().iter().find(|t| t.start.y_nm == y && t.end.y_nm == y && t.start.x_nm.min(t.end.x_nm) == x0).unwrap().id
    };
    let a = track_at(&s, 8 * MM, 9_800_000);
    let c = track_at(&s, 8 * MM, 10_250_000);
    let b = track_at(&s, 42 * MM, 9_790_000);
    let d = track_at(&s, 42 * MM, 10_250_000);
    set_width(&mut s, c, 300_000);
    for id in [a, b, d] {
        set_width(&mut s, id, 250_000);
    }
    assert!(findings(&s).is_empty());

    let layer = copper_layers(&s)[0];
    let steps: Vec<i64> = (0..16).map(|i| 311_000 + 500 * i).collect();
    let params = json!({
        "tracks": [a, b, d],
        "widen": {"steps_nm": {(layer.to_string()): steps}},
    });
    let shown = retrace(&mut s, params.clone(), None).unwrap();
    for id in [a, b, d] {
        let row = shown["segments"].as_array().unwrap().iter().find(|r| r["track"] == json!(id)).unwrap();
        assert_eq!(row["new_width_nm"], 300_000, "{shown}");
        assert_eq!(row["steps_taken_nm"], json!([]), "{shown}");
        assert_eq!(row["stop"]["reason"], "parallel_run", "{shown}");
    }
    assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
    assert_eq!([width(&s, a), width(&s, b), width(&s, d)], [300_000, 300_000, 300_000]);
    assert!(findings(&s).is_empty());
    assert_eq!(retrace(&mut s, params, None).unwrap()["changes"], json!({}));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!([width(&s, a), width(&s, b), width(&s, d)], [250_000, 250_000, 250_000]);
}

/// When a mandatory shrink is blocked by an attachment, a growth that depended on that shrink
/// becomes impossible under the parallel run limit and must not veto a viable local neighbour.
#[test]
fn exact_retrace_rechecks_parallel_viability_after_blocked_shrink() {
    for reverse in [false, true] {
        let mut s = side_by_side();
        width_limits(&mut s, 300_000);
        let [a, c] = long_tracks(&s);
        set_width(&mut s, a, 200_000);
        set_width(&mut s, c, 400_000);
        let layer = copper_layers(&s)[0];
        let add_seg = |s: &mut Session, x: i64, y0: i64, y1: i64| {
            let before: std::collections::BTreeSet<_> = view(s).tracks().iter().map(|t| t.id).collect();
            apply(s, ADD_TRACKS, json!({"layer":layer,"width_nm":200_000,"points":[{"x_nm":x,"y_nm":y0},{"x_nm":x,"y_nm":y1}]}));
            view(s).tracks().iter().find(|t| !before.contains(&t.id)).unwrap().id
        };
        let b = add_seg(&mut s, 15 * MM, 8_440_000, 9_440_000);
        let stub = add_seg(&mut s, 22 * MM, 10_525_000, 11_525_000);
        assert!(findings(&s).is_empty());
        let order = if reverse { [c, b, a] } else { [a, b, c] };
        let params = json!({"tracks":order,"match_preferred":true});
        let shown = retrace(&mut s, params.clone(), None).unwrap();
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "{shown}");
        assert_eq!(shown["changes"][b.to_string()]["new_width_nm"], 300_000, "{shown}");
        let by_id = |id: Uuid| shown["segments"].as_array().unwrap().iter().find(|r| r["track"] == json!(id)).unwrap();
        assert_eq!(by_id(b)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(by_id(a)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(by_id(a)["stop"], json!({"reason":"parallel_run","blocker":c}), "{shown}");
        assert_eq!(by_id(c)["new_width_nm"], 400_000, "{shown}");
        assert_eq!(by_id(c)["stop"], json!({"reason":"attachment","blocker":stub}), "{shown}");
        assert_eq!(retrace(&mut s, params.clone(), Some(&shown["changes"])).unwrap(), shown);
        assert_eq!([width(&s, a), width(&s, b), width(&s, c)], [200_000, 300_000, 400_000]);
        assert!(findings(&s).is_empty());
        assert_eq!(retrace(&mut s, params, None).unwrap()["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!([width(&s, a), width(&s, b), width(&s, c)], [200_000, 200_000, 400_000]);
    }
}

/// Narrowing one track makes room for its neighbour. Leaving the narrowing out of the reviewed
/// changes would bring them too close for too long, so that subset is refused.
#[test]
fn a_reviewed_subset_that_makes_a_run_too_long_is_refused() {
    let mut s = side_by_side();
    let [wide, thin] = long_tracks(&s);
    set_width(&mut s, wide, 400_000);
    set_width(&mut s, thin, 200_000);
    width_limits(&mut s, 300_000);
    assert!(findings(&s).is_empty());
    let params = json!({"tracks":[wide, thin],"match_preferred":true});
    let shown = retrace(&mut s, params.clone(), None).unwrap();
    assert_eq!(shown["changes"].as_object().unwrap().len(), 2, "{shown}");
    let before = s.snapshot().unwrap();
    let subset = json!({(thin.to_string()):shown["changes"][thin.to_string()]});
    let refused = retrace(&mut s, params.clone(), Some(&subset));
    assert!(matches!(&refused, Err(CommandError::InvalidParams(message)) if message.contains("run side by side")), "{refused:?}");
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    retrace(&mut s, params, Some(&shown["changes"])).unwrap();
    assert_eq!([width(&s, wide), width(&s, thin)], [300_000; 2]);
    assert!(findings(&s).is_empty());
}

/// Glossing a detour away would lay 30 mm beside the other net; that is refused without edits.
#[test]
fn glossing_that_makes_a_run_too_long_is_refused() {
    let mut s = fixture(2);
    route(&mut s, 5, &[(8 * MM, 9_800_000), (38 * MM, 9_800_000)]);
    route(
        &mut s,
        15,
        &[(8 * MM, 10_250_000), (12 * MM, 10_250_000), (12 * MM, 13 * MM), (36 * MM, 13 * MM), (36 * MM, 10_250_000), (38 * MM, 10_250_000)],
    );
    let detour: Vec<_> = view(&s)
        .tracks()
        .iter()
        .filter(|track| track.start.y_nm.max(track.end.y_nm) == 13 * MM && track.start.x_nm.min(track.end.x_nm) >= 12 * MM)
        .map(|track| track.id)
        .collect();
    assert_eq!(detour.len(), 3);
    let board = view(&s).target.board;
    let gloss = |s: &mut Session, dry_run: bool| {
        s.execute(GLOSS_TRACKS, &json!({"board":board,"tracks":detour,"strength":"strong","dry_run":dry_run,"expected_revision":s.revision()}))
    };
    assert_eq!(gloss(&mut s, true).unwrap()["gloss_tracks"]["length_after_nm"], 24 * MM);
    limits(&mut s, &[limit([None, None], "same", 300, 20)]);
    assert!(findings(&s).is_empty());
    let before = s.snapshot().unwrap();
    for dry_run in [true, false] {
        let refused = gloss(&mut s, dry_run);
        assert!(matches!(&refused, Err(CommandError::InvalidParams(message)) if message.contains("run side by side")), "{refused:?}");
        assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
}
