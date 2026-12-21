use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA, ASSIGN_FOOTPRINT, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_PLACEMENT_ORIGIN, SET_TEST_POINT,
    board::{
        arc::{ArcTrack, Direction, SET_ARCS, UNSUPPORTED},
        definition::{Artwork, FootprintDefinition, SilkPath, basic_components},
        drc::{
            short_tests::{Bridge, bridged_split},
            tests::outline_square,
        },
        teardrop::{self, EDIT_TEARDROPS},
        track::tests::{copper_layers, route, view},
        update::INITIALIZE_BASELINE,
    },
    library_graphics::{Fill, Geometry, Graphic},
    persistence::{decode_documents, encode_documents},
};
use std::sync::Arc;

/// Submit fixture edits through the same commands as editor and MCP clients.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

const NET_NAMES: [&str; 5] = ["ONE", "TWO", "THREE", "FOUR", "FIVE"];

/// Five named physical nets, one per resistor, with unmapped-to-net second terminals.
fn five_nets(names: [&str; 5]) -> Session {
    five_nets_with_footprint(names, "resistor-0402")
}

fn five_nets_with_footprint(names: [&str; 5], footprint: &str) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let definition = basic_components(footprint).unwrap();
    for (offset, name) in names.into_iter().enumerate() {
        let x = offset as i64 * 10_000_000;
        apply(&mut session, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
        let project = session.project().unwrap();
        let symbol = project.symbols.last().unwrap();
        let at = project.terminal_position(symbol.terminals()[0]).unwrap();
        let component = format!("component-{}", symbol.component);
        apply(&mut session, crate::net_labels::ADD, json!({"name":name,"style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
        apply(
            &mut session,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"2","2":"1"}}),
        );
        apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":x,"y_nm":2_000_000}));
    }
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));
    session
}

/// Author a named purpose without changing the other mark.
fn mark(session: &mut Session, target: Value, purpose: &str, sides: &str) {
    let board = view(session).target.board;
    apply(session, SET_TEST_POINT, json!({"board":board,"target":target,"purpose":purpose,"sides":sides}));
}

/// Compare the actual PDF paint operations with the exported CSV, not the plotting transform.
#[test]
fn test_point_plot_matches_report_positions_on_both_pages() {
    use crate::schematic_pdf::tests::{kids, objects, text_runs, vector_ink};
    use base64::Engine as _;

    let mut session = five_nets(NET_NAMES);
    let board = view(&session).target.board;
    let ids: Vec<_> = view(&session).footprint_ids().collect();
    for (id, sides) in ids.iter().zip(["both", "top", "top", "top", "bottom"]) {
        mark(&mut session, json!({"kind":"pad","footprint":id,"pad":"2"}), "assembly", sides);
    }
    // The report's origin is the centre of this 50 mm square. The square fills the
    // available page height below the 33 pt heading and between two 36 pt margins.
    outline_square(&mut session, -5, -5, 50);
    apply(&mut session, SET_PLACEMENT_ORIGIN, json!({"board":board,"origin":{"kind":"point","x_nm":20_000_000,"y_nm":20_000_000}}));
    let request = json!({"board":board,"purpose":"assembly"});
    let csv = session.execute(EXPORT_TEST_POINTS, &request).unwrap();
    let rows = csv["test_points"]["files"][0]["contents"].as_str().unwrap();
    let reply = session.execute(EXPORT_TEST_POINT_PLOT, &request).unwrap();
    assert_eq!(session.execute(EXPORT_TEST_POINT_PLOT, &request).unwrap(), reply);
    assert_eq!(reply["points"], json!([4, 2]));
    assert_eq!(reply["sides"], json!(["front", "back"]));
    assert_eq!(reply["file"]["encoding"], "base64");
    assert_eq!(reply["file"]["name"], csv["test_points"]["files"][0]["name"].as_str().unwrap().replace(".csv", ".pdf"));
    let bytes = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    let pdf = objects(&bytes);
    let pages = kids(&pdf);
    assert_eq!(pages.len(), 2);
    for (i, page) in pages.into_iter().enumerate() {
        let (side, direction, count) = if i == 0 { ("top", 1., 4) } else { ("bottom", -1., 2) };
        let text: String = text_runs(&pdf, page).into_iter().map(|(text, _)| text).collect();
        assert!(text.contains(if i == 0 { "Top side" } else { "viewed from below (mirrored)" }));
        let ink = vector_ink(&pdf, page).concat();
        assert_eq!(ink.lines().filter(|&line| line == "S").count(), 1);
        let mut path = Vec::new();
        let mut centers = Vec::new();
        for line in ink.lines() {
            let fields: Vec<_> = line.split_whitespace().collect();
            match fields.as_slice() {
                [x, y, "m" | "l"] => path.push([x.parse::<f64>().unwrap(), y.parse::<f64>().unwrap()]),
                ["S"] => path.clear(),
                ["B"] => {
                    assert_eq!(path.len(), 16);
                    centers.push([0, 1].map(|axis| path.iter().map(|p| p[axis]).sum::<f64>() / 16.));
                    path.clear();
                }
                _ => {}
            }
        }
        assert_eq!(centers.len(), count);
        let scale = (595.28 - 72. - 33.) / 50.;
        let expected: Vec<_> = rows
            .lines()
            .skip(1)
            .filter_map(|row| {
                let cols: Vec<_> = row.split(',').collect();
                (cols[6] == side || cols[6] == "both").then(|| {
                    let x = cols[7].parse::<f64>().unwrap();
                    let y = cols[8].parse::<f64>().unwrap();
                    [841.89 / 2. + direction * x * scale, (595.28 - 33.) / 2. + y * scale]
                })
            })
            .collect();
        assert_eq!(expected.len(), count);
        for ([x, y], [cx, cy]) in expected.into_iter().zip(centers) {
            assert!((x - cx).abs() < 0.00001 && (y - cy).abs() < 0.00001);
        }
    }
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(decode_documents(&encode_documents(session.snapshot().unwrap()).unwrap()).unwrap());
    let before = reader.snapshot().unwrap();
    let revision = reader.revision();
    assert_eq!(reader.execute(EXPORT_TEST_POINT_PLOT, &request).unwrap()["file"], reply["file"]);
    assert_eq!(reader.apply(EXPORT_TEST_POINT_PLOT, &request).unwrap(), revision);
    assert!(Arc::ptr_eq(&before, &reader.snapshot().unwrap()));
}

/// Filter plots by test purpose, omit sides with no marks when no outline exists, and reject invalid requests.
#[test]
fn test_point_plot_filters_purpose_and_omits_empty_sides_without_an_outline() {
    let mut session = five_nets(NET_NAMES);
    let board = view(&session).target.board;
    let id = view(&session).footprint_ids().next().unwrap();
    mark(&mut session, json!({"kind":"pad","footprint":id,"pad":"2"}), "fabrication", "bottom");
    let plot = session.execute(EXPORT_TEST_POINT_PLOT, &json!({"board":board,"purpose":"fabrication"})).unwrap();
    assert_eq!(plot["sides"], json!(["back"]));
    assert_eq!(plot["points"], json!([1]));
    let error = session.execute(EXPORT_TEST_POINT_PLOT, &json!({"board":board,"purpose":"assembly"})).unwrap_err();
    assert!(error.to_string().contains("Mark a test point for assembly"));
    for invalid in [json!({"board":board}), json!({"board":board,"purpose":"unknown"}), json!({"purpose":"assembly"})] {
        assert!(session.execute(EXPORT_TEST_POINT_PLOT, &invalid).is_err());
    }
}

/// Circular-arc outline edges drive both page fitting and outline rendering on top and mirrored
/// bottom pages, while straight edges keep their authored vertices unchanged.
#[test]
fn test_point_plot_preserves_circular_arc_outlines_and_straight_edges() {
    use crate::schematic_pdf::tests::{kids, objects, vector_ink};
    use base64::Engine as _;

    let extract = |bytes: &[u8]| -> Vec<(Vec<[f64; 2]>, Vec<[f64; 2]>)> {
        let pdf = objects(bytes);
        kids(&pdf)
            .into_iter()
            .map(|page| {
                let ink = vector_ink(&pdf, page).concat();
                let mut current = Vec::new();
                let mut outline = Vec::new();
                let mut dots = Vec::new();
                for line in ink.lines() {
                    let fields: Vec<_> = line.split_whitespace().collect();
                    match fields.as_slice() {
                        [x, y, "m" | "l"] => current.push([x.parse::<f64>().unwrap(), y.parse::<f64>().unwrap()]),
                        ["S"] => {
                            assert!(outline.is_empty());
                            outline = std::mem::take(&mut current);
                        }
                        ["B"] => {
                            assert_eq!(current.len(), 16);
                            dots.push([0, 1].map(|axis| current.iter().map(|p| p[axis]).sum::<f64>() / 16.));
                            current.clear();
                        }
                        _ => {}
                    }
                }
                (outline, dots)
            })
            .collect()
    };

    let mut session = five_nets(NET_NAMES);
    let board = view(&session).target.board;
    let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    let r3 = view(&session).footprints().nth(2).unwrap();
    let pad_center = r3.pads.iter().find(|pad| pad.number == "2").unwrap().center;
    let r3_id = r3.id;
    mark(&mut session, json!({"kind":"pad","footprint":r3_id,"pad":"2"}), "assembly", "both");

    let pt = |x_nm: i64, y_nm: i64| json!({"x_nm": x_nm, "y_nm": y_nm});
    // Two-semicircle circle centered at (20, 2) mm with radius 10 mm; endpoints share y = 2 mm.
    apply(
        &mut session,
        crate::ADD_DRAWING,
        json!({
            "layer": outline_layer,
            "points": [pt(10_000_000, 2_000_000), pt(30_000_000, 2_000_000)],
            "arcs": [
                {"edge": 0, "center": pt(20_000_000, 2_000_000), "direction": "clockwise"},
                {"edge": 1, "center": pt(20_000_000, 2_000_000), "direction": "clockwise"},
            ],
            "closed": true,
        }),
    );
    let request = json!({"board": board, "purpose": "assembly"});
    let reply = session.execute(EXPORT_TEST_POINT_PLOT, &request).unwrap();
    let bytes = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    let pages = extract(&bytes);
    assert_eq!(pages.len(), 2);
    let area = [841.89 - 72., 595.28 - 72. - 33.];
    let circle_scale = area[1] / 20_000_000.;
    let [cx, cy] = [841.89 / 2., (595.28 - 33.) / 2.];
    let r_pt = 10_000_000. * circle_scale;
    for (i, (outline, dots)) in pages.into_iter().enumerate() {
        let direction = if i == 0 { 1. } else { -1. };
        assert!(outline.len() > 100, "circle outline should tessellate both semicircles, got {} vertices", outline.len());
        let (mut min_x, mut max_x, mut min_y, mut max_y) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for [vx, vy] in outline {
            assert!(((vx - cx).hypot(vy - cy) - r_pt).abs() < 0.01, "vertex [{vx}, {vy}] off circle");
            min_x = min_x.min(vx);
            max_x = max_x.max(vx);
            min_y = min_y.min(vy);
            max_y = max_y.max(vy);
        }
        assert!((min_x - (cx - r_pt)).abs() < 0.1 && (max_x - (cx + r_pt)).abs() < 0.1);
        assert!((min_y - (cy - r_pt)).abs() < 0.1 && (max_y - (cy + r_pt)).abs() < 0.1);
        assert_eq!(dots.len(), 1);
        let expected_x = cx + direction * (pad_center.x_nm - 20_000_000) as f64 * circle_scale;
        let expected_y = cy + (2_000_000 - pad_center.y_nm) as f64 * circle_scale;
        assert!((dots[0][0] - expected_x).abs() < 0.001 && (dots[0][1] - expected_y).abs() < 0.001);
    }

    // Replace with a 30x20 mm rectangle whose right edge bulges outward by 10 mm to x = 30 mm
    // (total width 40 mm, width-limited on A4 landscape), keeping the three straight edges intact.
    let drawing_id = view(&session).drawings()[0].id;
    apply(
        &mut session,
        crate::SET_DRAWING,
        json!({
            "drawing": drawing_id,
            "points": [pt(-10_000_000, -8_000_000), pt(20_000_000, -8_000_000), pt(20_000_000, 12_000_000), pt(-10_000_000, 12_000_000)],
            "arcs": [{"edge": 1, "center": pt(20_000_000, 2_000_000), "direction": "clockwise"}],
            "closed": true,
        }),
    );
    let reply = session.execute(EXPORT_TEST_POINT_PLOT, &request).unwrap();
    let bytes = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    let pages = extract(&bytes);
    assert_eq!(pages.len(), 2);
    let mixed_scale = area[0] / 40_000_000.;
    let offset_y = 36. + (area[1] - 20_000_000. * mixed_scale) / 2.;
    let map = |x_nm: i64, y_nm: i64, mirrored: bool| {
        let x = if mirrored { 30_000_000. - x_nm as f64 } else { x_nm as f64 + 10_000_000. };
        [36. + x * mixed_scale, offset_y + (12_000_000. - y_nm as f64) * mixed_scale]
    };
    let close = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).abs() < 0.001 && (a[1] - b[1]).abs() < 0.001;
    for (i, (outline, dots)) in pages.into_iter().enumerate() {
        let mirrored = i == 1;
        let n = outline.len();
        assert!(n > 50, "single semicircle edge should be tessellated, got {n} vertices");
        // Straight edges 0 (v0->v1), 2 (v_{n-2}->v_{n-1}), and 3 (closed v_{n-1}->v0) have no extra vertices.
        assert!(close(outline[0], map(-10_000_000, -8_000_000, mirrored)));
        assert!(close(outline[1], map(20_000_000, -8_000_000, mirrored)));
        assert!(close(outline[n - 2], map(20_000_000, 12_000_000, mirrored)));
        assert!(close(outline[n - 1], map(-10_000_000, 12_000_000, mirrored)));
        let peak_x = if mirrored {
            outline.iter().map(|p| p[0]).fold(f64::MAX, f64::min)
        } else {
            outline.iter().map(|p| p[0]).fold(f64::MIN, f64::max)
        };
        assert!((peak_x - map(30_000_000, 2_000_000, mirrored)[0]).abs() < 0.1);
        assert_eq!(dots.len(), 1);
        assert!(close(dots[0], map(pad_center.x_nm, pad_center.y_nm, mirrored)));
    }
}

