use super::super::tests::{fixture, two_islands};
use super::super::{INSPECT_FILL, REFILL_ZONES};
use super::*;
use crate::{
    board::{
        track::tests::{copper_layers, routed_fixture, view},
        zones::{ADD_ZONE, Connection, Options},
    },
    schematic::Point,
};

/// Refill headlessly so the inspection has a ready fill to read.
fn poured(mut s: Session) -> Session {
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    s
}

/// The same net poured on the front and back copper layers, as two zones.
fn two_zones() -> Session {
    let mut s = routed_fixture();
    crate::board::drc::tests::outline(&mut s);
    let pad = {
        let line = view(&s).ratsnest().unwrap().lines[0].clone();
        format!("{}:{}", line.from.footprint, line.from.pad.number.as_str())
    };
    let target = view(&s).net_class_target_for_copper(&pad).unwrap().unwrap();
    let points = [[-5_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 35_000_000], [-5_000_000, 35_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    for layer in copper_layers(&s) {
        let options = Options { connection: Connection::Solid, ..Options::default() };
        s.apply(ADD_ZONE, &json!({"layer":layer,"target":target,"points":points,"options":options,"expected_revision":s.revision()})).unwrap();
    }
    s
}

/// The refusal message of a request that must fail parameter checks.
fn invalid(result: Result<Value, CommandError>) -> String {
    match result {
        Err(CommandError::InvalidParams(message)) => message,
        other => panic!("expected invalid parameters, got {other:?}"),
    }
}

/// Without `geometry` the reply is byte-for-byte the existing status report, in every state.
#[test]
fn default_output_is_the_unchanged_status_report() {
    let mut s = fixture(Connection::Solid, 0);
    let target = view(&s).target;
    let status = |s: &Session| serde_json::to_string(&s.zone_fill_status(target).unwrap()).unwrap();
    let pending = status(&s);
    assert_eq!(serde_json::to_string(&s.execute(INSPECT_FILL, &json!({})).unwrap()).unwrap(), pending);
    let pending_geometry = s.execute(INSPECT_FILL, &json!({"geometry":true})).unwrap();
    assert_eq!(serde_json::to_string(&pending_geometry).unwrap(), pending, "a pending fill has no geometry");

    let mut s = poured(s);
    let ready = status(&s);
    for params in [json!({}), json!({"board":target.board}), json!({"geometry":false})] {
        assert_eq!(serde_json::to_string(&s.execute(INSPECT_FILL, &params).unwrap()).unwrap(), ready, "{params}");
    }
    let ready: Value = serde_json::from_str(&ready).unwrap();
    let result = ready["zone_fill"]["result"].as_object().unwrap();
    assert_eq!(result.keys().collect::<Vec<_>>(), ["problems", "state", "zones"]);
    let zone = result["zones"][0].as_object().unwrap();
    assert_eq!(
        zone.keys().collect::<Vec<_>>(),
        ["coverage_percent", "dropped", "id", "islands", "layer", "net", "priority", "removed", "stitching_vias"]
    );
}

/// Every returned piece is the fill model's own boundary: lines by start vertex and arcs kept
/// exact with centre, radius and sweep. Inspection leaves revision, files and history alone.
#[test]
fn geometry_matches_the_fill_model_and_is_read_only() {
    let mut s = poured(fixture(Connection::Solid, 0));
    let revision = s.revision();
    let native = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let report = s.execute(INSPECT_FILL, &json!({"geometry":true})).unwrap();
    assert_eq!(report["revision"], revision);
    assert_eq!(s.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), native);

    let fill = view(&s).filled_zones().unwrap().unwrap();
    let geometry = &report["zone_fill"]["result"]["geometry"];
    assert_eq!((&geometry["truncated"], &geometry["omitted_islands"], &geometry["max_points"]), (&json!(false), &json!(0), &json!(DEFAULT_POINTS)));
    let zones = geometry["zones"].as_array().unwrap();
    assert_eq!(zones.len(), fill.zones.len());
    let mut total = 0;
    for (zone, reported) in fill.zones.iter().zip(zones) {
        assert_eq!((&reported["id"], &reported["net"], &reported["layer"]), (&json!(zone.id), &json!(zone.net), &json!(zone.layer)));
        let islands = reported["islands"].as_array().unwrap();
        assert_eq!(islands.len(), zone.islands.len());
        for (index, (island, reported)) in zone.islands.iter().zip(islands).enumerate() {
            let [boundary] = island.region.boundaries().unwrap().try_into().unwrap();
            assert_eq!(reported["index"], index);
            assert_eq!(reported["bounds_nm"], json!(island.region.bounds_nm().unwrap()));
            let expected = |edges: &[Edge]| -> Vec<Value> {
                edges
                    .iter()
                    .map(|edge| match *edge {
                        Edge::Line { start_nm } => json!({"start_nm":start_nm}),
                        Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                            json!({"start_nm":start_nm,"center_nm":center_nm,"radius_nm":radius_nm,"sweep_rad":sweep_rad})
                        }
                    })
                    .collect()
            };
            assert_eq!(reported["outer"], json!(expected(&boundary.outer)));
            assert_eq!(reported["holes"], json!(boundary.holes.iter().map(|hole| expected(hole)).collect::<Vec<_>>()));
            total += vertices(&boundary);
        }
    }
    assert!(total > 0);
    assert_eq!(geometry["points"], total);
}

