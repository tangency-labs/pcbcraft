use super::*;
use crate::board::{
    drc::tests::{outline, outline_square},
    setup::LayerPurpose,
    test_points::SET_TEST_POINT,
    track::tests::{copper_layers, routed_fixture, view},
};
use crate::{ADD_DRAWING, ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP, error_codes::ErrorCode};

const MM: i64 = 1_000_000;

/// A four-layer board with neither an outline nor any footprint.
fn bare() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":s.revision()})).unwrap();
    s
}

fn via(s: &mut Session, x_mm: i64, y_mm: i64, diameter_nm: i64, drill_nm: i64) -> String {
    let at = Point { x_nm: x_mm * MM, y_nm: y_mm * MM };
    s.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":diameter_nm,"via_drill_nm":drill_nm,"expected_revision":s.revision()})).unwrap();
    view(s).vias().iter().find(|via| via.at == at).unwrap().id.to_string()
}

fn track(s: &mut Session, width_nm: i64, from: (i64, i64), to: (i64, i64)) -> String {
    let at = |(x, y): (i64, i64)| Point { x_nm: x * MM, y_nm: y * MM };
    let layer = copper_layers(s)[0];
    s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":width_nm,"points":[at(from),at(to)],"expected_revision":s.revision()})).unwrap();
    view(s).tracks().iter().find(|track| track.start == at(from)).unwrap().id.to_string()
}

/// Run the command, checking that it edits nothing.
fn report(s: &mut Session) -> Value {
    let (before, revision) = (s.snapshot().unwrap(), s.revision());
    let reply = s.execute(STATISTICS, &json!({})).unwrap();
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()), "the report must not edit");
    assert_eq!(reply["revision"], revision);
    reply["statistics"].clone()
}

/// Every figure of a board whose contents are known, with hole counts equal to the drill chart
/// the fabrication export writes.
#[test]
fn a_known_board_gives_exact_figures() {
    let mut s = routed_fixture();
    outline(&mut s);
    via(&mut s, 0, 20, 600_000, 300_000);
    let small = via(&mut s, 5, 20, 450_000, 200_000);
    via(&mut s, 10, 20, 600_000, 300_000);
    let narrow = track(&mut s, 150_000, (0, 30), (10, 30));
    track(&mut s, 400_000, (0, 25), (10, 25));
    s.apply(
        SET_TEST_POINT,
        &json!({"board":view(&s).target.board,"target":{"kind":"via","via":small},"purpose":"fabrication","sides":"top","expected_revision":s.revision()}),
    )
    .unwrap();
    let got = report(&mut s);
    assert_eq!(got["version"], REPORT_VERSION);
    assert_eq!(got["size"]["value"], json!({"width_nm":30 * MM,"height_nm":40 * MM}));
    let area = got["area_nm2"]["value"].as_f64().unwrap();
    assert!((area - 1.2e15).abs() < 1e6, "{area}");
    assert_eq!(got["copper_layers"], 2);
    assert_eq!(
        got["holes"]["value"],
        json!([
            {"plating":"plated","diameter_nm":200_000,"round":1,"slots":0},
            {"plating":"plated","diameter_nm":300_000,"round":2,"slots":0}
        ])
    );
    let chart = view(&s).fabrication().unwrap().drill_chart;
    let listed: Vec<_> = got["holes"]["value"].as_array().unwrap().iter().map(|row| (row["diameter_nm"].clone(), row["round"].clone())).collect();
    assert_eq!(listed, chart.rows.iter().map(|row| (json!(row.diameter_nm), json!(row.count))).collect::<Vec<_>>());
    let counts = &got["counts"];
    assert_eq!(counts["front_parts"], json!({"surface_mount":3,"through_hole":0,"without_pads":0}));
    assert_eq!(counts["back_parts"], json!({"surface_mount":0,"through_hole":0,"without_pads":0}));
    for (field, expected) in [("surface_pads", 6), ("through_pads", 0), ("vias", 3), ("test_points", 1), ("tracks", 2), ("arcs", 0), ("zones", 0)] {
        assert_eq!(counts[field], expected, "{field}");
    }
    let smallest = &got["smallest"];
    assert_eq!(smallest["track_width"]["value"], json!({"value_nm":150_000.,"at":{"x_nm":5 * MM,"y_nm":30 * MM},"items":[narrow]}));
    assert_eq!(smallest["drill"]["value"], json!({"value_nm":200_000.,"at":{"x_nm":5 * MM,"y_nm":20 * MM},"items":[small]}));
    assert_eq!(smallest["annular_ring"]["value"], json!({"value_nm":125_000.,"at":{"x_nm":5 * MM,"y_nm":20 * MM},"items":[small]}));
}