/// Three assembly points export cleanly as CSV and JSON, including a routed via and a
/// two-sided pad counted once, with no uncovered-net list. Fabrication marks do not appear in assembly output.
#[test]
fn test_point_report_exports_marked_points_and_is_read_only() {
    let mut session = five_nets(NET_NAMES);
    let board = view(&session).target.board;
    let footprints: Vec<_> = view(&session).footprints().collect();
    let ids: Vec<_> = footprints.iter().map(|placement| placement.id.clone()).collect();
    let at = footprints[2].pads.iter().find(|pad| pad.number == "2").unwrap().center;
    let end = Point { x_nm: at.x_nm, y_nm: at.y_nm + 3_000_000 };
    let front = copper_layers(&session)[0];
    route(&mut session, front, &[at, end]).unwrap();
    apply(&mut session, ADD_VIA, json!({"at":end,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let via = view(&session).vias()[0].id;
    let pad = |i: usize| json!({"kind":"pad","footprint":ids[i],"pad":"2"});
    mark(&mut session, pad(0), "assembly", "both");
    mark(&mut session, pad(0), "fabrication", "top");
    mark(&mut session, pad(1), "assembly", "bottom");
    mark(&mut session, pad(3), "fabrication", "top");
    mark(&mut session, json!({"kind":"via","via":via}), "assembly", "bottom");
    apply(&mut session, SET_PLACEMENT_ORIGIN, json!({"board":board,"origin":{"kind":"point","x_nm":20_000_000,"y_nm":2_000_001}}));

    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let request = json!({"board":board,"purpose":"assembly"});
    let output = session.execute(EXPORT_TEST_POINTS, &request).unwrap();
    assert_eq!(output, session.execute(EXPORT_TEST_POINTS, &request).unwrap());
    let report = &output["test_points"];
    assert_eq!(report["findings"].as_array().unwrap().len(), 0);
    let files = report["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    let rows: Vec<_> = files[0]["contents"].as_str().unwrap().split_terminator("\r\n").collect();
    assert_eq!(rows.len(), 4);
    assert_eq!(
        rows[0],
        "net_index,net,kind,object,reference,pad,side,x_mm,y_mm,width_mm,height_mm,under_part,nearest_part_gap_mm,nearest_probe_gap_mm"
    );
    let cols: Vec<_> = rows[1].split(',').collect();
    assert_eq!(&cols[1..7], &["ONE", "pad", ids[0].as_str(), "R1", "2", "both"]);
    assert_eq!(&cols[7..11], &["-19.475000", "0.000001", "0.600000", "0.600000"]);
    assert_eq!(cols[11], "");
    let cols: Vec<_> = rows[2].split(',').collect();
    assert_eq!(&cols[1..7], &["TWO", "pad", ids[1].as_str(), "R2", "2", "bottom"]);
    let cols: Vec<_> = rows[3].split(',').collect();
    assert_eq!(&cols[1..11], &["THREE", "via", &via.to_string(), "", "", "bottom", "0.525000", "-2.999999", "0.600000", "0.600000"]);
    assert_eq!(cols[11], "");
    let json_doc: Value = serde_json::from_str(files[1]["contents"].as_str().unwrap()).unwrap();
    assert_eq!(json_doc["header"]["purpose"], "assembly");
    assert_eq!(json_doc["header"]["units"], "mm");
    assert_eq!(json_doc["header"]["origin"]["at"], json!({"x_nm":20_000_000,"y_nm":2_000_001}));
    assert_eq!(json_doc["header"]["board_revision"], revision);
    assert_eq!(json_doc["header"]["part_outline"], "courtyard");
    assert_eq!(json_doc["header"]["stale"], false);
    assert_eq!(json_doc["test_points"].as_array().unwrap().len(), 3);
    assert!(json_doc.get("nets_without_test_point").is_none());
    assert_eq!(json_doc["findings"].as_array().unwrap().len(), 0);

    let dry = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","dry_run":true})).unwrap();
    assert_eq!(dry["test_points"]["findings"], report["findings"]);
    assert_eq!(dry["test_points"]["header"], report["header"]);
    assert_eq!(dry["test_points"]["files"], json!([{"name":files[0]["name"]},{"name":files[1]["name"]}]));
    let fabrication = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"fabrication"})).unwrap();
    let points = fabrication["test_points"]["files"][0]["contents"].as_str().unwrap();
    assert_eq!(points.lines().count(), 3);
    assert!(points.contains(",ONE,") && points.contains(",FOUR,") && !points.contains(",THREE,"));
    assert_eq!(session.apply(EXPORT_TEST_POINTS, &request).unwrap(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// A read-only session returns the same report as an editing session in both modes and
/// leaves its revision and snapshot unchanged.
#[test]
fn test_point_report_runs_in_read_only_sessions() {
    let mut session = five_nets(NET_NAMES);
    let board = view(&session).target.board;
    let footprint = view(&session).footprint_ids().next().unwrap();
    mark(&mut session, json!({"kind":"pad","footprint":footprint,"pad":"2"}), "assembly", "top");
    let project = session.snapshot().unwrap();
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let revision = reader.revision();
    for dry_run in [false, true] {
        let request = json!({"board":board,"purpose":"assembly","dry_run":dry_run});
        let expected = session.execute(EXPORT_TEST_POINTS, &request).unwrap();
        let actual = reader.execute(EXPORT_TEST_POINTS, &request).unwrap();
        assert_eq!(actual["test_points"]["header"]["board_revision"], revision);
        assert_eq!(expected["test_points"]["header"]["board_revision"], session.revision());
        assert_ne!(actual["test_points"]["header"]["opening"], expected["test_points"]["header"]["opening"]);
        // Even the generated JSON file repeats the live revision and opening; compare the other content.
        let without_revision = |mut report: Value| {
            report["header"].as_object_mut().unwrap().remove("board_revision");
            report["header"].as_object_mut().unwrap().remove("opening");
            if let Some(contents) = report["files"][1]["contents"].as_str() {
                let mut document: Value = serde_json::from_str(contents).unwrap();
                document["header"].as_object_mut().unwrap().remove("board_revision");
                document["header"].as_object_mut().unwrap().remove("opening");
                report["files"][1]["contents"] = json!(document);
            }
            report
        };
        assert_eq!(without_revision(actual["test_points"].clone()), without_revision(expected["test_points"].clone()), "dry_run: {dry_run}");
        assert_eq!(reader.apply(EXPORT_TEST_POINTS, &request).unwrap(), revision);
    }
    assert_eq!(reader.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
}

/// A loose via remains one row with no assigned net, whether it is automatic or explicitly
/// assigned: an assignment makes no copper contact.
#[test]
fn test_point_report_leaves_a_floating_via_unassigned() {
    for explicit in [false, true] {
        let mut session = five_nets(NET_NAMES);
        let board = view(&session).target.board;
        let mut params = json!({"at":{"x_nm":0,"y_nm":20_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000});
        if explicit {
            let registry = session.project().unwrap().inspect_net_registry().unwrap();
            params["target"] = json!({"kind":"derived","anchor":registry["nets"][0]["anchor"]});
        }
        apply(&mut session, ADD_VIA, params);
        let via = &view(&session).vias()[0];
        assert_eq!(via.net_assignment.is_some(), explicit);
        let via = via.id;
        mark(&mut session, json!({"kind":"via","via":via}), "assembly", "top");
        let report = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
        let report = &report["test_points"];
        let files = report["files"].as_array().unwrap();
        assert_eq!(files.len(), 2, "explicit: {explicit}");
        let csv = files[0]["contents"].as_str().unwrap();
        assert_eq!(csv.lines().nth(1).unwrap().split(',').take(3).collect::<Vec<_>>(), ["", "", "via"], "explicit: {explicit}");
        let json_doc: Value = serde_json::from_str(files[1]["contents"].as_str().unwrap()).unwrap();
        assert!(json_doc["test_points"][0]["net"].is_null(), "explicit: {explicit}");
        assert!(json_doc["test_points"][0]["net_index"].is_null(), "explicit: {explicit}");
        assert!(json_doc.get("nets_without_test_point").is_none(), "explicit: {explicit}");
        assert!(report["findings"].as_array().unwrap().is_empty(), "explicit: {explicit}");
    }
}

/// Spreadsheet-oriented CSV escapes formula-like authored names, while exact interchange preserves them.
#[test]
fn test_point_report_escapes_authored_text_in_csv() {
    let mut session = five_nets(["=ONE", "+TWO", "THREE", "FOUR", "FIVE"]);
    let board = view(&session).target.board;
    let footprints: Vec<_> = view(&session).footprint_ids().collect();
    mark(&mut session, json!({"kind":"pad","footprint":footprints[0],"pad":"2"}), "assembly", "top");
    mark(&mut session, json!({"kind":"pad","footprint":footprints[1],"pad":"2"}), "assembly", "top");
    let safe = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
    let raw = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","raw_csv":true})).unwrap();
    let dry = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","raw_csv":true,"dry_run":true})).unwrap();
    let (safe, raw, dry) = (&safe["test_points"], &raw["test_points"], &dry["test_points"]);
    let safe_csv = safe["files"][0]["contents"].as_str().unwrap();
    let raw_csv = raw["files"][0]["contents"].as_str().unwrap();
    for name in ["=ONE", "+TWO"] {
        assert!(safe_csv.contains(&format!(",'{name}")) && !safe_csv.contains(&format!(",{name}")));
        assert!(raw_csv.contains(&format!(",{name}")) && !raw_csv.contains(&format!(",'{name}")));
    }
    let raw_csv_name = &raw["files"][0]["name"];
    let json_name = &raw["files"][1]["name"];
    assert!(raw_csv_name.as_str().unwrap().ends_with("-raw.csv"));
    assert!(json_name.as_str().unwrap().ends_with("-test-points.json"));
    assert_eq!(dry["files"], json!([{"name":raw_csv_name},{"name":json_name}]));
    let safe_json: Value = serde_json::from_str(safe["files"][1]["contents"].as_str().unwrap()).unwrap();
    assert_eq!(safe_json["test_points"][0]["net"], "=ONE");
    assert_eq!(safe_json["test_points"][1]["net"], "+TWO");
    assert_eq!(safe["findings"], raw["findings"]);
    assert_eq!(raw["findings"], dry["findings"]);
}

/// A previously legal route survives an accepted schematic split. Its marked via must not
/// claim either of the resulting accepted nets in full output or a dry run.
#[test]
fn test_point_report_does_not_credit_a_via_on_a_short() {
    let mut session = bridged_split(Bridge::Vias);
    let board = view(&session).target.board;
    let via = view(&session).vias()[0].id;
    mark(&mut session, json!({"kind":"via","via":via}), "assembly", "bottom");
    let full = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
    let dry = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","dry_run":true})).unwrap();
    let full = &full["test_points"];
    let findings = full["findings"].as_array().unwrap();
    assert_eq!(findings, &[json!({"kind":"ambiguous_via_net","object":via})]);
    assert_eq!(dry["test_points"]["findings"], full["findings"]);
    let files = full["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    let points = files[0]["contents"].as_str().unwrap();
    assert_eq!(points.lines().nth(1).unwrap().split(',').take(3).collect::<Vec<_>>(), ["", "", "via"]);
    let json_doc: Value = serde_json::from_str(files[1]["contents"].as_str().unwrap()).unwrap();
    assert!(json_doc["test_points"][0]["net"].is_null());
}

/// An unmapped pad inside an internal jumper takes the jumper's one accepted net, as the board
/// projection does, and so does a marked via whose only pad contact is that pad. Without the
/// jumper, the same pad and via stay unassigned.
#[test]
fn test_point_report_uses_accepted_jumper_membership_for_pads_and_vias() {
    for jumper in [true, false] {
        let original = five_nets(NET_NAMES);
        let board_id = view(&original).target.board;
        let mut snapshot = original.snapshot().unwrap();
        let board = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
        let key = board.footprints()[0].key().unwrap();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        let mut extra = definition.pads[0].clone();
        extra.number = "3".into();
        extra.center.y_nm += 10_000_000;
        definition.pads.push(extra);
        if jumper {
            definition.jumper_groups = vec![crate::board::pad_groups::Group { id: "inside".into(), pads: vec!["2".into(), "3".into()] }];
        }
        let mut session = Session::default();
        session.open_snapshot(snapshot);
        let placement = view(&session).footprints().next().unwrap();
        let at = placement.pads.iter().find(|pad| pad.number == "3").unwrap().center;
        let footprint = placement.id.clone();
        let end = Point { x_nm: at.x_nm, y_nm: at.y_nm + 3_000_000 };
        let front = copper_layers(&session)[0];
        route(&mut session, front, &[at, end]).unwrap();
        apply(&mut session, ADD_VIA, json!({"at":end,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
        let via = view(&session).vias()[0].id;
        mark(&mut session, json!({"kind":"pad","footprint":footprint,"pad":"3"}), "assembly", "top");
        mark(&mut session, json!({"kind":"via","via":via}), "assembly", "top");

        let output = session.execute(EXPORT_TEST_POINTS, &json!({"board":board_id,"purpose":"assembly"})).unwrap();
        let report = &output["test_points"];
        assert!(report["findings"].as_array().unwrap().iter().all(|finding| finding["kind"] != "ambiguous_via_net"), "jumper: {jumper}");
        let csv = report["files"][0]["contents"].as_str().unwrap();
        let rows: Vec<Vec<_>> = csv.lines().skip(1).map(|row| row.split(',').take(6).collect()).collect();
        let (index, net) = if jumper { ("1", "ONE") } else { ("", "") };
        let via = via.to_string();
        assert_eq!(rows, [vec![index, net, "pad", footprint.as_str(), "R1", "3"], vec![index, net, "via", via.as_str(), "", ""]], "jumper: {jumper}");
        let document: Value = serde_json::from_str(report["files"][1]["contents"].as_str().unwrap()).unwrap();
        for row in document["test_points"].as_array().unwrap() {
            assert_eq!(row["net"], if jumper { json!("ONE") } else { Value::Null }, "jumper: {jumper}");
            assert_eq!(row["net_index"], if jumper { json!(1) } else { Value::Null }, "jumper: {jumper}");
        }
    }
}

/// Long project and board names are shortened so every returned name, including the raw CSV,
/// fits one 255-byte path component. Export and dry run return the same names, names that
/// just fit stay whole, and a hash keeps long names distinct past the shortened prefix.
#[test]
fn report_bounds_file_names_for_long_project_and_board_names() {
    let names = |project: &str, board_name: &str| -> Vec<String> {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":project})).unwrap();
        apply(&mut session, crate::board::identity::CREATE_BOARD, json!({"name":board_name}));
        apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
        let board = view(&session).target.board;
        let mut all = Vec::new();
        for raw_csv in [false, true] {
            let request = json!({"board":board,"purpose":"fabrication","raw_csv":raw_csv});
            let full = session.execute(EXPORT_TEST_POINTS, &request).unwrap();
            let listed: Vec<_> =
                full["test_points"]["files"].as_array().unwrap().iter().map(|file| file["name"].as_str().unwrap().to_owned()).collect();
            let mut dry_request = request;
            dry_request["dry_run"] = json!(true);
            let dry = session.execute(EXPORT_TEST_POINTS, &dry_request).unwrap();
            assert_eq!(dry["test_points"]["files"], json!([{"name":listed[0]},{"name":listed[1]}]));
            all.extend(listed);
        }
        all
    };
    let short = names("Probe fixture", "Main");
    let stem = "Probe_fixture-Main-fabrication-test-points";
    assert_eq!(short, [format!("{stem}.csv"), format!("{stem}.json"), format!("{stem}-raw.csv"), format!("{stem}.json")]);

    let (project, board) = ("P".repeat(111), "B".repeat(111));
    let exact = names(&project, &board);
    assert_eq!(exact[2], format!("{project}-{board}-fabrication-test-points-raw.csv"));
    assert_eq!(exact[2].len(), 255);

    let project = "P".repeat(200);
    let long = names(&project, &"B".repeat(200));
    let other = names(&project, &format!("{}C", "B".repeat(199)));
    for name in long.iter().chain(&other) {
        assert!(name.len() <= 255, "{} bytes: {name}", name.len());
    }
    assert_eq!(long[2].len(), 255);
    assert!(long[0].starts_with(&"P".repeat(100)) && long[0].ends_with("-fabrication-test-points.csv"));
    assert!(long[2].ends_with("-fabrication-test-points-raw.csv"));
    assert_eq!(long[0].strip_suffix(".csv"), long[1].strip_suffix(".json"));
    assert_ne!(long[0], other[0]);
    assert_ne!(long[1], other[1]);
}

/// The exact copper-walk budget is accepted; adding one track refuses both report modes only
/// when the selected purpose would need to resolve a via.
#[test]
fn test_point_report_enforces_the_via_workload_limit() {
    let mut session = five_nets(NET_NAMES);
    let board = view(&session).target.board;
    let front = copper_layers(&session)[0];
    let points: Vec<_> = (0..=MAX_VIA_REPORT_OBJECTS - 11).map(|i| Point { x_nm: i as i64 * 200_000, y_nm: 20_000_000 }).collect();
    route(&mut session, front, &points).unwrap();
    let at = *points.last().unwrap();
    apply(&mut session, ADD_VIA, json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let via = view(&session).vias()[0].id;
    mark(&mut session, json!({"kind":"via","via":via}), "assembly", "top");
    let request = json!({"board":board,"purpose":"assembly"});
    session.execute(EXPORT_TEST_POINTS, &request).unwrap();
    let next = Point { x_nm: at.x_nm + 200_000, y_nm: at.y_nm };
    route(&mut session, front, &[at, next]).unwrap();
    for dry_run in [false, true] {
        let error = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","dry_run":dry_run})).unwrap_err();
        assert!(error.to_string().contains("at most 256 copper objects"));
    }
    session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"fabrication"})).unwrap();
}

/// One split pad makes the projected count exceed the physical count by one.
#[test]
fn test_point_report_counts_split_lands_before_the_via_walk() {
    use crate::board::definition::PadShape;
    use crate::board::padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES};

    let mut session = five_nets_with_footprint(NET_NAMES, "header-1x02-254");
    let board = view(&session).target.board;
    let footprint = view(&session).footprint_ids().next().unwrap();
    let mut props = view(&session).pad_properties(&footprint, "1").unwrap().default.clone();
    props.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride {
            layer: CopperSelector::Opposite,
            feature: LayerFeature::Shape {
                land: OffsetLand {
                    geometry: LandGeometry { width_nm: 1_900_000, height_nm: 1_900_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 },
                    offset: Point { x_nm: 0, y_nm: 0 },
                },
            },
        }],
        ..PadStack::default()
    }));
    apply(&mut session, SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":"1","properties":props}));
    assert_eq!(track::lands(view(&session)).len(), 11);
    mark(&mut session, json!({"kind":"pad","footprint":footprint,"pad":"2"}), "fabrication", "top");
    let front = copper_layers(&session)[0];
    let points: Vec<_> = (0..=MAX_VIA_REPORT_OBJECTS - 12).map(|i| Point { x_nm: i as i64 * 200_000, y_nm: 20_000_000 }).collect();
    route(&mut session, front, &points).unwrap();
    let at = *points.last().unwrap();
    apply(&mut session, ADD_VIA, json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let via = view(&session).vias()[0].id;
    mark(&mut session, json!({"kind":"via","via":via}), "assembly", "top");
    for dry_run in [false, true] {
        session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","dry_run":dry_run})).unwrap();
    }
    let next = Point { x_nm: at.x_nm + 200_000, y_nm: at.y_nm };
    route(&mut session, front, &[at, next]).unwrap();
    for dry_run in [false, true] {
        let error = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","dry_run":dry_run})).unwrap_err();
        assert!(error.to_string().contains("at most 256 projected lands"));
        session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"fabrication","dry_run":dry_run})).unwrap();
    }
}

/// Mark one real pad for fabrication and a via only for assembly before adding unsupported copper.
fn marks_for_copper_guard() -> (Session, Uuid, Point) {
    let mut session = five_nets(NET_NAMES);
    let footprint = view(&session).footprint_ids().next().unwrap();
    mark(&mut session, json!({"kind":"pad","footprint":footprint,"pad":"2"}), "fabrication", "top");
    let at = Point { x_nm: 0, y_nm: 20_000_000 };
    apply(&mut session, ADD_VIA, json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000}));
    let via = view(&session).vias()[0].id;
    mark(&mut session, json!({"kind":"via","via":via}), "assembly", "top");
    (session, via, at)
}