/// A zone filter returns only the named zones, and a UUID that is not a zone on the board is refused.
#[test]
fn zone_filter_selects_named_zones_and_refuses_unknown_ones() {
    let mut s = poured(two_zones());
    let [front, back] = copper_layers(&s).try_into().unwrap();
    let id_on = |layer| view(&s).zones().iter().find(|zone| zone.on_layer(layer)).unwrap().id;
    let (front_zone, back_zone) = (id_on(front), id_on(back));
    let all = s.execute(INSPECT_FILL, &json!({"geometry":true})).unwrap();
    assert_eq!(all["zone_fill"]["result"]["geometry"]["zones"].as_array().unwrap().len(), 2);

    let only = s.execute(INSPECT_FILL, &json!({"geometry":true,"zones":[back_zone]})).unwrap();
    let zones = only["zone_fill"]["result"]["geometry"]["zones"].as_array().unwrap();
    assert_eq!(zones.len(), 1);
    assert_eq!((&zones[0]["id"], &zones[0]["layer"]), (&json!(back_zone), &json!(back)));
    assert_eq!(only["zone_fill"]["result"]["zones"], all["zone_fill"]["result"]["zones"], "counts still cover every zone");
    assert_ne!(front_zone, back_zone);

    let unknown = Uuid::from_u128(7);
    assert!(invalid(s.execute(INSPECT_FILL, &json!({"geometry":true,"zones":[unknown]}))).contains(&unknown.to_string()));
    assert!(invalid(s.execute(INSPECT_FILL, &json!({"zones":[back_zone]}))).contains("geometry"));
}

/// A region selects whole islands whose bounds touch it; nothing is clipped.
#[test]
fn region_filter_returns_whole_islands_touching_the_box() {
    let mut s = poured(two_islands(false));
    let fill = view(&s).filled_zones().unwrap().unwrap();
    let right = fill.zones[0].islands.iter().position(|island| island.region.bounds_nm().unwrap()[0] > 30_000_000.0).unwrap();
    let region = json!({"min_x_nm":40_000_000,"min_y_nm":0,"max_x_nm":41_000_000,"max_y_nm":1_000_000});
    let report = s.execute(INSPECT_FILL, &json!({"geometry":true,"region":region})).unwrap();
    let islands = report["zone_fill"]["result"]["geometry"]["zones"][0]["islands"].as_array().unwrap().clone();
    assert_eq!(islands.len(), 1);
    assert_eq!(islands[0]["index"], right);
    assert_eq!(islands[0]["bounds_nm"], json!(fill.zones[0].islands[right].region.bounds_nm().unwrap()));
    assert!(islands[0]["bounds_nm"][0].as_f64().unwrap() < 40_000_000.0, "the island is returned whole");

    let far = json!({"min_x_nm":500_000_000,"min_y_nm":500_000_000,"max_x_nm":500_000_000,"max_y_nm":500_000_000});
    let empty = s.execute(INSPECT_FILL, &json!({"geometry":true,"region":far})).unwrap();
    assert_eq!(
        empty["zone_fill"]["result"]["geometry"],
        json!({"max_points":DEFAULT_POINTS,"points":0,"truncated":false,"omitted_islands":0,"zones":[]})
    );

    let inverted = json!({"min_x_nm":1,"min_y_nm":0,"max_x_nm":0,"max_y_nm":0});
    invalid(s.execute(INSPECT_FILL, &json!({"geometry":true,"region":inverted})));
    invalid(s.execute(INSPECT_FILL, &json!({"geometry":true,"region":{"min_x_nm":0,"min_y_nm":0,"max_x_nm":1}})));
}