/// The reported clearance is the smallest gap the clearance query sees, whether the pair lies
/// inside the first search radius or far beyond it, and its marker sits between the two.
#[test]
fn the_smallest_clearance_agrees_with_the_clearance_query() {
    let mut s = bare();
    let first = via(&mut s, 0, 0, 600_000, 300_000);
    assert_eq!(report(&mut s)["smallest"]["clearance"], json!({"value":null}), "one object has no clearance");
    let far = via(&mut s, 50, 0, 600_000, 300_000);
    let got = report(&mut s)["smallest"]["clearance"]["value"].clone();
    assert_eq!(got["value_nm"], 49_400_000.);
    assert_eq!(got["at"], json!({"x_nm":25 * MM,"y_nm":0}));
    let names: std::collections::BTreeSet<_> = got["items"].as_array().unwrap().iter().map(|item| item.as_str().unwrap().to_owned()).collect();
    assert_eq!(names, [first, far].into());
    via(&mut s, 1, 0, 600_000, 300_000);
    let got = report(&mut s)["smallest"]["clearance"]["value"].clone();
    assert_eq!(got["value_nm"], 400_000.);
    let target = view(&s).target;
    let at =
        |clearance_nm| s.clearance_query(target, clearance_nm).unwrap().pairs().decisions.into_iter().filter(|pair| pair.clearance_violation).count();
    assert_eq!((at(400_000), at(400_001)), (0, 1), "the query flags the pair exactly above the reported gap");
}

/// Copper that belongs together is not a clearance: a track ending on a via is skipped, and
/// the gap to the next separate copper is reported instead.
#[test]
fn connected_copper_is_not_a_clearance() {
    let mut s = bare();
    via(&mut s, 0, 0, 600_000, 300_000);
    track(&mut s, 200_000, (0, 0), (5, 0));
    assert_eq!(report(&mut s)["smallest"]["clearance"], json!({"value":null}));
    track(&mut s, 200_000, (0, 2), (5, 2));
    assert_eq!(report(&mut s)["smallest"]["clearance"]["value"]["value_nm"], 1_600_000.);
}

/// A missing, open or crossing outline leaves a reason for the area and every other figure.
#[test]
fn an_unusable_outline_leaves_the_other_figures() {
    let mut s = bare();
    via(&mut s, 2, 2, 600_000, 300_000);
    let got = report(&mut s);
    assert_eq!(got["size"], json!({"value":null,"unavailable":"The board has no Board Outline."}));
    assert_eq!(got["area_nm2"], json!({"value":null,"unavailable":"The board has no closed Board Outline."}));
    assert_eq!(got["counts"]["vias"], 1);
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let p = |x: i64, y: i64| Point { x_nm: x * MM, y_nm: y * MM };
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":[p(0,0),p(20,0),p(20,10)],"closed":false,"expected_revision":s.revision()})).unwrap();
    let got = report(&mut s);
    assert_eq!(got["size"]["value"], json!({"width_nm":20 * MM,"height_nm":10 * MM}));
    assert_eq!(got["area_nm2"]["unavailable"], "The board has no closed Board Outline.");
    assert_eq!(got["smallest"]["drill"]["value"]["value_nm"], 300_000.);
}

/// Cut-outs are removed, an island inside a cut-out is added back, and curved outlines are
/// measured along their true arcs whichever way they are drawn.
#[test]
fn area_follows_cut_outs_and_true_arcs() {
    let area = |s: &mut Session| report(s)["area_nm2"]["value"].as_f64().unwrap();
    let close = |got: f64, expected: f64| assert!((got - expected).abs() < 1e-9 * expected, "{got} against {expected}");
    let mut s = bare();
    outline_square(&mut s, 0, 0, 40);
    outline_square(&mut s, 10, 10, 10);
    outline_square(&mut s, 12, 12, 2);
    close(area(&mut s), (1600. - 100. + 4.) * 1e12);
    for (direction, bulge) in [("clockwise", 1.), ("counterclockwise", -1.)] {
        // A 20 mm square whose right side is a half circle of 10 mm radius, outwards or inwards.
        let mut s = bare();
        let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let p = |x: i64, y: i64| Point { x_nm: x * MM, y_nm: y * MM };
        s.apply(
            ADD_DRAWING,
            &json!({"layer":layer,"points":[p(0,0),p(20,0),p(20,20),p(0,20)],"closed":true,
                "arcs":[{"edge":1,"center":p(20,10),"direction":direction}],"expected_revision":s.revision()}),
        )
        .unwrap();
        close(area(&mut s), (400. + bulge * std::f64::consts::PI * 50.) * 1e12);
    }
}