/// Only a report that would walk unsupported copper is refused.
fn assert_report_copper_guard(session: &mut Session, unsupported: &str) {
    let board = view(session).target.board;
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    for dry_run in [false, true] {
        let assembly = json!({"board":board,"purpose":"assembly","dry_run":dry_run});
        for error in [session.execute(EXPORT_TEST_POINTS, &assembly).unwrap_err(), session.apply(EXPORT_TEST_POINTS, &assembly).unwrap_err()] {
            assert!(matches!(&error, CommandError::Unavailable(reason) if reason == unsupported), "{error:?}");
        }
        let fabrication = json!({"board":board,"purpose":"fabrication","dry_run":dry_run});
        let output = session.execute(EXPORT_TEST_POINTS, &fabrication).unwrap();
        let report = &output["test_points"];
        assert!(report["findings"].as_array().unwrap().is_empty());
        let files = report["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        if dry_run {
            assert!(files.iter().all(|file| file.get("contents").is_none()));
        } else {
            let points: Vec<_> = files[0]["contents"].as_str().unwrap().lines().collect();
            assert_eq!(points.len(), 2);
            assert_eq!(points[1].split(',').nth(2), Some("pad"));
            let json_doc: Value = serde_json::from_str(files[1]["contents"].as_str().unwrap()).unwrap();
            assert_eq!(json_doc["test_points"].as_array().unwrap().len(), 1);
        }
        assert_eq!(session.apply(EXPORT_TEST_POINTS, &fabrication).unwrap(), revision);
    }
    assert_eq!(session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Marked vias on a board with curved arcs are refused rather than misattributed.
#[test]
fn test_point_report_refuses_marked_vias_on_a_board_with_arcs() {
    let (mut session, via, _) = marks_for_copper_guard();
    let board = view(&session).target.board;
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa11c),
        layer: copper_layers(&session)[0],
        width_nm: 250_000,
        center: Point { x_nm: 0, y_nm: 40_000_000 },
        start: Point { x_nm: 5_000_000, y_nm: 40_000_000 },
        end: Point { x_nm: 0, y_nm: 45_000_000 },
        direction: Direction::Clockwise,
    };
    apply(&mut session, SET_ARCS, json!({"board":board,"arcs":[arc]}));
    assert_report_copper_guard(&mut session, UNSUPPORTED);
    // Marking a via does not walk copper and is supported on boards with arcs.
    mark(&mut session, json!({"kind":"via","via":via}), "fabrication", "top");
}

/// Marked vias on a board with teardrops are refused rather than misattributed.
#[test]
fn test_point_report_refuses_marked_vias_on_a_board_with_teardrops() {
    let (mut session, via, at) = marks_for_copper_guard();
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    let end = Point { x_nm: at.x_nm + 600_000, y_nm: at.y_nm };
    outline_square(&mut session, -5, -5, 50);
    apply(&mut session, ADD_TRACKS, json!({"board":board,"layer":layer,"width_nm":100_000,"points":[at,end]}));
    let track = view(&session).tracks().iter().find(|track| track.start == at || track.end == at).unwrap().id;
    let add = json!({"id":Uuid::from_u128(0x7ea),"via":via,"track":track,"parameters":{"length":{"percent":20},"width_pct":80}});
    apply(&mut session, EDIT_TEARDROPS, json!({"board":board,"edits":{"add":[add],"remove":[]}}));
    assert_eq!(view(&session).teardrops().len(), 1);
    assert_report_copper_guard(&mut session, teardrop::UNSUPPORTED);
    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let edit = json!({"board":board,"purpose":"fabrication","target":{"kind":"via","via":via},"sides":"top","expected_revision":revision});
    assert!(matches!(session.apply(SET_TEST_POINT, &edit), Err(CommandError::Unavailable(reason)) if reason == teardrop::UNSUPPORTED));
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Bad addresses, purposes and unavailable origins never return an apparently successful dry run.
#[test]
fn test_point_report_refuses_unknown_board_purpose_and_unresolved_origin() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = view(&session).target.board;
    let valid = json!({"board":board,"purpose":"assembly","dry_run":true});
    session.execute(EXPORT_TEST_POINTS, &valid).unwrap();
    for (invalid, reason) in [
        (json!({"purpose":"assembly"}), "needs `board`"),
        (json!({"board":Uuid::from_u128(1),"purpose":"assembly"}), "unknown board ID"),
        (json!({"board":board,"purpose":"unknown"}), "must be assembly or fabrication"),
        (json!({"board":board,"purpose":"assembly","dry_run":"true"}), "must be a boolean"),
    ] {
        let error = session.execute(EXPORT_TEST_POINTS, &invalid).unwrap_err();
        assert!(error.to_string().contains(reason), "{invalid}: {error}");
    }
    apply(&mut session, SET_PLACEMENT_ORIGIN, json!({"board":board,"origin":{"kind":"outline_lower_left"}}));
    assert!(session.execute(EXPORT_TEST_POINTS, &valid).unwrap_err().to_string().contains("Board Outline"));
}

/// A board with unreviewed legacy placements must not be reported as having zero accepted nets.
#[test]
fn test_point_report_refuses_an_unknown_legacy_baseline() {
    let mut session = crate::board::ratsnest::tests::fixture();
    let board = view(&session).target.board;
    let request = json!({"board":board,"purpose":"assembly"});
    assert!(session.execute(EXPORT_TEST_POINTS, &request).unwrap_err().to_string().contains("accepted baseline"));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));
    session.execute(EXPORT_TEST_POINTS, &request).unwrap();
}

/// CSV punctuation and signed sub-millimeter positions survive without rounding.
#[test]
fn test_point_report_encodes_quoted_fields_and_exact_mm() {
    let mut row = String::new();
    csv_row(&mut row, &["net,one", "net\"two", "net\nthree", ""]);
    assert_eq!(row, "\"net,one\",\"net\"\"two\",\"net\nthree\",\r\n");
    assert_eq!(mm(-1), "-0.000001");
    assert_eq!(mm(0), "0.000000");
}

/// Place one named component U1 at the origin on the top side with a courtyard and accepted baseline.
fn board_with_u1() -> (Session, Uuid) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let definition = basic_components("resistor-0402").unwrap();
    apply(&mut session, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let symbol = session.project().unwrap().symbols[0].id();
    let component = format!("component-{}", session.project().unwrap().symbols[0].component);
    apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"U1","value":"IC"}));
    apply(
        &mut session,
        ASSIGN_FOOTPRINT,
        json!({"component":component,"library":definition.library,"definition":definition.id,
        "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
    );
    apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));
    let board = view(&session).target.board;
    (session, board)
}