/// The vertex limit keeps a deterministic prefix of whole islands and reports what it left out.
#[test]
fn point_limit_truncates_to_whole_islands_in_order() {
    let mut s = poured(two_islands(false));
    let fill = view(&s).filled_zones().unwrap().unwrap();
    let islands = &fill.zones[0].islands;
    assert_eq!(islands.len(), 2);
    let first: usize = islands[0].region.boundaries().unwrap().iter().map(vertices).sum();

    let geometry = |s: &mut Session, max_points: usize| {
        s.execute(INSPECT_FILL, &json!({"geometry":true,"max_points":max_points})).unwrap()["zone_fill"]["result"]["geometry"].clone()
    };
    let one = geometry(&mut s, first);
    assert_eq!((&one["points"], &one["truncated"], &one["omitted_islands"]), (&json!(first), &json!(true), &json!(1)));
    assert_eq!(one["zones"][0]["islands"].as_array().unwrap().len(), 1);
    assert_eq!(one["zones"][0]["islands"][0]["index"], 0);
    assert_eq!(geometry(&mut s, first), one, "truncation is deterministic");

    let none = geometry(&mut s, first - 1);
    assert_eq!(none, json!({"max_points":first - 1,"points":0,"truncated":true,"omitted_islands":2,"zones":[]}));

    let all = geometry(&mut s, MAX_POINTS);
    assert_eq!((&all["truncated"], &all["omitted_islands"]), (&json!(false), &json!(0)));
    assert_eq!(all["zones"][0]["islands"].as_array().unwrap().len(), 2);

    for max_points in [json!(0), json!(MAX_POINTS + 1), json!(1.5)] {
        invalid(s.execute(INSPECT_FILL, &json!({"geometry":true,"max_points":max_points})));
    }
    assert!(invalid(s.execute(INSPECT_FILL, &json!({"max_points":10}))).contains("geometry"));
}