/// An unknown board is refused, and a project without copper still answers.
#[test]
fn unknown_boards_are_refused() {
    let mut s = bare();
    let error = s.execute(STATISTICS, &json!({"board":uuid::Uuid::from_u128(9)})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::NotFound);
    let got = report(&mut s);
    assert_eq!(got["copper_layers"], 4);
    assert_eq!(got["holes"], json!({"value":[]}));
    for field in ["track_width", "drill", "annular_ring", "clearance"] {
        assert_eq!(got["smallest"][field], json!({"value":null}), "{field}");
    }
}

/// Both files carry the revision and the same figures as the reply; CSV keeps one line per row
/// and names the reason for a missing figure.
#[test]
fn files_hold_the_reported_figures() {
    let mut s = bare();
    let id = via(&mut s, 2, 3, 600_000, 300_000);
    let reply = s.execute(STATISTICS, &json!({"format":"json"})).unwrap();
    assert!(reply["file"]["name"].as_str().unwrap().ends_with("-Statistics.json"));
    let saved: Value = serde_json::from_str(reply["file"]["contents"].as_str().unwrap()).unwrap();
    assert_eq!((&saved["revision"], &saved["statistics"]), (&reply["revision"], &reply["statistics"]));
    let reply = s.execute(STATISTICS, &json!({"format":"csv"})).unwrap();
    let csv = reply["file"]["contents"].as_str().unwrap();
    let lines: Vec<_> = csv.lines().collect();
    assert_eq!(lines[0], "Section,Item,Value,Unit,X (mm),Y (mm),Objects,Note");
    assert_eq!(lines[1], format!("Project,Revision,{},,,,,", s.revision()));
    assert!(lines.contains(&"Board,Area,,,,,,The board has no closed Board Outline."), "{csv}");
    assert!(lines.contains(&"Holes,0.300 mm plated holes,1,,,,,"), "{csv}");
    let drill = format!("Smallest,Drill or slot width,0.300000,mm,2.000000,3.000000,{id},");
    assert!(lines.contains(&drill.as_str()), "{csv}");
    let rows = s.board_statistics(view(&s).target).unwrap().rows();
    assert_eq!(lines.len(), rows.len() + 2);
    let keys: std::collections::BTreeSet<_> = rows.iter().map(|row| row.key.as_str()).collect();
    assert_eq!(keys.len(), rows.len(), "row keys are unique");
    assert_eq!(s.execute(STATISTICS, &json!({"format":"pdf"})).unwrap_err().code(), ErrorCode::InvalidParams);
}

/// Parts placed before the board was set up have markers for pads. They are not counted as
/// surface pads or surface-mount parts; the same parts count in full once the setup resolves them.
#[test]
fn unresolved_parts_are_not_counted_as_surface_mount() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbol = s.project().unwrap().symbols()[0].id();
    let place = json!({"symbol":symbol,"definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":0,"y_nm":0,"expected_revision":s.revision()});
    s.apply(crate::PLACE_FOOTPRINT, &place).unwrap();
    let counts = report(&mut s)["counts"].clone();
    assert_eq!([&counts["surface_pads"], &counts["through_pads"]], [0, 0]);
    assert_eq!(counts["front_parts"], json!({"surface_mount":0,"through_hole":0,"without_pads":1}));
    let setup = json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s.revision()});
    s.apply(INITIALIZE_BOARD_SETUP, &setup).unwrap();
    let counts = report(&mut s)["counts"].clone();
    assert_eq!([&counts["surface_pads"], &counts["through_pads"]], [0, 2]);
    assert_eq!(counts["front_parts"], json!({"surface_mount":0,"through_hole":1,"without_pads":0}));
}