/// A test point inside U1's courtyard fills `under_part=U1` and emits one `probe_under_part`
/// finding; `allow_under_part=true` keeps the column filled and removes the finding.
#[test]
fn report_probe_under_part() {
    let (mut session, board) = board_with_u1();
    apply(&mut session, ADD_VIA, json!({"at":{"x_nm":0,"y_nm":0},"via_diameter_nm":500_000,"via_drill_nm":250_000}));
    let via = view(&session).vias()[0].id;
    mark(&mut session, json!({"kind":"via","via":via}), "assembly", "top");

    let output = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
    let report = &output["test_points"];
    assert_eq!(report["header"]["part_outline"], "courtyard");
    let under_findings: Vec<_> = report["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "probe_under_part").collect();
    assert_eq!(under_findings.len(), 1);
    assert_eq!(under_findings[0]["part"], "U1");
    assert_eq!(under_findings[0]["x_mm"], "0.000000");
    assert_eq!(under_findings[0]["y_mm"], "0.000000");

    let csv_rows: Vec<_> = report["files"][0]["contents"].as_str().unwrap().split_terminator("\r\n").collect();
    let cols: Vec<_> = csv_rows[1].split(',').collect();
    assert_eq!(cols[11], "U1");
    assert_eq!(cols[12], "0.000000");

    let json_doc: Value = serde_json::from_str(report["files"][1]["contents"].as_str().unwrap()).unwrap();
    assert_eq!(json_doc["test_points"][0]["under_part"], "U1");
    assert_eq!(json_doc["test_points"][0]["nearest_part_gap_mm"], "0.000000");

    let allowed = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","allow_under_part":true})).unwrap();
    let allowed_report = &allowed["test_points"];
    assert!(!allowed_report["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "probe_under_part"));
    let allowed_json: Value = serde_json::from_str(allowed_report["files"][1]["contents"].as_str().unwrap()).unwrap();
    assert_eq!(allowed_json["test_points"][0]["under_part"], "U1");
}

/// Edit the pinned definition of the first fixture placement in an independent snapshot.
fn first_definition_mut(board: &mut Board) -> &mut FootprintDefinition {
    let key = board.footprints()[0].key().unwrap();
    Arc::make_mut(board.definitions.get_mut(&key).unwrap())
}

/// Place a single marked probe against a custom outline with no starter graphics remaining.
fn outline_probe(at: Point, side: &str, configure: impl FnOnce(&mut FootprintDefinition)) -> (Session, Uuid) {
    let (original, board) = board_with_u1();
    let mut snapshot = original.snapshot().unwrap();
    let definition = first_definition_mut(Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board));
    definition.graphics.clear();
    definition.artwork.clear();
    definition.silkscreen.clear();
    definition.layer_artwork.clear();
    configure(definition);
    let mut session = Session::default();
    session.open_snapshot(snapshot);
    apply(&mut session, ADD_VIA, json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":250_000}));
    let via = view(&session).vias()[0].id;
    mark(&mut session, json!({"kind":"via","via":via}), "assembly", side);
    (session, board)
}

/// Both probes lie between adjacent rendering vertices, where an inscribed chord overstates clearance.
#[test]
fn circular_courtyard_uses_radial_clearance() {
    for (at, limit, gap, kind) in [
        (Point { x_nm: 10_492_379, y_nm: 343_485 }, 0.5, 498_000, "probe_too_close_to_part"),
        (Point { x_nm: 9_992_647, y_nm: 327_125 }, 0.0, 0, "probe_under_part"),
    ] {
        let (mut session, board) = outline_probe(at, "top", |def| {
            let geometry = Geometry::Circle { center: Point { x_nm: 0, y_nm: 0 }, radius_nm: 10_000_000 };
            def.artwork.push(Artwork::new(GraphicPurpose::Courtyard, Graphic { geometry, stroke_nm: 100_000, fill: Fill::None }));
        });
        let options = ProbeOptions::default().with_min_part_gap_mm(limit).unwrap();
        let access = evaluate_probe_access(view(&session), Purpose::Assembly, Frame::BOARD_ZERO, options).unwrap();
        assert_eq!(access.points[0].nearest_part_gap_nm, Some(gap));
        assert!(access.points[0].is_part_obstructed(&options));
        assert_eq!(access.findings[0]["kind"], kind);
        let output = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","min_part_gap_mm":limit})).unwrap();
        assert_eq!(output["test_points"]["findings"], json!(access.findings));
    }
}

/// Technical shapes contribute alongside physical fabrication art, but mask openings are not bodies.
#[test]
fn technical_fabrication_body_obstructs_only_the_placement_side() {
    use crate::board::user_artwork::{Artwork as LayerArtwork, LocalSide};

    for (side, purpose, blocked) in
        [("top", TechnicalPurpose::Fabrication, true), ("bottom", TechnicalPurpose::Fabrication, false), ("top", TechnicalPurpose::Mask, false)]
    {
        let (mut session, board) = outline_probe(Point { x_nm: 3_000_000, y_nm: 0 }, side, |def| {
            let layer = LayerRef::Technical { purpose, side: LocalSide::Mounting };
            let geometry = Geometry::Rectangle { min: Point { x_nm: -5_000_000, y_nm: -5_000_000 }, max: Point { x_nm: 5_000_000, y_nm: 5_000_000 } };
            def.layer_artwork.push(LayerArtwork::Shape { layer, shape: Graphic { geometry, stroke_nm: 100_000, fill: Fill::None } });
        });
        let access = evaluate_probe_access(view(&session), Purpose::Assembly, Frame::BOARD_ZERO, ProbeOptions::default()).unwrap();
        assert_eq!(access.part_outline, "body");
        assert_eq!(access.points[0].is_under_part(), blocked);
        let output = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
        assert_eq!(output["test_points"]["findings"], json!(access.findings));
        assert_eq!(access.findings.len(), usize::from(blocked));
    }
}

/// Four separated fabrication or clipped silkscreen paths enclose the center of a courtyard-free part.
#[test]
fn report_open_paths_enclose_the_body() {
    for purpose in [GraphicPurpose::Fabrication, GraphicPurpose::Silkscreen] {
        let (original, board) = board_with_u1();
        let mut snapshot = original.snapshot().unwrap();
        let definition = first_definition_mut(Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board));
        definition.graphics.clear();
        definition.silkscreen.clear();
        let from = Point { x_nm: -1_000_000, y_nm: -1_500_000 };
        let to = Point { x_nm: 1_000_000, y_nm: -1_500_000 };
        let corners = [from, to, Point { x_nm: to.x_nm, y_nm: -to.y_nm }, Point { x_nm: from.x_nm, y_nm: -from.y_nm }];
        for (a, b) in corners.into_iter().zip(corners.into_iter().cycle().skip(1)) {
            // Use separately authored open edges, not a path that could be interpreted as closed.
            if purpose == GraphicPurpose::Silkscreen {
                definition.silkscreen.push(SilkPath { points: vec![a, b], closed: false });
            } else {
                definition.artwork.push(Artwork {
                    purpose,
                    graphic: Graphic { geometry: Geometry::Line { from: a, to: b }, stroke_nm: 100_000, fill: Fill::None },
                    height_min_nm: None,
                    height_max_nm: None,
                });
            }
        }
        let mut session = Session::default();
        session.open_snapshot(snapshot);
        apply(&mut session, ADD_VIA, json!({"at":{"x_nm":0,"y_nm":0},"via_diameter_nm":500_000,"via_drill_nm":250_000}));
        let via = view(&session).vias()[0].id;
        mark(&mut session, json!({"kind":"via","via":via}), "assembly", "top");
        let output = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
        let report = &output["test_points"];
        let findings: Vec<_> = report["findings"].as_array().unwrap().iter().filter(|finding| finding["kind"] == "probe_under_part").collect();
        assert_eq!(findings.len(), 1, "{purpose:?}");
        assert_eq!(findings[0]["part"], "U1");
        assert_eq!(findings[0]["part_outline"], "body");
        assert_eq!(report["header"]["part_outline"], "body");
        let json_doc: Value = serde_json::from_str(report["files"][1]["contents"].as_str().unwrap()).unwrap();
        assert_eq!(json_doc["test_points"][0]["under_part"], "U1");
        assert_eq!(json_doc["test_points"][0]["nearest_part_gap_mm"], "0.000000");
    }
}

/// A probe 0.25 mm outside the courtyard triggers a gap finding, not an under-part finding.
#[test]
fn report_probe_too_close_to_part() {
    let (mut session, board) = board_with_u1();
    let part = view(&session).footprints().next().unwrap();
    let edge = part.graphics.iter().filter(|g| g.purpose == GraphicPurpose::Courtyard).flat_map(|g| &g.points).map(|p| p.x_nm).max().unwrap();
    let x = edge + 250_000;
    apply(&mut session, ADD_VIA, json!({"at":{"x_nm":x,"y_nm":0},"via_diameter_nm":500_000,"via_drill_nm":250_000}));
    let via = view(&session).vias()[0].id;
    mark(&mut session, json!({"kind":"via","via":via}), "assembly", "top");
    let output = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
    let report = &output["test_points"];
    let findings: Vec<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|finding| matches!(finding["kind"].as_str(), Some("probe_under_part" | "probe_too_close_to_part")))
        .collect();
    assert_eq!(
        findings,
        vec![&json!({"kind":"probe_too_close_to_part","object":via,"pad":"","part":"U1","part_outline":"courtyard",
        "side":"top","x_mm":mm(x),"y_mm":"0.000000","gap_mm":"0.250000","min_part_gap_mm":"0.500000"})]
    );
    let json_doc: Value = serde_json::from_str(report["files"][1]["contents"].as_str().unwrap()).unwrap();
    assert!(json_doc["test_points"][0]["under_part"].is_null());
    assert_eq!(json_doc["test_points"][0]["nearest_part_gap_mm"], "0.250000");
    let csv = report["files"][0]["contents"].as_str().unwrap();
    assert_eq!(csv.lines().nth(1).unwrap().split(',').nth(12), Some("0.250000"));
}

/// Two probes 0.8 mm apart with spacing 1.27 mm produce one `probes_too_close` finding carrying both positions.
#[test]
fn report_probes_too_close() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let board = view(&session).target.board;
    for x in [0, 800_000] {
        apply(&mut session, ADD_VIA, json!({"at":{"x_nm":x,"y_nm":0},"via_diameter_nm":500_000,"via_drill_nm":250_000}));
    }
    let vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();
    for via in vias {
        mark(&mut session, json!({"kind":"via","via":via}), "assembly", "top");
    }

    let output = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","min_probe_spacing_mm":1.27})).unwrap();
    let findings: Vec<_> = output["test_points"]["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "probes_too_close").collect();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["distance_mm"], "0.800000");
    assert!(findings[0]["first"]["x_mm"].is_string() && findings[0]["second"]["x_mm"].is_string());
    let xs: BTreeSet<&str> = [findings[0]["first"]["x_mm"].as_str().unwrap(), findings[0]["second"]["x_mm"].as_str().unwrap()].into_iter().collect();
    assert_eq!(xs, BTreeSet::from(["0.000000", "0.800000"]));
    let json_doc: Value = serde_json::from_str(output["test_points"]["files"][1]["contents"].as_str().unwrap()).unwrap();
    assert_eq!(json_doc["test_points"][0]["nearest_probe_gap_mm"], "0.800000");
    assert_eq!(json_doc["test_points"][1]["nearest_probe_gap_mm"], "0.800000");
}

/// Twelve probes inside one 10 mm x 10 mm (1 cm^2) cell with limit 10 per cm^2 (10 per cell) emit one finding with count 12.
#[test]
fn report_density_exceeded() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let board = view(&session).target.board;
    for row in 0..3 {
        for col in 0..4 {
            let x = 1_000_000 + col * 2_000_000;
            let y = 1_000_000 + row * 2_000_000;
            apply(&mut session, ADD_VIA, json!({"at":{"x_nm":x,"y_nm":y},"via_diameter_nm":500_000,"via_drill_nm":250_000}));
        }
    }
    let vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();
    for via in vias {
        mark(&mut session, json!({"kind":"via","via":via}), "assembly", "top");
    }

    // Board Y grows downward while the output frame is Y-up, so positive board Y under BoardZero
    // maps to negative output Y in [-10, 0) mm and buckets at cell_origin (0, -10) mm.
    let output =
        session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","max_probes_per_cm2":10.0,"density_cell_mm":10.0})).unwrap();
    let findings: Vec<_> = output["test_points"]["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "density_exceeded").collect();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["count"], 12);
    assert_eq!(findings[0]["limit"], 10.0);
    assert_eq!(findings[0]["cell_origin"]["x_mm"], "0.000000");
    assert_eq!(findings[0]["cell_origin"]["y_mm"], "-10.000000");

    // Moving the placement origin below the vias flips output Y positive into [0, 10) mm,
    // bucketing the same 12 probes at cell_origin (0, 0) mm.
    apply(&mut session, SET_PLACEMENT_ORIGIN, json!({"board":board,"origin":{"kind":"point","x_nm":0,"y_nm":10_000_000}}));
    let shifted =
        session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","max_probes_per_cm2":10.0,"density_cell_mm":10.0})).unwrap();
    let findings: Vec<_> = shifted["test_points"]["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "density_exceeded").collect();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["count"], 12);
    assert_eq!(findings[0]["cell_origin"]["x_mm"], "0.000000");
    assert_eq!(findings[0]["cell_origin"]["y_mm"], "0.000000");
}

/// Both the exposed width and the density limit use the one-nanometre minimum bucket.
#[test]
fn report_density_limit_uses_the_effective_cell_size() {
    let (mut session, board) = board_with_u1();
    let footprint = view(&session).footprint_ids().next().unwrap();
    mark(&mut session, json!({"kind":"pad","footprint":footprint,"pad":"1"}), "assembly", "top");
    let output =
        session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","density_cell_mm":1e-9,"max_probes_per_cm2":1e6})).unwrap();
    let report = &output["test_points"];
    let finding = report["findings"].as_array().unwrap().iter().find(|f| f["kind"] == "density_exceeded").unwrap();
    assert_eq!(finding["cell_mm"], "0.000001");
    assert_eq!(report["header"]["parameters"]["density_cell_mm"], 1e-6);
    assert_eq!(finding["count"], 1);
    assert!((finding["limit"].as_f64().unwrap() - 1e-8).abs() < 1e-20);
}

/// Reject negative clearances and zero or negative density inputs in both report modes.
#[test]
fn report_rejects_invalid_probe_thresholds() {
    let (mut session, board) = board_with_u1();
    for dry_run in [false, true] {
        for (field, number) in [
            ("min_probe_spacing_mm", -0.1),
            ("min_part_gap_mm", -0.1),
            ("max_probes_per_cm2", 0.0),
            ("max_probes_per_cm2", -0.1),
            ("density_cell_mm", 0.0),
            ("density_cell_mm", -0.1),
        ] {
            let mut request = json!({"board":board,"purpose":"assembly","dry_run":dry_run});
            request[field] = json!(number);
            assert!(
                matches!(session.execute(EXPORT_TEST_POINTS, &request), Err(CommandError::InvalidParams(reason)) if reason.contains(field)),
                "{field}={number}; dry_run={dry_run}"
            );
        }
    }
    session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","min_probe_spacing_mm":0,"min_part_gap_mm":0})).unwrap();
}

/// A probe on the bottom side under a top-side part produces no under-part or part-gap finding.
#[test]
fn report_side_separated() {
    let (mut session, board) = board_with_u1();
    apply(&mut session, ADD_VIA, json!({"at":{"x_nm":0,"y_nm":0},"via_diameter_nm":500_000,"via_drill_nm":250_000}));
    let via = view(&session).vias()[0].id;
    mark(&mut session, json!({"kind":"via","via":via}), "assembly", "bottom");

    let output = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
    let findings = output["test_points"]["findings"].as_array().unwrap();
    assert!(!findings.iter().any(|f| matches!(f["kind"].as_str(), Some("probe_under_part" | "probe_too_close_to_part"))));
    let json_doc: Value = serde_json::from_str(output["test_points"]["files"][1]["contents"].as_str().unwrap()).unwrap();
    assert!(json_doc["test_points"][0]["under_part"].is_null());
    assert!(json_doc["test_points"][0]["nearest_part_gap_mm"].is_null());
}

/// A report whose recorded revision is lower than the board's current revision is marked `stale: true`.
#[test]
fn report_stale_after_edit() {
    let (mut session, board) = board_with_u1();
    apply(&mut session, ADD_VIA, json!({"at":{"x_nm":5_000_000,"y_nm":0},"via_diameter_nm":500_000,"via_drill_nm":250_000}));
    let via = view(&session).vias()[0].id;
    mark(&mut session, json!({"kind":"via","via":via}), "assembly", "top");

    let mut output = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
    let mut inner = output["test_points"].clone();
    let mut json_doc: Value = serde_json::from_str(inner["files"][1]["contents"].as_str().unwrap()).unwrap();
    assert_eq!(json_doc["header"]["board_revision"], session.revision());
    for report in [&mut json_doc, &mut inner, &mut output] {
        assert!(!session.check_test_point_report_staleness(Some(&board.to_string()), report).unwrap());
        assert_eq!(report_header(report).unwrap()["stale"], false);
    }

    apply(&mut session, ADD_VIA, json!({"at":{"x_nm":10_000_000,"y_nm":0},"via_diameter_nm":500_000,"via_drill_nm":250_000}));
    for report in [&mut json_doc, &mut inner, &mut output] {
        assert!(session.check_test_point_report_staleness(Some(&board.to_string()), report).unwrap());
        assert_eq!(report_header(report).unwrap()["stale"], true);
    }
}

/// Malformed standalone and wrapped reports fail closed without modifying the payload.
#[test]
fn report_staleness_rejects_malformed_input() {
    let (session, board) = board_with_u1();
    for mut report in [
        json!(null),
        json!({}),
        json!({"header":[]}),
        json!({"test_points":{"header":false}}),
        json!({"header":{"board_revision": "current"}}),
        json!({"test_points":{"header":{"board_revision": 0, "board_digest": "bad"}}}),
        json!({"header":{"board_revision": 0, "board_digest": "0".repeat(64)}}),
        json!({"header":{"board_revision": 0, "board_digest": "0".repeat(64), "opening": "current"}}),
    ] {
        let before = report.clone();
        assert!(matches!(session.check_test_point_report_staleness(Some(&board.to_string()), &mut report), Err(CommandError::InvalidParams(_))));
        assert_eq!(report, before);
    }
}

/// Revision advances stale a report only within the opening that exported it. Reopening the
/// unchanged board in the same session keeps an earlier report fresh, while edits that restore
/// the same board inputs in the current opening still stale its own report.
#[test]
fn report_revision_staleness_is_limited_to_the_exporting_opening() {
    let (mut session, board) = board_with_u1();
    let board = board.to_string();
    let request = json!({"board":board,"purpose":"assembly"});
    let set_origin = |session: &mut Session, x_nm: i64| {
        apply(session, SET_PLACEMENT_ORIGIN, json!({"board":board,"origin":{"kind":"point","x_nm":x_nm,"y_nm":0}}));
    };
    set_origin(&mut session, 1_000_000);
    let mut earlier = session.execute(EXPORT_TEST_POINTS, &request).unwrap();
    let opening = |report: &Value| report["test_points"]["header"]["opening"].as_str().unwrap().to_owned();
    assert_eq!(opening(&earlier).len(), 64);
    assert_eq!(opening(&earlier), opening(&session.execute(EXPORT_TEST_POINTS, &request).unwrap()));

    let snapshot = session.snapshot().unwrap();
    session.open_snapshot(snapshot);
    assert!(session.revision() > earlier["test_points"]["header"]["board_revision"].as_u64().unwrap());
    assert!(!session.check_test_point_report_staleness(Some(&board), &mut earlier).unwrap());
    assert_eq!(earlier["test_points"]["header"]["stale"], false);

    let mut current = session.execute(EXPORT_TEST_POINTS, &request).unwrap();
    assert_ne!(opening(&current), opening(&earlier));
    set_origin(&mut session, 2_000_000);
    set_origin(&mut session, 1_000_000);
    let again = session.execute(EXPORT_TEST_POINTS, &request).unwrap();
    assert_eq!(again["test_points"]["header"]["board_digest"], current["test_points"]["header"]["board_digest"]);
    assert!(session.check_test_point_report_staleness(Some(&board), &mut current).unwrap());
    assert_eq!(current["test_points"]["header"]["stale"], true);
    // The report from the earlier opening has the same board inputs and stays fresh.
    assert!(!session.check_test_point_report_staleness(Some(&board), &mut earlier).unwrap());
}

/// Uppercase hex in a saved digest or opening is checked like its lowercase form: an unchanged
/// board stays fresh, and a revision advance in the exporting opening still stales the report.
#[test]
fn report_staleness_ignores_hex_case_of_digest_and_opening() {
    let (mut session, board) = board_with_u1();
    let board = board.to_string();
    let request = json!({"board":board,"purpose":"assembly"});
    let set_origin = |session: &mut Session, x_nm: i64| {
        apply(session, SET_PLACEMENT_ORIGIN, json!({"board":board,"origin":{"kind":"point","x_nm":x_nm,"y_nm":0}}));
    };
    set_origin(&mut session, 1_000_000);
    let exported = session.execute(EXPORT_TEST_POINTS, &request).unwrap();
    let uppercase = |report: &Value, field: &str| {
        let mut report = report.clone();
        let text = report["test_points"]["header"][field].as_str().unwrap().to_owned();
        assert_ne!(text, text.to_ascii_uppercase(), "{field} should contain a hex letter");
        report["test_points"]["header"][field] = json!(text.to_ascii_uppercase());
        report
    };

    let mut upper_digest = uppercase(&uppercase(&exported, "board_digest"), "opening");
    assert!(!session.check_test_point_report_staleness(Some(&board), &mut upper_digest).unwrap());
    assert_eq!(upper_digest["test_points"]["header"]["stale"], false);

    // Advance the revision while restoring the same board inputs, so only the opening rule applies.
    set_origin(&mut session, 2_000_000);
    set_origin(&mut session, 1_000_000);
    let again = session.execute(EXPORT_TEST_POINTS, &request).unwrap();
    assert_eq!(again["test_points"]["header"]["board_digest"], exported["test_points"]["header"]["board_digest"]);
    let mut upper_opening = uppercase(&exported, "opening");
    assert!(session.check_test_point_report_staleness(Some(&board), &mut upper_opening).unwrap());
    assert_eq!(upper_opening["test_points"]["header"]["stale"], true);
}

/// A session that exported a report of another project and edited it past `revision`.
fn session_past(revision: u64) -> Session {
    let mut busy = Session::default();
    busy.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut busy, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let board = view(&busy).target.board;
    busy.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
    let mut x_nm = 0;
    while busy.revision() <= revision {
        x_nm += 1;
        apply(&mut busy, SET_PLACEMENT_ORIGIN, json!({"board":board,"origin":{"kind":"point","x_nm":x_nm,"y_nm":0}}));
    }
    busy
}

/// Unchanged native round trips stay fresh; a changed courtyard or accepted membership is stale.
/// Both hold in a fresh session whose revision has not advanced past the export and in a
/// session whose revision has, after it edited another project.
#[test]
fn report_staleness_covers_geometry_and_membership_after_reopen() {
    let mut original = five_nets(NET_NAMES);
    let board_id = view(&original).target.board;
    let footprint = view(&original).footprint_ids().nth(1).unwrap();
    mark(&mut original, json!({"kind":"pad","footprint":footprint,"pad":"1"}), "assembly", "top");
    let request = json!({"board":board_id,"purpose":"assembly"});
    // Change only origin metadata a few times so the export revision exceeds the next history root.
    for x in 0..8 {
        apply(&mut original, SET_PLACEMENT_ORIGIN, json!({"board":board_id,"origin":{"kind":"point","x_nm":x,"y_nm":0}}));
    }
    let exported = original.execute(EXPORT_TEST_POINTS, &request).unwrap();
    for change in ["none", "courtyard", "membership"] {
        let mut snapshot = original.snapshot().unwrap();
        let board = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
        match change {
            "courtyard" => {
                let rect = first_definition_mut(board).graphics.iter_mut().find(|g| g.purpose == GraphicPurpose::Courtyard).unwrap();
                rect.width_nm += 100_000;
            }
            "membership" => {
                let baseline = Arc::make_mut(board.baseline.as_mut().unwrap());
                assert_eq!(baseline.net_name(0).as_deref(), Some("ONE"));
                let mut terminal = baseline.nets[1].terminals[0].clone();
                assert_eq!(terminal.terminal, "1");
                terminal.terminal = "2".into();
                baseline.nets[0].terminals.push(terminal);
                baseline.validate().unwrap();
            }
            _ => {}
        }
        let documents = encode_documents(snapshot).unwrap();
        let export_revision = exported["test_points"]["header"]["board_revision"].as_u64().unwrap();
        let reopen = |busy: bool| {
            let mut reopened = if busy { session_past(export_revision) } else { Session::default() };
            reopened.open_snapshot(decode_documents(&documents).unwrap());
            assert_eq!(reopened.revision() > export_revision, busy, "{change}");
            let mut old = exported.clone();
            let stale = reopened.check_test_point_report_staleness(Some(&board_id.to_string()), &mut old).unwrap();
            assert_eq!(stale, change != "none", "{change} busy: {busy}");
            assert_eq!(old["test_points"]["header"]["stale"], change != "none", "{change} busy: {busy}");
            reopened
        };
        reopen(true);
        let mut reopened = reopen(false);
        if change == "membership" {
            let current = reopened.execute(EXPORT_TEST_POINTS, &request).unwrap();
            let point_net = |report: &Value| -> Option<String> {
                let doc: Value = serde_json::from_str(report["test_points"]["files"][1]["contents"].as_str().unwrap()).unwrap();
                doc["test_points"][0]["net"].as_str().map(str::to_owned)
            };
            assert_eq!(point_net(&exported), None);
            assert_eq!(point_net(&current).as_deref(), Some("ONE"));
        }
    }
}

/// Two `both`-side probes closer than `min_probe_spacing_mm` emit one finding, not two,
/// and exact threshold boundaries stay clean while 1 nm inside triggers findings.
#[test]
fn report_both_side_probes_and_boundary_thresholds() {
    let (mut session, board) = board_with_u1();
    let part = view(&session).footprints().next().unwrap();
    let min_edge = part.graphics.iter().filter(|g| g.purpose == GraphicPurpose::Courtyard).flat_map(|g| &g.points).map(|p| p.x_nm).min().unwrap();
    let max_edge = part.graphics.iter().filter(|g| g.purpose == GraphicPurpose::Courtyard).flat_map(|g| &g.points).map(|p| p.x_nm).max().unwrap();
    // Via 0: exactly 0.500000 mm left of courtyard (no part-gap finding).
    // Via 1: 0.499999 mm right of courtyard (triggers probe_too_close_to_part).
    // Via 2: 1.269999 mm right of Via 1 (triggers probes_too_close once for two `both`-side probes).
    // Via 3: exactly 1.270000 mm right of Via 2 (no probes_too_close with Via 2).
    let x1 = max_edge + 499_999;
    let x2 = x1 + 1_269_999;
    let xs = [min_edge - 500_000, x1, x2, x2 + 1_270_000];
    for x in xs {
        apply(&mut session, ADD_VIA, json!({"at":{"x_nm":x,"y_nm":0},"via_diameter_nm":500_000,"via_drill_nm":250_000}));
    }
    let vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();
    for via in vias {
        mark(&mut session, json!({"kind":"via","via":via}), "assembly", "both");
    }

    let output = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
    let findings = output["test_points"]["findings"].as_array().unwrap();
    let part_close: Vec<_> = findings.iter().filter(|f| f["kind"] == "probe_too_close_to_part").collect();
    assert_eq!(part_close.len(), 1);
    assert_eq!(part_close[0]["gap_mm"], "0.499999");

    let probe_close: Vec<_> = findings.iter().filter(|f| f["kind"] == "probes_too_close").collect();
    assert_eq!(probe_close.len(), 1);
    assert_eq!(probe_close[0]["distance_mm"], "1.269999");
}

#[test]
fn diagonal_probe_spacing_is_checked_before_rounding() {
    let options = ProbeOptions::default();
    let (mut session, board) = via_only_board([Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 1_269_999, y_nm: 1_200 }]);
    let access = evaluate_probe_access(view(&session), Purpose::Assembly, Frame::BOARD_ZERO, options).unwrap();
    let relaxed = options.with_min_probe_spacing_mm(1.269999).unwrap();
    assert_eq!(access.points.len(), 2);
    for point in &access.points {
        assert_eq!(point.nearest_probe_gap_nm, Some(1_270_000));
        assert!(point.is_probe_too_close(&options));
        assert!(!point.is_probe_too_close(&relaxed));
    }
    assert_eq!(access.findings.len(), 1);
    assert_eq!(access.findings[0]["kind"], "probes_too_close");
    assert_eq!(access.findings[0]["distance_mm"], "1.270000");
    let output = session.execute(EXPORT_TEST_POINTS, &json!({"board": board, "purpose":"assembly"})).unwrap();
    assert_eq!(output["test_points"]["findings"], json!(access.findings));
}

#[test]
fn allowing_under_part_preserves_clearance_to_other_parts() {
    let strict = ProbeOptions::default();
    let allowed = strict.with_allow_under_part(true);
    let at_limit = allowed.with_min_part_gap_mm(0.25).unwrap();
    for bottom in [false, true] {
        for options in [strict, allowed] {
            let (mut rows, mut parts) = synthetic_probe_scene(2);
            rows.truncate(1);
            let via = &mut rows[0];
            via.owner_footprint = None;
            via.board_at = Point { x_nm: 0, y_nm: 0 };
            via.at = via.board_at;
            parts[0].bounds = [-100_000, -100_000, 100_000, 100_000];
            parts[1].bounds = [250_000, -100_000, 500_000, 100_000];
            parts[1].bottom = bottom;
            for part in &mut parts {
                part.shapes = vec![Shape::Bounds(part.bounds)];
            }
            let mut findings = Vec::new();
            evaluate_part_clearance(&mut rows, &parts, &options, &mut findings, &mut WorkBudget::new(MAX_PROBE_ACCESS_WORK)).unwrap();
            let via = &rows[0];
            assert_eq!(via.under_part.as_deref(), Some("U1"));
            assert_eq!(via.nearest_part_gap_nm, Some(0));
            assert!(!via.is_accessible(&strict));
            assert_eq!(via.is_accessible(&allowed), bottom);
            assert!(via.is_accessible(&at_limit));
            if !options.allow_under_part() {
                assert_eq!(findings.len(), 1);
                assert_eq!(findings[0]["kind"], "probe_under_part");
            } else if bottom {
                assert!(findings.is_empty());
            } else {
                assert_eq!(findings.len(), 1);
                assert_eq!(findings[0]["kind"], "probe_too_close_to_part");
                assert_eq!(findings[0]["part"], "U2");
                assert_eq!(findings[0]["gap_mm"], "0.250000");
                assert_eq!(findings[0]["min_part_gap_mm"], "0.500000");
            }
        }
    }
}

#[test]
fn part_clearance_is_checked_before_rounding() {
    let origin = Point { x_nm: 0, y_nm: 0 };
    let options = ProbeOptions::default();
    let relaxed = options.with_min_part_gap_mm(0.499999).unwrap();
    for (shape, at) in [
        (
            Shape::Polygon {
                points: vec![origin, Point { x_nm: 1_000_000, y_nm: 2_000_000 }, Point { x_nm: 0, y_nm: 2_000_000 }],
                bounds: [0, 0, 1_000_000, 2_000_000],
            },
            Point { x_nm: 1_118_033, y_nm: 1_118_033 },
        ),
        (Shape::Bounds([-100, -100, 0, 0]), Point { x_nm: 499_999, y_nm: 800 }),
        (Shape::Circle { center: origin, radius_nm: 770_000 }, Point { x_nm: 1_269_999, y_nm: 1_200 }),
    ] {
        let (mut rows, mut parts) = synthetic_probe_scene(1);
        rows[0].owner_footprint = None;
        rows[0].board_at = at;
        rows[0].at = at;
        parts[0].bounds = shape.bounds();
        parts[0].shapes = vec![shape];
        let mut findings = Vec::new();
        evaluate_part_clearance(&mut rows, &parts, &options, &mut findings, &mut WorkBudget::new(MAX_PROBE_ACCESS_WORK)).unwrap();
        assert_eq!(rows[0].nearest_part_gap_nm, Some(500_000));
        assert!(rows[0].is_part_obstructed(&options));
        assert!(!rows[0].is_part_obstructed(&relaxed));
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0]["kind"], "probe_too_close_to_part");
        assert_eq!(findings[0]["gap_mm"], "0.500000");
    }
}