/// A layer with two pours, one split into three pieces by a single meandering track, reports exact
/// piece count, copper coverage percentage within 0.1%, and stitching via count without mutating
/// project revision, history or encoded board files.
#[test]
fn inspect_zone_fill_reports_coverage_and_stitching_vias_for_two_pours_and_three_pieces() {
    use crate::{
        ADD_DRAWING, ADD_TRACKS, ADD_VIA, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL,
        board::{setup::LayerPurpose, update::INITIALIZE_BASELINE},
    };
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut symbols = Vec::new();
    for i in 0..2_i64 {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":i * 10_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        s.apply(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":5_000_000 + i * 25_000_000,"y_nm":25_000_000,"expected_revision":s.revision()}),
        )
        .unwrap();
        symbols.push(symbol);
    }
    for terminal in ["1", "2"] {
        s.apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":terminal},"to":{"symbol":symbols[1],"terminal":terminal},"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    s.apply(INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();

    // Closed 40 mm x 30 mm board outline.
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let board_rect = [[0, 0], [40_000_000, 0], [40_000_000, 30_000_000], [0, 30_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_DRAWING, &json!({"layer":outline_layer,"points":board_rect,"closed":true,"expected_revision":s.revision()})).unwrap();

    let top = copper_layers(&s)[0];
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let nets = registry["nets"].as_array().unwrap();
    assert!(nets.len() >= 2);
    let target_a = json!({"kind":"derived","anchor":nets[0]["anchor"]});
    let target_b = json!({"kind":"derived","anchor":nets[1]["anchor"]});

    // Pour 1 (20 mm x 16 mm = 320 mm^2, priority 10) on Top, split into 3 pieces by one track path.
    let pour_a =
        [[2_000_000, 2_000_000], [22_000_000, 2_000_000], [22_000_000, 18_000_000], [2_000_000, 18_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let options_a = Options { connection: Connection::Solid, priority: 10, clearance_nm: Some(200_000), ..Options::default() };
    s.apply(ADD_ZONE, &json!({"layer":top,"target":target_a,"points":pour_a,"options":options_a,"expected_revision":s.revision()})).unwrap();
    let zone_a = view(&s).zones().last().unwrap().id;

    // Single U-shaped track (0.4 mm wide + 0.2 mm clearance each side = 0.8 mm cut per leg)
    // crossing Pour 1 vertically at x=8 mm and x=16 mm -> 3 pieces, cut area = 2 * 0.8 * 16 = 25.6 mm^2.
    let split_track =
        [[8_000_000, 1_000_000], [8_000_000, 19_000_000], [16_000_000, 19_000_000], [16_000_000, 1_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_TRACKS, &json!({"layer":top,"points":split_track,"width_nm":400_000,"expected_revision":s.revision()})).unwrap();

    // Two stitching vias on net A inside Pour 1 (pieces 1 and 2) + one net A via outside Pour 1.
    for [x_nm, y_nm] in [[5_000_000, 10_000_000], [12_000_000, 10_000_000], [12_000_000, 22_000_000]] {
        s.apply(ADD_VIA, &json!({"at":{"x_nm":x_nm,"y_nm":y_nm},"target":target_a,"expected_revision":s.revision()})).unwrap();
    }

    // Pour 2 (14 mm x 16 mm = 224 mm^2, priority 5) on Top, unsplit, with 1 stitching via on net B.
    let pour_b = [[24_000_000, 2_000_000], [38_000_000, 2_000_000], [38_000_000, 18_000_000], [24_000_000, 18_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let options_b = Options { connection: Connection::Solid, priority: 5, clearance_nm: Some(200_000), ..Options::default() };
    s.apply(ADD_ZONE, &json!({"layer":top,"target":target_b,"points":pour_b,"options":options_b,"expected_revision":s.revision()})).unwrap();
    let zone_b = view(&s).zones().iter().find(|z| z.id != zone_a).unwrap().id;
    s.apply(ADD_VIA, &json!({"at":{"x_nm":31_000_000,"y_nm":10_000_000},"target":target_b,"expected_revision":s.revision()})).unwrap();

    let mut s = poured(s);
    let revision = s.revision();
    let undo_before = s.available("edit.undo");
    let docs_before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();

    let report = s.execute(INSPECT_FILL, &json!({})).unwrap();
    assert_eq!(report["revision"], revision);
    assert_eq!(s.revision(), revision);
    assert_eq!(s.available("edit.undo"), undo_before);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), docs_before);

    let zones = report["zone_fill"]["result"]["zones"].as_array().unwrap();
    assert_eq!(zones.len(), 2);
    let row_a = zones.iter().find(|z| z["id"] == json!(zone_a)).unwrap();
    let row_b = zones.iter().find(|z| z["id"] == json!(zone_b)).unwrap();

    assert_eq!(row_a["islands"], 3);
    assert_eq!(row_a["priority"], 10);
    assert_eq!(row_a["stitching_vias"], 2, "only the two net-A vias touching retained islands count");
    let expected_cov_a = ((320.0 - 25.6) / 320.0) * 100.0; // 92.0%
    let actual_cov_a = row_a["coverage_percent"].as_f64().unwrap();
    assert!((actual_cov_a - expected_cov_a).abs() <= 0.1, "expected ~{expected_cov_a:.3}%, got {actual_cov_a:.3}%");

    assert_eq!(row_b["islands"], 1);
    assert_eq!(row_b["priority"], 5);
    assert_eq!(row_b["stitching_vias"], 1);
    let actual_cov_b = row_b["coverage_percent"].as_f64().unwrap();
    assert!((actual_cov_b - 100.0).abs() <= 0.1, "expected ~100.0%, got {actual_cov_b:.3}%");
}

/// Oversized outlines that strictly enclose the board normalize coverage against board area, and a
/// zone with all islands dropped reports 0% coverage and 0 stitching vias without NaN or errors.
#[test]
fn coverage_normalizes_oversized_outline_to_board_area_and_handles_empty_fill() {
    // Oversized outline: fixture board is [-5..25 mm, -5..35 mm] (30 x 40 mm = 1200 mm^2).
    // Expand the zone outline by 10 mm on every side (50 x 60 mm = 3000 mm^2) so it strictly
    // encloses the board box and takes the board-area denominator branch.
    let mut s = fixture(Connection::Solid, 0);
    let zone = view(&s).zones()[0].id;
    let oversized = [[-15_000_000, -15_000_000], [35_000_000, -15_000_000], [35_000_000, 45_000_000], [-15_000_000, 45_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zone,"points":oversized,"expected_revision":s.revision()})).unwrap();
    let mut s = poured(s);

    let board = super::super::board_region(view(&s)).unwrap();
    let board_bounds = board.bounds_nm().unwrap();
    let board_area_nm2 = board.area().unwrap().value_nm2;
    let outline = super::super::zone_material(&view(&s).zones()[0]).unwrap();
    let outline_bounds = outline.bounds_nm().unwrap();
    assert!(!board.covers_box(outline_bounds).unwrap(), "oversized outline must not lie inside the board");
    assert!(outline.covers_box(board_bounds).unwrap(), "oversized outline must enclose the board box");

    let fill = view(&s).filled_zones().unwrap().unwrap();
    let islands_area_nm2: f64 = fill.zones[0].islands.iter().map(|island| island.region.area().unwrap().value_nm2.max(0.0)).sum();
    let expected_oversized = (islands_area_nm2 / board_area_nm2) * 100.0;
    let report = s.execute(INSPECT_FILL, &json!({})).unwrap();
    let cov = report["zone_fill"]["result"]["zones"][0]["coverage_percent"].as_f64().unwrap();
    assert!(
        (cov - expected_oversized).abs() <= 0.1,
        "oversized outline must normalize against board area: expected {expected_oversized:.3}%, got {cov:.3}%"
    );
    assert!(cov > 50.0, "must divide by 1200 mm^2 board area rather than 3000 mm^2 outline area: {cov:.3}%");

    // Drop every island with an unreachable minimum area -> 0 islands, 0% coverage, 0 stitching vias.
    let options = Options { min_island_area_nm2: 5_000_000_000_000_000, ..view(&s).zones()[0].options };
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zone,"options":options,"expected_revision":s.revision()})).unwrap();
    let mut s = poured(s);
    let empty = s.execute(INSPECT_FILL, &json!({})).unwrap();
    let row = &empty["zone_fill"]["result"]["zones"][0];
    assert_eq!(row["islands"], 0);
    assert_eq!(row["coverage_percent"].as_f64().unwrap(), 0.0);
    assert_eq!(row["stitching_vias"], 0);
}

/// A zone outline that partially overlaps the board takes the exact intersection denominator
/// branch (on-board outline area) rather than full outline area or full board area.
#[test]
fn coverage_clips_partially_overlapping_outline_to_board_area() {
    use crate::{
        ADD_DRAWING, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL,
        board::{setup::LayerPurpose, update::INITIALIZE_BASELINE},
    };
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut symbols = Vec::new();
    for i in 0..2_i64 {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":i * 10_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        s.apply(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":25_000_000 + i * 8_000_000,"y_nm":25_000_000,"expected_revision":s.revision()}),
        )
        .unwrap();
        symbols.push(symbol);
    }
    s.apply(
        CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    s.apply(INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();

    // Board outline [0..40 mm, 0..30 mm] (1200 mm^2); footprints sit far away at (25..33 mm, 25 mm).
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let board_rect = [[0, 0], [40_000_000, 0], [40_000_000, 30_000_000], [0, 30_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_DRAWING, &json!({"layer":outline_layer,"points":board_rect,"closed":true,"expected_revision":s.revision()})).unwrap();

    // Zone outline [-10..10 mm, 2..18 mm] (320 mm^2 total): half lies outside the board and half
    // ([0..10 mm, 2..18 mm] = 160 mm^2) lies inside, far from footprints and three of the four edges.
    let top = copper_layers(&s)[0];
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let target = json!({"kind":"derived","anchor":registry["nets"].as_array().unwrap()[0]["anchor"]});
    let partial = [[-10_000_000, 2_000_000], [10_000_000, 2_000_000], [10_000_000, 18_000_000], [-10_000_000, 18_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let options = Options { connection: Connection::Solid, ..Options::default() };
    s.apply(ADD_ZONE, &json!({"layer":top,"target":target,"points":partial,"options":options,"expected_revision":s.revision()})).unwrap();

    let mut s = poured(s);
    let board = super::super::board_region(view(&s)).unwrap();
    let board_bounds = board.bounds_nm().unwrap();
    let outline = super::super::zone_material(&view(&s).zones()[0]).unwrap();
    let outline_bounds = outline.bounds_nm().unwrap();
    assert!(!board.covers_box(outline_bounds).unwrap(), "partial outline must not lie inside the board");
    assert!(!outline.covers_box(board_bounds).unwrap(), "partial outline must not enclose the board box");

    // Only the x = 0 board edge trims the on-board 10 mm x 16 mm overlap by `edge_clearance_nm`.
    let edge_mm = view(&s).effective_rules().values.edge_clearance_nm as f64 / 1_000_000.0;
    let expected_cov = ((10.0 - edge_mm) / 10.0) * 100.0;
    let report = s.execute(INSPECT_FILL, &json!({})).unwrap();
    let cov = report["zone_fill"]["result"]["zones"][0]["coverage_percent"].as_f64().unwrap();
    assert!(
        (cov - expected_cov).abs() <= 0.1,
        "partial overlap must divide by clipped 160 mm^2 on-board area: expected {expected_cov:.3}%, got {cov:.3}%"
    );
}

/// Physical stitching requires contact with the via's plated copper annulus (outer pad minus
/// drill bore), not the drill bore alone: copper strictly inside the bore counts as 0, off-center
/// annulus overlap counts as 1, and one via touching multiple retained islands of the same zone
/// counts once, with exact parity between `summarize_fill` and `pcb.inspect_zone_fill`.
#[test]
fn stitching_vias_require_annulus_contact_and_deduplicate_across_islands() {
    use crate::{
        ADD_DRAWING, ADD_VIA, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL,
        board::{setup::LayerPurpose, update::INITIALIZE_BASELINE},
    };
    use pcbcraft_geometry::planar::{Operation, Regions};

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut symbols = Vec::new();
    for i in 0..2_i64 {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":i * 10_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        s.apply(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":5_000_000 + i * 30_000_000,"y_nm":25_000_000,"expected_revision":s.revision()}),
        )
        .unwrap();
        symbols.push(symbol);
    }
    s.apply(
        CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    s.apply(INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();

    // Two board outline islands separated by a 0.4 mm gap at x = [29.8, 30.2] mm so the third
    // pour splits cleanly into two islands bridged by one shared via's plated annulus.
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let left_board = [[0, 0], [29_800_000, 0], [29_800_000, 30_000_000], [0, 30_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let right_board = [[30_200_000, 0], [40_000_000, 0], [40_000_000, 30_000_000], [30_200_000, 30_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_DRAWING, &json!({"layer":outline_layer,"points":left_board,"closed":true,"expected_revision":s.revision()})).unwrap();
    s.apply(ADD_DRAWING, &json!({"layer":outline_layer,"points":right_board,"closed":true,"expected_revision":s.revision()})).unwrap();

    let top = copper_layers(&s)[0];
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let target = json!({"kind":"derived","anchor":registry["nets"].as_array().unwrap()[0]["anchor"]});

    let base_options = Options {
        connection: Connection::Solid,
        remove_unconnected_islands: false,
        min_island_area_nm2: 0,
        min_unconnected_island_area_nm2: 0,
        ..Options::default()
    };

    // 1. Bore-only negative: via at (6, 8) mm has outer radius 1.0 mm and bore radius 0.6 mm.
    // The 0.6 x 0.6 mm copper square covers the bore center (max corner distance 0.424 mm < 0.6 mm)
    // without reaching the annular ring -> must report 0 stitching vias.
    let bore_zone_pts =
        [[5_700_000, 7_700_000], [6_300_000, 7_700_000], [6_300_000, 8_300_000], [5_700_000, 8_300_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let bore_options = Options { priority: 10, ..base_options };
    s.apply(ADD_ZONE, &json!({"layer":top,"target":target,"points":bore_zone_pts,"options":bore_options,"expected_revision":s.revision()})).unwrap();
    let zone_bore = view(&s).zones().iter().find(|z| z.options.priority == 10).unwrap().id;
    s.apply(
        ADD_VIA,
        &json!({"at":{"x_nm":6_000_000,"y_nm":8_000_000},"target":target,"via_diameter_nm":2_000_000,"via_drill_nm":1_200_000,"expected_revision":s.revision()}),
    )
    .unwrap();

    // 2. Off-center annulus positive: via at (12, 8) mm has outer radius 1.0 mm (x in [11, 13] mm)
    // and bore radius 0.6 mm (x in [11.4, 12.6] mm). The pour starts at x = 12.75 mm, so the via
    // center and bore stay outside the pour while the annular ring overlaps [12.75, 13.0] mm -> 1.
    let annulus_zone_pts = [[12_750_000, 4_000_000], [18_000_000, 4_000_000], [18_000_000, 12_000_000], [12_750_000, 12_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let annulus_options = Options { priority: 8, ..base_options };
    s.apply(ADD_ZONE, &json!({"layer":top,"target":target,"points":annulus_zone_pts,"options":annulus_options,"expected_revision":s.revision()}))
        .unwrap();
    let zone_annulus = view(&s).zones().iter().find(|z| z.options.priority == 8).unwrap().id;
    s.apply(
        ADD_VIA,
        &json!({"at":{"x_nm":12_000_000,"y_nm":8_000_000},"target":target,"via_diameter_nm":2_000_000,"via_drill_nm":1_200_000,"expected_revision":s.revision()}),
    )
    .unwrap();

    // 3. Multi-island single-via dedup: the board-outline split at x = [29.8, 30.2] mm divides
    // this zone into two islands. One via at (30, 9) mm (outer radius 1.3 mm, bore radius 0.2 mm)
    // overlaps both islands through its annulus and must be counted once.
    let dedup_zone_pts = [[22_000_000, 4_000_000], [38_000_000, 4_000_000], [38_000_000, 14_000_000], [22_000_000, 14_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let dedup_options = Options { priority: 6, ..base_options };
    s.apply(ADD_ZONE, &json!({"layer":top,"target":target,"points":dedup_zone_pts,"options":dedup_options,"expected_revision":s.revision()}))
        .unwrap();
    let zone_dedup = view(&s).zones().iter().find(|z| z.options.priority == 6).unwrap().id;
    s.apply(
        ADD_VIA,
        &json!({"at":{"x_nm":30_000_000,"y_nm":9_000_000},"target":target,"via_diameter_nm":2_600_000,"via_drill_nm":400_000,"expected_revision":s.revision()}),
    )
    .unwrap();

    let mut s = poured(s);
    let revision = s.revision();
    let undo_before = s.available("edit.undo");
    let docs_before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();

    let fill = view(&s).filled_zones().unwrap().unwrap();
    let bore_fill = fill.zones.iter().find(|z| z.id == zone_bore).unwrap();
    assert_eq!(bore_fill.islands.len(), 1);
    assert_eq!(
        bore_fill.islands[0].region.contains([6_000_000, 8_000_000]).unwrap(),
        Some(true),
        "bore-only island must cover the via center so the test guards against center-only checks"
    );

    let annulus_fill = fill.zones.iter().find(|z| z.id == zone_annulus).unwrap();
    assert_eq!(annulus_fill.islands.len(), 1);
    assert_eq!(
        annulus_fill.islands[0].region.contains([12_000_000, 8_000_000]).unwrap(),
        Some(false),
        "off-center annulus island must not contain the via center"
    );

    let dedup_fill = fill.zones.iter().find(|z| z.id == zone_dedup).unwrap();
    assert_eq!(dedup_fill.islands.len(), 2, "board-outline split must produce two islands");
    let dedup_annulus = Regions::circular_ring([30_000_000, 9_000_000], 750_000.0, 550_000.0).unwrap();
    for (index, island) in dedup_fill.islands.iter().enumerate() {
        assert!(
            !island.region.boolean(&dedup_annulus, Operation::Intersection).unwrap().is_empty(),
            "dedup island {index} must physically intersect the shared via's annulus"
        );
    }

    let summary = super::summarize_fill(view(&s), &fill).unwrap();
    let report = s.execute(INSPECT_FILL, &json!({})).unwrap();
    let zones = report["zone_fill"]["result"]["zones"].as_array().unwrap();
    assert_eq!(summary.len(), 3);
    assert_eq!(zones.len(), 3);

    for (id, expected_islands, expected_vias) in [(zone_bore, 1_usize, 0_usize), (zone_annulus, 1, 1), (zone_dedup, 2, 1)] {
        let metric = summary.iter().find(|m| m.id == id).unwrap();
        let row = zones.iter().find(|z| z["id"] == json!(id)).unwrap();
        assert_eq!(metric.islands, expected_islands);
        assert_eq!(metric.stitching_vias, expected_vias);
        assert_eq!(row["islands"].as_u64().unwrap() as usize, metric.islands);
        assert_eq!(row["stitching_vias"].as_u64().unwrap() as usize, metric.stitching_vias);
        assert_eq!(row["priority"].as_u64().unwrap() as u16, metric.priority);
        assert!((row["coverage_percent"].as_f64().unwrap() - metric.coverage_percent).abs() < 1e-9);
    }

    assert_eq!(s.revision(), revision);
    assert_eq!(s.available("edit.undo"), undo_before);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), docs_before);
}

/// Pour coverage on a circular board uses the exact authored circle area (and its exact
/// intersection with a partial zone) rather than the chord polygon or the 500 nm sub-micron
/// fill stock inset.
#[test]
fn coverage_on_circular_board_uses_exact_circle_area_even_below_one_micron() {
    use crate::{
        SET_DRAWING, SET_RULES,
        board::{arc::Direction, drawing::DrawingArc, rules::Values},
    };

    let mut s = fixture(Connection::Solid, 0);
    let drawing = view(&s).drawings().into_iter().find(|d| d.closed).unwrap().id;
    let zone = view(&s).zones()[0].id;
    let r = 10_000_000_i64;
    let circle_pts = [Point { x_nm: -r, y_nm: 0 }, Point { x_nm: r, y_nm: 0 }];
    let circle_arcs = [0, 1].map(|edge| DrawingArc { edge, center: Point { x_nm: 0, y_nm: 0 }, direction: Direction::Clockwise });
    s.apply(SET_DRAWING, &json!({"drawing":drawing,"points":circle_pts,"closed":true,"arcs":circle_arcs,"expected_revision":s.revision()})).unwrap();

    // Oversized zone strictly enclosing the 10 mm circle -> denominator must be exact π r².
    let oversized = [[-15_000_000, -15_000_000], [15_000_000, -15_000_000], [15_000_000, 15_000_000], [-15_000_000, 15_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let options = Options { remove_unconnected_islands: false, ..view(&s).zones()[0].options };
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zone,"points":oversized,"options":options,"expected_revision":s.revision()})).unwrap();

    let exact_circle_area = std::f64::consts::PI * (r as f64) * (r as f64);
    for edge_clearance_nm in [250_000_i64, 500, 0] {
        s.apply(
            SET_RULES,
            &json!({"board":view(&s).target.board,"rules":Values { edge_clearance_nm, ..Values::default() },"expected_revision":s.revision()}),
        )
        .unwrap();
        s = poured(s);
        let v = view(&s);
        let board = super::super::board_region(v).unwrap();
        let board_area = board.area().unwrap().value_nm2;
        assert!((board_area - exact_circle_area).abs() < 1e3, "clearance={edge_clearance_nm}: exact board area {board_area} != {exact_circle_area}");

        let fill = v.filled_zones().unwrap().unwrap();
        let filled_area: f64 = fill.zones[0].islands.iter().map(|island| island.region.area().unwrap().value_nm2.max(0.0)).sum();
        let expected_cov = (filled_area / exact_circle_area) * 100.0;
        let summary = super::summarize_fill(v, &fill).unwrap();
        let report = s.execute(INSPECT_FILL, &json!({})).unwrap();
        let reported_cov = report["zone_fill"]["result"]["zones"][0]["coverage_percent"].as_f64().unwrap();
        assert!(
            (summary[0].coverage_percent - expected_cov).abs() < 1e-6,
            "clearance={edge_clearance_nm}: coverage {:.9}% != exact {:.9}%",
            summary[0].coverage_percent,
            expected_cov
        );
        assert!((reported_cov - summary[0].coverage_percent).abs() < 1e-9);
    }

    // Partially overlapping zone covering the left half of the circle -> denominator is exact π r² / 2.
    let left_half = [[-15_000_000, -15_000_000], [0, -15_000_000], [0, 15_000_000], [-15_000_000, 15_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zone,"points":left_half,"expected_revision":s.revision()})).unwrap();
    s = poured(s);
    let v = view(&s);
    let fill = v.filled_zones().unwrap().unwrap();
    let filled_area: f64 = fill.zones[0].islands.iter().map(|island| island.region.area().unwrap().value_nm2.max(0.0)).sum();
    let expected_half_cov = (filled_area / (exact_circle_area / 2.0)) * 100.0;
    let summary = super::summarize_fill(v, &fill).unwrap();
    assert!(
        (summary[0].coverage_percent - expected_half_cov).abs() < 1e-5,
        "half-circle coverage {:.9}% != exact {:.9}%",
        summary[0].coverage_percent,
        expected_half_cov
    );
}