#[test]
fn segment_distance_handles_large_products_and_sub_nm_noncontact() {
    let origin = Point { x_nm: 0, y_nm: 0 };
    let end = Point { x_nm: 10_000_000_000, y_nm: 0 };
    let at = Point { x_nm: 1, y_nm: 9_000_000_000 };
    assert_eq!(point_to_segment_nm(at, origin, end), Gap { floor: 9_000_000_000, rounded: 9_000_000_000, positive: true });
    let tiny = point_to_segment_nm(Point { x_nm: 1, y_nm: 0 }, origin, Point { x_nm: 3, y_nm: 1 });
    assert_eq!(tiny, Gap { floor: 0, rounded: 0, positive: true });
}

/// Build synthetic rows and parts for oracle and scale verification.
fn synthetic_probe_scene(count: usize) -> (Vec<ProbePoint>, Vec<PartOutline>) {
    let mut rows = Vec::with_capacity(count);
    let mut parts = Vec::with_capacity(count);
    let cols = (count as f64).sqrt().ceil() as usize;
    for i in 0..count {
        let gx = (i % cols) as i64;
        let gy = (i / cols) as i64;
        let x = gx * 4_000_000;
        let y = gy * 4_000_000;
        let sides = match i % 3 {
            0 => Sides::Top,
            1 => Sides::Bottom,
            _ => Sides::Both,
        };
        let pos = Point { x_nm: x + if i % 17 == 0 { 100_000 } else { 0 }, y_nm: y };
        rows.push(ProbePoint {
            target: ProbeTarget::Via(Uuid::from_u128(0x2000_0000 + i as u128)),
            object: format!("via-{i}"),
            owner_footprint: (i % 5 == 0).then(|| format!("footprint-{i}")),
            pad: String::new(),
            reference: String::new(),
            sides,
            board_at: pos,
            at: pos,
            size_nm: (500_000, 500_000),
            net: None,
            ambiguous_via_net: false,
            under_part: None,
            nearest_part_gap_nm: None,
            nearest_probe_gap_nm: None,
            part_floor_nm: None,
            probe_floor_nm: None,
        });
        let px = x + 1_200_000;
        let py = y;
        let half = 400_000;
        let bounds = [px - half, py - half, px + half, py + half];
        let shape = if i % 2 == 0 {
            Shape::Polygon {
                points: vec![
                    Point { x_nm: bounds[0], y_nm: bounds[1] },
                    Point { x_nm: bounds[2], y_nm: bounds[1] },
                    Point { x_nm: bounds[2], y_nm: bounds[3] },
                    Point { x_nm: bounds[0], y_nm: bounds[3] },
                ],
                bounds,
            }
        } else {
            Shape::Bounds(bounds)
        };
        parts.push(PartOutline {
            id: format!("footprint-{i}"),
            reference: format!("U{}", i + 1),
            bottom: i % 2 == 1,
            kind: if i % 2 == 0 { OutlineKind::Courtyard } else { OutlineKind::Body },
            bounds,
            shapes: vec![shape],
        });
    }
    (rows, parts)
}

/// BVH-indexed part clearance and probe spacing match the naive linear scan bit-for-bit,
/// including ties on distance 0, ties on positive distances, owner exclusion, and `both`-side probes.
#[test]
fn report_spatial_index_matches_linear_scan_across_sides_and_ties() {
    let (mut indexed_rows, mut parts) = synthetic_probe_scene(96);
    // Inject deliberate ties (two parts overlapping at the same point, two equidistant parts,
    // and probes placed closer than min_probe_spacing_nm across top/bottom/both).
    let tie_bounds = [0, 0, 1_000_000, 1_000_000];
    parts.push(PartOutline {
        id: "tie-a".into(),
        reference: "TIE_A".into(),
        bottom: false,
        kind: OutlineKind::Courtyard,
        bounds: tie_bounds,
        shapes: vec![Shape::Bounds(tie_bounds)],
    });
    parts.push(PartOutline {
        id: "tie-b".into(),
        reference: "TIE_B".into(),
        bottom: true,
        kind: OutlineKind::Body,
        bounds: tie_bounds,
        shapes: vec![Shape::Bounds(tie_bounds)],
    });
    indexed_rows.push(ProbePoint {
        target: ProbeTarget::Via(Uuid::from_u128(0x3000_0001)),
        object: "tie-probe-1".into(),
        owner_footprint: None,
        pad: String::new(),
        reference: String::new(),
        sides: Sides::Both,
        board_at: Point { x_nm: 500_000, y_nm: 500_000 },
        at: Point { x_nm: 500_000, y_nm: 500_000 },
        size_nm: (500_000, 500_000),
        net: None,
        ambiguous_via_net: false,
        under_part: None,
        nearest_part_gap_nm: None,
        nearest_probe_gap_nm: None,
        part_floor_nm: None,
        probe_floor_nm: None,
    });
    indexed_rows.push(ProbePoint {
        target: ProbeTarget::Via(Uuid::from_u128(0x3000_0002)),
        object: "tie-probe-2".into(),
        owner_footprint: None,
        pad: String::new(),
        reference: String::new(),
        sides: Sides::Both,
        board_at: Point { x_nm: 1_000_000, y_nm: 500_000 },
        at: Point { x_nm: 1_000_000, y_nm: 500_000 },
        size_nm: (500_000, 500_000),
        net: None,
        ambiguous_via_net: false,
        under_part: None,
        nearest_part_gap_nm: None,
        nearest_probe_gap_nm: None,
        part_floor_nm: None,
        probe_floor_nm: None,
    });

    let options = ProbeOptions::parse(&json!({"min_probe_spacing_mm": 1.27, "min_part_gap_mm": 1.0})).unwrap();
    let mut linear_rows: Vec<ProbePoint> = indexed_rows
        .iter()
        .map(|r| ProbePoint {
            target: r.target.clone(),
            object: r.object.clone(),
            owner_footprint: r.owner_footprint.clone(),
            pad: r.pad.clone(),
            reference: r.reference.clone(),
            sides: r.sides,
            board_at: r.board_at,
            at: r.at,
            size_nm: r.size_nm,
            net: r.net,
            ambiguous_via_net: r.ambiguous_via_net,
            under_part: None,
            nearest_part_gap_nm: None,
            nearest_probe_gap_nm: None,
            part_floor_nm: None,
            probe_floor_nm: None,
        })
        .collect();

    let mut indexed_findings = Vec::new();
    let mut budget = WorkBudget::new(MAX_PROBE_ACCESS_WORK);
    evaluate_part_clearance(&mut indexed_rows, &parts, &options, &mut indexed_findings, &mut budget).unwrap();
    let truncated = evaluate_probe_spacing(&mut indexed_rows, &options, &mut indexed_findings, &mut budget).unwrap();
    assert!(!truncated);

    let mut linear_findings = Vec::new();
    let mut linear_budget = WorkBudget::new(MAX_PROBE_ACCESS_WORK);
    for row in &mut linear_rows {
        let mut best: Option<(Gap, usize)> = None;
        for (idx, part) in parts.iter().enumerate() {
            let side_match = (!part.bottom && probe_on_top(row.sides)) || (part.bottom && probe_on_bottom(row.sides));
            if !side_match || row.owner_footprint.as_deref() == Some(part.id.as_str()) {
                continue;
            }
            let dist = distance_to_part_nm(row.board_at, part, None, &mut linear_budget).unwrap();
            if best.is_none_or(|(best_dist, best_idx)| (dist, idx) < (best_dist, best_idx)) {
                best = Some((dist, idx));
            }
        }
        if let Some((gap, idx)) = best {
            let dist_nm = gap.rounded;
            let part = &parts[idx];
            let part_outline = match part.kind {
                OutlineKind::Courtyard => "courtyard",
                OutlineKind::Body => "body",
            };
            if !gap.positive {
                row.under_part = Some(part.reference.clone());
                row.nearest_part_gap_nm = Some(0);
                linear_findings.push(json!({
                    "kind": "probe_under_part",
                    "object": row.object,
                    "pad": row.pad,
                    "part": part.reference,
                    "part_outline": part_outline,
                    "side": side_name(row.sides),
                    "x_mm": mm(row.at.x_nm),
                    "y_mm": mm(row.at.y_nm),
                }));
            } else {
                row.nearest_part_gap_nm = Some(dist_nm);
                if gap.floor < options.min_part_gap_nm {
                    linear_findings.push(json!({
                        "kind": "probe_too_close_to_part",
                        "object": row.object,
                        "pad": row.pad,
                        "part": part.reference,
                        "part_outline": part_outline,
                        "side": side_name(row.sides),
                        "x_mm": mm(row.at.x_nm),
                        "y_mm": mm(row.at.y_nm),
                        "gap_mm": mm(dist_nm),
                        "min_part_gap_mm": mm(options.min_part_gap_nm),
                    }));
                }
            }
        }
    }
    for i in 0..linear_rows.len() {
        for j in (i + 1)..linear_rows.len() {
            let overlap = (probe_on_top(linear_rows[i].sides) && probe_on_top(linear_rows[j].sides))
                || (probe_on_bottom(linear_rows[i].sides) && probe_on_bottom(linear_rows[j].sides));
            if !overlap {
                continue;
            }
            let squared = point_distance_sq(linear_rows[i].board_at, linear_rows[j].board_at);
            let dist_nm = Gap::radial(squared, 0).rounded;
            linear_rows[i].nearest_probe_gap_nm = Some(linear_rows[i].nearest_probe_gap_nm.map_or(dist_nm, |best| best.min(dist_nm)));
            linear_rows[j].nearest_probe_gap_nm = Some(linear_rows[j].nearest_probe_gap_nm.map_or(dist_nm, |best| best.min(dist_nm)));
            if squared < i128::from(options.min_probe_spacing_nm).pow(2) {
                let mid_x = ((i128::from(linear_rows[i].at.x_nm) + i128::from(linear_rows[j].at.x_nm)) / 2) as i64;
                let mid_y = ((i128::from(linear_rows[i].at.y_nm) + i128::from(linear_rows[j].at.y_nm)) / 2) as i64;
                linear_findings.push(json!({
                    "kind": "probes_too_close",
                    "first": {
                        "object": linear_rows[i].object,
                        "pad": linear_rows[i].pad,
                        "side": side_name(linear_rows[i].sides),
                        "x_mm": mm(linear_rows[i].at.x_nm),
                        "y_mm": mm(linear_rows[i].at.y_nm),
                    },
                    "second": {
                        "object": linear_rows[j].object,
                        "pad": linear_rows[j].pad,
                        "side": side_name(linear_rows[j].sides),
                        "x_mm": mm(linear_rows[j].at.x_nm),
                        "y_mm": mm(linear_rows[j].at.y_nm),
                    },
                    "x_mm": mm(mid_x),
                    "y_mm": mm(mid_y),
                    "distance_mm": mm(dist_nm),
                    "min_probe_spacing_mm": mm(options.min_probe_spacing_nm),
                }));
            }
        }
    }

    assert_eq!(indexed_findings, linear_findings);
    for (idx, (a, b)) in indexed_rows.iter().zip(&linear_rows).enumerate() {
        assert_eq!(a.under_part, b.under_part, "row {idx} under_part");
        assert_eq!(a.nearest_part_gap_nm, b.nearest_part_gap_nm, "row {idx} nearest_part_gap_nm");
        assert_eq!(a.nearest_probe_gap_nm, b.nearest_probe_gap_nm, "row {idx} nearest_probe_gap_nm");
    }
}

/// Board-local pad overrides appear in exported CSV and JSON dimensions and invalidate saved digests.
#[test]
fn report_uses_placed_pad_overrides_in_csv_and_json() {
    let mut session = five_nets(NET_NAMES);
    let board = view(&session).target.board;
    let footprint = view(&session).footprint_ids().next().unwrap();
    mark(&mut session, json!({"kind":"pad","footprint":footprint,"pad":"2"}), "assembly", "top");

    let mut before = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
    let before_json: Value = serde_json::from_str(before["test_points"]["files"][1]["contents"].as_str().unwrap()).unwrap();
    assert_eq!(before_json["test_points"][0]["width_mm"], "0.600000");
    assert_eq!(before_json["test_points"][0]["height_mm"], "0.600000");

    let mut revised = view(&session).pad_properties(&footprint, "2").unwrap().default.clone();
    revised.width_nm = 720_000;
    revised.height_nm = 840_000;
    apply(&mut session, crate::board::padstack::SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":"2","properties":revised}));

    let after = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
    let files = after["test_points"]["files"].as_array().unwrap();
    let csv_rows: Vec<_> = files[0]["contents"].as_str().unwrap().split_terminator("\r\n").collect();
    assert_eq!(csv_rows.len(), 2);
    let cols: Vec<_> = csv_rows[1].split(',').collect();
    assert_eq!(cols[9], "0.720000");
    assert_eq!(cols[10], "0.840000");

    let after_json: Value = serde_json::from_str(files[1]["contents"].as_str().unwrap()).unwrap();
    assert_eq!(after_json["test_points"][0]["width_mm"], "0.720000");
    assert_eq!(after_json["test_points"][0]["height_mm"], "0.840000");

    // Verify digest staleness after reopen even when the fresh session starts at revision 0.
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&encode_documents(session.snapshot().unwrap()).unwrap()).unwrap());
    assert!(before["test_points"]["header"]["board_revision"].as_u64().unwrap() >= reopened.revision());
    assert!(reopened.check_test_point_report_staleness(Some(&board.to_string()), &mut before).unwrap());
    assert_eq!(before["test_points"]["header"]["stale"], true);
}

/// Board-only placements emit their `board_reference` in both CSV and JSON and enter the staleness digest.
#[test]
fn report_emits_board_reference_for_board_only_footprints() {
    let original = five_nets(NET_NAMES);
    let board_id = view(&original).target.board;
    let definition = basic_components("resistor-0402").unwrap();
    let mut snapshot = original.snapshot().unwrap();
    let project = Arc::make_mut(&mut snapshot);
    let next_id = project.numeric_id_high_water.unwrap_or(0).max(project.board.footprints().iter().map(|f| f.id).max().unwrap_or(0)) + 1;
    project.numeric_id_high_water = Some(next_id);
    let mut placed = crate::board::Footprint::new(next_id, 0, 0, Point { x_nm: 60_000_000, y_nm: 2_000_000 });
    placed.board_reference = Some("TP1".into());
    placed.library = Some(definition.library.clone());
    placed.definition.clone_from(&definition.id);
    placed.definition_revision = definition.revision;
    placed.mapping = Some(BTreeMap::new());
    placed.unconnected_pads = definition.pads.iter().map(|pad| pad.number.clone()).collect();
    assert!(placed.valid());
    Arc::make_mut(&mut project.board).footprints.push(placed);

    let mut session = Session::default();
    session.open_snapshot(decode_documents(&encode_documents(snapshot).unwrap()).unwrap());
    let tp_id = format!("footprint-{next_id}");
    mark(&mut session, json!({"kind":"pad","footprint":tp_id,"pad":"1"}), "assembly", "top");

    let mut exported = session.execute(EXPORT_TEST_POINTS, &json!({"board":board_id,"purpose":"assembly"})).unwrap();
    let files = exported["test_points"]["files"].as_array().unwrap();
    let csv_rows: Vec<_> = files[0]["contents"].as_str().unwrap().split_terminator("\r\n").collect();
    assert_eq!(csv_rows.len(), 2);
    let cols: Vec<_> = csv_rows[1].split(',').collect();
    assert_eq!(cols[3], tp_id);
    assert_eq!(cols[4], "TP1");
    assert_eq!(cols[5], "1");

    let json_doc: Value = serde_json::from_str(files[1]["contents"].as_str().unwrap()).unwrap();
    assert_eq!(json_doc["test_points"][0]["object"], tp_id);
    assert_eq!(json_doc["test_points"][0]["reference"], "TP1");
    assert!(json_doc["test_points"][0]["net"].is_null());

    // Changing only `board_reference` must invalidate the cross-save digest.
    let mut renamed = session.snapshot().unwrap();
    let renamed_board = Arc::make_mut(&mut Arc::make_mut(&mut renamed).board);
    renamed_board.footprints_mut().iter_mut().find(|f| f.id == next_id).unwrap().board_reference = Some("TP2".into());
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&encode_documents(renamed).unwrap()).unwrap());
    assert!(exported["test_points"]["header"]["board_revision"].as_u64().unwrap() >= reopened.revision());
    assert!(reopened.check_test_point_report_staleness(Some(&board_id.to_string()), &mut exported).unwrap());
    assert_eq!(exported["test_points"]["header"]["stale"], true);
}

/// Probe-access checks stay strictly sub-quadratic up to 8,000 probes and 8,000 parts,
/// verified deterministically via BVH node-visit and leaf-evaluation counters.
#[test]
fn report_probe_access_scales_near_linearly_to_8k_probes_and_parts() {
    let options = ProbeOptions::parse(&json!({
        "min_probe_spacing_mm": 1.27,
        "min_part_gap_mm": 0.5,
        "max_probes_per_cm2": 20.0,
        "density_cell_mm": 10.0,
    }))
    .unwrap();
    let mut stats = Vec::new();
    for count in [1_000usize, 8_000usize] {
        let (mut rows, parts) = synthetic_probe_scene(count);
        let mut findings = Vec::new();
        let mut budget = WorkBudget::new(MAX_PROBE_ACCESS_WORK);
        BVH_NODE_VISITS.with(|c| c.set(0));
        BVH_ITEM_EVALS.with(|c| c.set(0));
        let start = std::time::Instant::now();
        evaluate_part_clearance(&mut rows, &parts, &options, &mut findings, &mut budget).unwrap();
        let truncated = evaluate_probe_spacing(&mut rows, &options, &mut findings, &mut budget).unwrap();
        assert!(!truncated);
        evaluate_probe_density(&rows, &options, &mut findings, &mut budget).unwrap();
        let elapsed_ms = start.elapsed().as_secs_f64() * 1_000.0;
        let node_visits = BVH_NODE_VISITS.with(|c| c.get());
        let item_evals = BVH_ITEM_EVALS.with(|c| c.get());
        eprintln!(
            "SCALE_BENCH count={count} findings={} node_visits={node_visits} item_evals={item_evals} budget_used={} elapsed_ms={elapsed_ms:.2}",
            findings.len(),
            MAX_PROBE_ACCESS_WORK - budget.remaining,
        );
        assert!(node_visits > 0 && item_evals > 0);
        assert!(rows.iter().all(|row| row.nearest_part_gap_nm.is_some()));
        assert!(rows.iter().all(|row| row.nearest_probe_gap_nm.is_some()));
        stats.push((count, node_visits, item_evals));
    }
    let [(c1, nodes_1k, evals_1k), (c8, nodes_8k, evals_8k)] = [stats[0], stats[1]];
    assert_eq!((c1, c8), (1_000, 8_000));
    // Naive quadratic scans on 8k probes/parts exceed 80M evaluations (~10,000+ per probe)
    // and scale 64x from 1k to 8k; BVH pruning keeps per-probe work small and O(N log N).
    assert!(evals_8k < c8 * 512, "8k BVH leaf evaluations too high: {evals_8k} ({} per probe)", evals_8k / c8);
    assert!(nodes_8k < c8 * 1_024, "8k BVH node visits too high: {nodes_8k} ({} per probe)", nodes_8k / c8);
    assert!(evals_8k <= evals_1k * 24, "BVH leaf evaluations grew super-linearly: 1k={evals_1k}, 8k={evals_8k}");
    assert!(nodes_8k <= nodes_1k * 24, "BVH node visits grew super-linearly: 1k={nodes_1k}, 8k={nodes_8k}");
}

/// Build a zero-footprint `baseline == None` board with `positions` marked as assembly top vias.
fn via_only_board(positions: impl IntoIterator<Item = Point>) -> (Session, Uuid) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let board_id = view(&session).target.board;
    let mut snapshot = session.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    for (index, at) in positions.into_iter().enumerate() {
        board.vias.push(crate::board::track::Via {
            id: Uuid::from_u128(0x1000_0000 + index as u128),
            net_assignment: None,
            locked: false,
            stitch_group: None,
            protection: None,
            span: None,
            at,
            diameter_nm: 500_000,
            drill_nm: 250_000,
            test_points: Flags { assembly: Some(Sides::Top), fabrication: None },
        });
    }
    let mut loaded = Session::default();
    loaded.open_snapshot(snapshot);
    (loaded, board_id)
}

/// Build a synthetic `FootprintDefinition` with `pad_count` pads arranged on a 1 mm grid.
fn multi_pad_definition(id: &str, pad_count: usize) -> FootprintDefinition {
    let mut def = (*basic_components("resistor-0402").unwrap()).clone();
    def.id = id.into();
    def.name = id.into();
    let template = def.pads[0].clone();
    def.pads.clear();
    let cols = 32usize;
    for i in 0..pad_count {
        let mut pad = template.clone();
        pad.number = (i + 1).to_string();
        pad.center = Point { x_nm: (i % cols) as i64 * 1_000_000, y_nm: (i / cols) as i64 * 1_000_000 };
        def.pads.push(pad);
    }
    def
}

/// Place `footprint_count` board-only multi-pad footprints and mark the first `marked_pads` pads.
fn pad_only_board(footprint_count: usize, pads_per_footprint: usize, marked_pads: usize) -> (Session, Uuid) {
    let (original, board_id) = board_with_u1();
    let def = multi_pad_definition("bga-1024-test", pads_per_footprint);
    let key = (def.library.clone(), def.id.clone(), def.revision);
    let mut snapshot = original.snapshot().unwrap();
    let project = Arc::make_mut(&mut snapshot);
    let mut next_id = project.numeric_id_high_water.unwrap_or(0).max(project.board.footprints().iter().map(|f| f.id).max().unwrap_or(0)) + 1;
    let board = Arc::make_mut(&mut project.board);
    board.definitions.insert(key, Arc::new(def.clone()));
    let mut remaining = marked_pads;
    for fp_idx in 0..footprint_count {
        let mut placed = crate::board::Footprint::new(next_id, 0, 0, Point { x_nm: (fp_idx as i64 + 1) * 40_000_000, y_nm: 0 });
        next_id += 1;
        placed.board_reference = Some(format!("BGA{}", fp_idx + 1));
        placed.library = Some(def.library.clone());
        placed.definition.clone_from(&def.id);
        placed.definition_revision = def.revision;
        placed.mapping = Some(BTreeMap::new());
        placed.unconnected_pads = def.pads.iter().map(|pad| pad.number.clone()).collect();
        for pad in &def.pads {
            if remaining == 0 {
                break;
            }
            placed.test_points.insert(pad.number.clone(), Flags { assembly: Some(Sides::Top), fabrication: None });
            remaining -= 1;
        }
        board.footprints.push(placed);
    }
    project.numeric_id_high_water = Some(next_id);
    let mut session = Session::default();
    session.open_snapshot(snapshot);
    (session, board_id)
}

/// `probes_too_close` findings are exact up to `MAX_PROBE_SPACING_FINDINGS` (1,000), truncate
/// deterministically on the 1,001st violating pair, and stay bounded on dense / 1 km spacing inputs.
#[test]
fn report_caps_probes_too_close_findings_at_exact_limit() {
    // 45 colocated vias -> 45*44/2 = 990 pairs; 5 colocated vias 10 mm away -> 5*4/2 = 10 pairs.
    // Total violating pairs at default 1.27 mm spacing = exactly 1,000 (MAX_PROBE_SPACING_FINDINGS).
    let mut exact_positions = vec![Point { x_nm: 0, y_nm: 0 }; 45];
    exact_positions.extend(std::iter::repeat_n(Point { x_nm: 10_000_000, y_nm: 0 }, 5));
    let (mut session, board) = via_only_board(exact_positions.clone());
    for dry_run in [false, true] {
        let output = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly","dry_run":dry_run})).unwrap();
        let report = &output["test_points"];
        let close: Vec<_> = report["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "probes_too_close").collect();
        assert_eq!(close.len(), MAX_PROBE_SPACING_FINDINGS, "dry_run={dry_run}");
        assert_eq!(report["header"]["probes_too_close_truncated"], false, "dry_run={dry_run}");
        if !dry_run {
            let doc: Value = serde_json::from_str(report["files"][1]["contents"].as_str().unwrap()).unwrap();
            assert_eq!(doc["header"]["probes_too_close_truncated"], false);
            assert_eq!(doc["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "probes_too_close").count(), MAX_PROBE_SPACING_FINDINGS);
        }
    }

    // Adding one more violating pair (2 colocated vias 20 mm away -> 1,001 total violating pairs)
    // caps emitted findings at 1,000 and sets `header.probes_too_close_truncated = true`.
    let mut over_positions = exact_positions;
    over_positions.extend(std::iter::repeat_n(Point { x_nm: 20_000_000, y_nm: 0 }, 2));
    let (mut over_session, over_board) = via_only_board(over_positions);
    for dry_run in [false, true] {
        let output = over_session.execute(EXPORT_TEST_POINTS, &json!({"board":over_board,"purpose":"assembly","dry_run":dry_run})).unwrap();
        let report = &output["test_points"];
        let close: Vec<_> = report["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "probes_too_close").collect();
        assert_eq!(close.len(), MAX_PROBE_SPACING_FINDINGS, "dry_run={dry_run}");
        assert_eq!(report["header"]["probes_too_close_truncated"], true, "dry_run={dry_run}");
        if !dry_run {
            let doc: Value = serde_json::from_str(report["files"][1]["contents"].as_str().unwrap()).unwrap();
            assert_eq!(doc["header"]["probes_too_close_truncated"], true);
            assert_eq!(doc["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "probes_too_close").count(), MAX_PROBE_SPACING_FINDINGS);
        }
    }

    // Single 1,024-pad footprint (pad-only, bypassing via copper walk) with max 1 km spacing threshold
    // has 523,776 violating pairs; report stays bounded at 1,000 findings while keeping exact per-row gaps.
    let (mut pad_session, pad_board) = pad_only_board(1, 1_024, 1_024);
    for dry_run in [false, true] {
        let req = json!({"board":pad_board,"purpose":"assembly","min_probe_spacing_mm":MAX_PARAM_VALUE,"dry_run":dry_run});
        let output = pad_session.execute(EXPORT_TEST_POINTS, &req).unwrap();
        assert_eq!(output, pad_session.execute(EXPORT_TEST_POINTS, &req).unwrap());
        let report = &output["test_points"];
        let close: Vec<_> = report["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "probes_too_close").collect();
        assert_eq!(close.len(), MAX_PROBE_SPACING_FINDINGS, "dry_run={dry_run}");
        assert_eq!(report["header"]["probes_too_close_truncated"], true, "dry_run={dry_run}");
        if !dry_run {
            let doc: Value = serde_json::from_str(report["files"][1]["contents"].as_str().unwrap()).unwrap();
            let rows = doc["test_points"].as_array().unwrap();
            assert_eq!(rows.len(), 1_024);
            assert!(rows.iter().all(|row| row["nearest_probe_gap_mm"] == "1.000000"));
        }
    }
}

/// Both zero-footprint `baseline == None` via boards and pad-only boards accept up to
/// `MAX_REPORT_PROBES` marked test points and refuse `MAX_REPORT_PROBES + 1` in both modes.
#[test]
fn report_enforces_marked_probe_count_limit() {
    let grid = |count: usize| (0..count).map(|i| Point { x_nm: (i % 128) as i64 * 4_000_000, y_nm: (i / 128) as i64 * 4_000_000 });
    let (mut at_limit, board_at) = via_only_board(grid(MAX_REPORT_PROBES));
    for dry_run in [false, true] {
        let output = at_limit
            .execute(EXPORT_TEST_POINTS, &json!({"board":board_at,"purpose":"assembly","min_probe_spacing_mm":MAX_PARAM_VALUE,"dry_run":dry_run}))
            .unwrap();
        let report = &output["test_points"];
        assert_eq!(report["header"]["probes_too_close_truncated"], true, "dry_run={dry_run}");
        assert_eq!(report["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "probes_too_close").count(), MAX_PROBE_SPACING_FINDINGS);
    }

    let (mut over_limit, board_over) = via_only_board(grid(MAX_REPORT_PROBES + 1));
    for dry_run in [false, true] {
        let err = over_limit.execute(EXPORT_TEST_POINTS, &json!({"board":board_over,"purpose":"assembly","dry_run":dry_run})).unwrap_err();
        assert!(matches!(&err, CommandError::Unavailable(msg) if msg.contains("at most 8192 marked test points")), "{err:?}");
    }

    let (mut pads_at, pads_board_at) = pad_only_board(9, 1_024, MAX_REPORT_PROBES);
    let ok = pads_at.execute(EXPORT_TEST_POINTS, &json!({"board":pads_board_at,"purpose":"assembly","dry_run":true})).unwrap();
    assert_eq!(ok["test_points"]["header"]["probes_too_close_truncated"], true);

    let (mut pads_over, pads_board_over) = pad_only_board(9, 1_024, MAX_REPORT_PROBES + 1);
    for dry_run in [false, true] {
        let err = pads_over.execute(EXPORT_TEST_POINTS, &json!({"board":pads_board_over,"purpose":"assembly","dry_run":dry_run})).unwrap_err();
        assert!(matches!(&err, CommandError::Unavailable(msg) if msg.contains("at most 8192 marked test points")), "{err:?}");
    }
}

/// Overlapping hollow-outline footprints that defeat BVH AABB pruning obey the exact work budget
/// and are cleanly refused before freezing the synchronous command caller.
#[test]
fn report_enforces_synchronous_probe_access_work_budget() {
    // A 12-vertex U-shaped courtyard whose AABB [-5mm, -5mm, 5mm, 5mm] encloses the origin
    // while leaving a 1 mm gap around (0, 0), so aabb_dist_sq == 0 yet distance_to_part_nm == 1 mm.
    let u_points = vec![
        Point { x_nm: -5_000_000, y_nm: -5_000_000 },
        Point { x_nm: -3_000_000, y_nm: -5_000_000 },
        Point { x_nm: -3_000_000, y_nm: 1_000_000 },
        Point { x_nm: -1_000_000, y_nm: 1_000_000 },
        Point { x_nm: 1_000_000, y_nm: 1_000_000 },
        Point { x_nm: 3_000_000, y_nm: 1_000_000 },
        Point { x_nm: 3_000_000, y_nm: -5_000_000 },
        Point { x_nm: 5_000_000, y_nm: -5_000_000 },
        Point { x_nm: 5_000_000, y_nm: 5_000_000 },
        Point { x_nm: 0, y_nm: 5_000_000 },
        Point { x_nm: -5_000_000, y_nm: 5_000_000 },
        Point { x_nm: -5_000_000, y_nm: 0 },
    ];
    let bounds = points_bounds(&u_points).unwrap();
    let parts: Vec<_> = (0..64)
        .map(|i| PartOutline {
            id: format!("overlap-{i}"),
            reference: format!("U{}", i + 1),
            bottom: false,
            kind: OutlineKind::Courtyard,
            bounds,
            shapes: vec![Shape::Polygon { points: u_points.clone(), bounds }],
        })
        .collect();
    let make_rows = || {
        vec![ProbePoint {
            target: ProbeTarget::Via(Uuid::from_u128(0x4000_0000)),
            object: "probe-0".into(),
            owner_footprint: None,
            pad: String::new(),
            reference: String::new(),
            sides: Sides::Top,
            board_at: Point { x_nm: 0, y_nm: 0 },
            at: Point { x_nm: 0, y_nm: 0 },
            size_nm: (500_000, 500_000),
            net: None,
            ambiguous_via_net: false,
            under_part: None,
            nearest_part_gap_nm: None,
            nearest_probe_gap_nm: None,
            part_floor_nm: None,
            probe_floor_nm: None,
        }]
    };
    let options = ProbeOptions::parse(&json!({})).unwrap();
    let mut probe_budget = WorkBudget::new(MAX_PROBE_ACCESS_WORK);
    let mut rows = make_rows();
    let mut findings = Vec::new();
    evaluate_part_clearance(&mut rows, &parts, &options, &mut findings, &mut probe_budget).unwrap();
    assert_eq!(rows[0].nearest_part_gap_nm, Some(1_000_000));
    let exact_cost = MAX_PROBE_ACCESS_WORK - probe_budget.remaining;

    // Exact budget == exact_cost succeeds; exact_cost - 1 fails closed.
    let mut at_exact = WorkBudget::new(exact_cost);
    evaluate_part_clearance(&mut make_rows(), &parts, &options, &mut Vec::new(), &mut at_exact).unwrap();
    assert_eq!(at_exact.remaining, 0);
    let mut one_short = WorkBudget::new(exact_cost - 1);
    let err = evaluate_part_clearance(&mut make_rows(), &parts, &options, &mut Vec::new(), &mut one_short).unwrap_err();
    assert!(err.contains("synchronous work budget"), "{err}");

    // End-to-end command check: 200 overlapping footprints with 64 U-shaped courtyard polygons each
    // and 100 marked pads inside the open mouth (50 mm from U1) exceed MAX_PROBE_ACCESS_WORK
    // and refuse cleanly in both modes.
    let (original, board_id) = board_with_u1();
    let mut hollow_def = (*basic_components("resistor-0402").unwrap()).clone();
    hollow_def.id = "hollow-courtyard-test".into();
    hollow_def.name = "hollow-courtyard-test".into();
    hollow_def.graphics.clear();
    hollow_def.silkscreen.clear();
    hollow_def.artwork = (0..64)
        .map(|_| Artwork {
            purpose: GraphicPurpose::Courtyard,
            graphic: Graphic { geometry: Geometry::Polyline { points: u_points.clone(), closed: true }, stroke_nm: 100_000, fill: Fill::None },
            height_min_nm: None,
            height_max_nm: None,
        })
        .collect();
    let mut probe_def = (*basic_components("resistor-0402").unwrap()).clone();
    probe_def.id = "probe-array-100".into();
    probe_def.name = "probe-array-100".into();
    let pad_template = probe_def.pads[0].clone();
    probe_def.pads.clear();
    for i in 0..100usize {
        let mut pad = pad_template.clone();
        pad.number = (i + 1).to_string();
        pad.center = Point { x_nm: -1_500_000 + (i % 10) as i64 * 300_000, y_nm: -3_500_000 + (i / 10) as i64 * 300_000 };
        probe_def.pads.push(pad);
    }
    let cluster_origin = Point { x_nm: 50_000_000, y_nm: 0 };
    let mut snapshot = original.snapshot().unwrap();
    let project = Arc::make_mut(&mut snapshot);
    let mut next_id = project.numeric_id_high_water.unwrap_or(0).max(project.board.footprints().iter().map(|f| f.id).max().unwrap_or(0)) + 1;
    let board = Arc::make_mut(&mut project.board);
    board.definitions.insert((hollow_def.library.clone(), hollow_def.id.clone(), hollow_def.revision), Arc::new(hollow_def.clone()));
    board.definitions.insert((probe_def.library.clone(), probe_def.id.clone(), probe_def.revision), Arc::new(probe_def.clone()));
    for i in 0..200 {
        let mut placed = crate::board::Footprint::new(next_id, 0, 0, cluster_origin);
        next_id += 1;
        placed.board_reference = Some(format!("OVL{}", i + 1));
        placed.library = Some(hollow_def.library.clone());
        placed.definition.clone_from(&hollow_def.id);
        placed.definition_revision = hollow_def.revision;
        placed.mapping = Some(BTreeMap::new());
        placed.unconnected_pads = hollow_def.pads.iter().map(|pad| pad.number.clone()).collect();
        board.footprints.push(placed);
    }
    let mut probe_fp = crate::board::Footprint::new(next_id, 0, 0, cluster_origin);
    next_id += 1;
    probe_fp.board_reference = Some("TPARRAY".into());
    probe_fp.library = Some(probe_def.library.clone());
    probe_fp.definition.clone_from(&probe_def.id);
    probe_fp.definition_revision = probe_def.revision;
    probe_fp.mapping = Some(BTreeMap::new());
    probe_fp.unconnected_pads = probe_def.pads.iter().map(|pad| pad.number.clone()).collect();
    for pad in &probe_def.pads {
        probe_fp.test_points.insert(pad.number.clone(), Flags { assembly: Some(Sides::Top), fabrication: None });
    }
    board.footprints.push(probe_fp);
    project.numeric_id_high_water = Some(next_id);

    let mut session = Session::default();
    session.open_snapshot(snapshot);
    for dry_run in [false, true] {
        let err = session.execute(EXPORT_TEST_POINTS, &json!({"board":board_id,"purpose":"assembly","dry_run":dry_run})).unwrap_err();
        assert!(matches!(&err, CommandError::Unavailable(msg) if msg.contains("synchronous work budget")), "dry_run={dry_run}: {err:?}");
    }
}

/// Reusable `evaluate_probe_access` returns exact per-point obstruction, spacing, and resolved-net
/// results matching `pcb.export_test_points`, and works with `Frame::BOARD_ZERO` even without a
/// resolvable placement origin so DRC net-coverage checks can reuse the geometry directly.
#[test]
fn probe_access_api_exposes_per_point_accessibility_for_drc_reuse() {
    let (mut session, board) = board_with_u1();
    let part = view(&session).footprints().next().unwrap();
    let u1_id = part.id.clone();
    let edge = part.graphics.iter().filter(|g| g.purpose == GraphicPurpose::Courtyard).flat_map(|g| &g.points).map(|p| p.x_nm).max().unwrap();

    // Pad 1 on U1: own footprint is excluded from same-side obstruction, clear of other probes -> accessible.
    mark(&mut session, json!({"kind":"pad","footprint":u1_id,"pad":"1"}), "assembly", "top");
    // Via 0 at (0, 0): under U1's courtyard -> obstructed unless allow_under_part is true.
    // Via 1 at (edge + 0.25 mm, 0): too close to U1 -> obstructed.
    // Via 2 & 3 at (10.0 mm, 0) and (10.8 mm, 0): clear of U1, too close to each other -> inaccessible.
    // Via 4 at (20.0 mm, 0): clear of U1 and all other probes -> accessible.
    let via_points = [
        Point { x_nm: 0, y_nm: 0 },
        Point { x_nm: edge + 250_000, y_nm: 0 },
        Point { x_nm: 10_000_000, y_nm: 0 },
        Point { x_nm: 10_800_000, y_nm: 0 },
        Point { x_nm: 20_000_000, y_nm: 0 },
    ];
    for at in via_points {
        apply(&mut session, ADD_VIA, json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":250_000}));
    }
    let vias: Vec<_> = via_points.iter().map(|&at| view(&session).vias().iter().find(|v| v.at == at).unwrap().id).collect();
    for &via in &vias {
        mark(&mut session, json!({"kind":"via","via":via}), "assembly", "top");
    }

    let options = ProbeOptions::default();
    assert_eq!(options.min_probe_spacing_mm(), DEFAULT_MIN_PROBE_SPACING_MM);
    assert_eq!(options.min_part_gap_mm(), DEFAULT_MIN_PART_GAP_MM);
    assert!(!options.allow_under_part());
    assert!(options.with_min_probe_spacing_mm(-0.1).is_err());
    assert!(options.with_min_part_gap_mm(-0.1).is_err());
    assert!(options.with_max_probes_per_cm2(Some(0.0)).is_err());
    assert!(options.with_density_cell_mm(0.0).is_err());

    let exported = session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).unwrap();
    let access = evaluate_probe_access(view(&session), Purpose::Assembly, Frame::BOARD_ZERO, options).unwrap();
    assert_eq!(access.part_outline, "courtyard");
    assert_eq!(access.findings, *exported["test_points"]["findings"].as_array().unwrap());
    assert_eq!(access.points.len(), 6);

    let by_via = |id: Uuid| access.points.iter().find(|p| p.target == ProbeTarget::Via(id)).unwrap();
    let under = by_via(vias[0]);
    assert!(under.is_under_part());
    assert_eq!(under.under_part.as_deref(), Some("U1"));
    assert!(under.is_part_obstructed(&options));
    assert!(!under.is_accessible(&options));
    let relaxed = options.with_allow_under_part(true).with_min_probe_spacing_mm(0.0).unwrap();
    assert!(!under.is_part_obstructed(&relaxed));
    assert!(under.is_accessible(&relaxed));

    let close_part = by_via(vias[1]);
    assert!(!close_part.is_under_part());
    assert_eq!(close_part.nearest_part_gap_nm, Some(250_000));
    assert!(close_part.is_part_obstructed(&options));
    assert!(!close_part.is_accessible(&options));

    let pair_a = by_via(vias[2]);
    let pair_b = by_via(vias[3]);
    assert!(!pair_a.is_part_obstructed(&options));
    assert!(pair_a.is_probe_too_close(&options));
    assert!(!pair_a.is_accessible(&options));
    assert_eq!(pair_a.nearest_probe_gap_nm, Some(800_000));
    assert_eq!(pair_b.nearest_probe_gap_nm, Some(800_000));
    let wide_spacing = options.with_min_probe_spacing_mm(0.8).unwrap();
    assert!(!pair_a.is_probe_too_close(&wide_spacing));
    assert!(pair_a.is_accessible(&wide_spacing));

    let clear = by_via(vias[4]);
    assert!(!clear.is_under_part());
    assert!(!clear.is_part_obstructed(&options));
    assert!(!clear.is_probe_too_close(&options));
    assert!(clear.is_accessible(&options));

    // Even when placement origin is unresolvable (outline_lower_left with no board outline),
    // DRC callers using `Frame::BOARD_ZERO` still get the exact same geometry results.
    apply(&mut session, SET_PLACEMENT_ORIGIN, json!({"board":board,"origin":{"kind":"outline_lower_left"}}));
    assert!(session.execute(EXPORT_TEST_POINTS, &json!({"board":board,"purpose":"assembly"})).is_err());
    let without_origin = evaluate_probe_access(view(&session), Purpose::Assembly, Frame::BOARD_ZERO, options).unwrap();
    assert_eq!(without_origin.points.len(), 6);
    assert_eq!(without_origin.points, access.points);
}
