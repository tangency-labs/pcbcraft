use super::{INSPECT_REGION, Rect};
use crate::{
    ADD_TRACKS, CommandError, Session,
    board::{
        setup::LayerPurpose,
        track::tests::{copper_layers, routed_fixture, view},
    },
    schematic::Point,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// One millimetre in nanometres.
const MM: i64 = 1_000_000;

fn rect() -> Rect {
    Rect { min: (0., 0.), max: (10., 10.) }
}

fn mm(x: f64, y: f64) -> Point {
    Point { x_nm: (x * MM as f64).round() as i64, y_nm: (y * MM as f64).round() as i64 }
}

fn bounds(min: Point, max: Point) -> Value {
    json!({"min": min, "max": max})
}

/// Add one 0.2 mm straight track and return its UUID, found by its ends.
fn track(session: &mut Session, layer: Uuid, a: Point, b: Point) -> Uuid {
    session.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":200_000,"points":[a,b],"expected_revision":session.revision()})).unwrap();
    view(session).tracks().iter().find(|t| (t.start, t.end) == (a, b) || (t.start, t.end) == (b, a)).unwrap().id
}

/// Run the region query through the shared command path.
fn query(session: &mut Session, params: Value) -> Result<Value, CommandError> {
    session.execute(INSPECT_REGION, &params)
}

/// IDs of the returned records of one kind.
fn ids(reply: &Value, kind: &str) -> BTreeSet<String> {
    reply["region"]["objects"].as_array().unwrap().iter().filter(|o| o["kind"] == kind).map(|o| o["id"].as_str().unwrap().to_owned()).collect()
}

/// Stable key of a record across kinds: pads are keyed by footprint and number.
fn key(object: &Value) -> String {
    match object["id"].as_str() {
        Some(id) => format!("{}:{id}", object["kind"]),
        None => format!("pad:{}:{}", object["footprint"], object["pad"]),
    }
}

#[test]
fn segment_distance_covers_crossing_corner_and_parallel_cases() {
    let r = rect();
    assert_eq!(r.distance_to_segment((-5., 5.), (15., 5.)), 0.);
    assert_eq!(r.distance_to_segment((2., 2.), (3., 3.)), 0.);
    assert_eq!(r.distance_to_segment((-5., 12.), (15., 12.)), 2.);
    // Diagonal passing a corner: the nearest approach is to the corner (10, 10).
    let d = r.distance_to_segment((12., 10.), (10., 12.));
    assert!((d - 2f64.sqrt()).abs() < 1e-9);
    assert_eq!(r.distance_to_segment((13., -1.), (13., 11.)), 3.);
}

#[test]
fn point_distance_and_box_relations() {
    let r = rect();
    assert_eq!(r.distance_to_point((5., 5.)), 0.);
    assert_eq!(r.distance_to_point((13., 14.)), 5.);
    assert!(r.contains([1., 1., 9., 9.]));
    assert!(!r.contains([1., 1., 11., 9.]));
    assert!(r.meets([10., 10., 20., 20.]));
    assert!(!r.meets([10.5, 0., 20., 20.]));
}

/// Inside, crossing and outside copper is told apart by its real extent: a track whose
/// bounding box meets a corner but whose copper does not is left out, and copper reaching in
/// by its half width alone is included. Layer and kind filters narrow the same result.
#[test]
fn selects_inside_and_crossing_copper_with_layer_and_kind_filters() {
    let mut session = routed_fixture();
    let [front, back] = copper_layers(&session)[..] else { panic!() };
    let inside = track(&mut session, front, mm(202., 202.), mm(204., 202.));
    let crossing = track(&mut session, front, mm(208., 205.), mm(215., 205.));
    let outside = track(&mut session, front, mm(220., 220.), mm(225., 220.));
    let by_width = track(&mut session, front, mm(202., 210.05), mm(204., 210.05));
    let beyond_width = track(&mut session, front, mm(202., 210.2), mm(204., 210.2));
    let diagonal = track(&mut session, front, mm(212., 209.), mm(209., 212.));
    let on_back = track(&mut session, back, mm(202., 207.), mm(204., 207.));
    session.apply(crate::ADD_VIA, &json!({"at":mm(206., 206.),"expected_revision":session.revision()})).unwrap();
    let via = view(&session).vias().iter().find(|v| v.at == mm(206., 206.)).unwrap().id.to_string();
    let region = bounds(mm(200., 200.), mm(210., 210.));

    let all = query(&mut session, json!({"bounds":region})).unwrap();
    let tracks = ids(&all, "track");
    let expected: BTreeSet<_> = [inside, crossing, by_width, on_back].iter().map(Uuid::to_string).collect();
    assert_eq!(tracks, expected);
    for absent in [outside, beyond_width, diagonal] {
        assert!(!tracks.contains(&absent.to_string()));
    }
    assert_eq!(ids(&all, "via"), BTreeSet::from([via.clone()]));
    let relation = |id: Uuid| all["region"]["objects"].as_array().unwrap().iter().find(|o| o["id"] == json!(id)).unwrap()["relation"].clone();
    assert_eq!(relation(inside), "inside");
    assert_eq!(relation(crossing), "crossing");
    assert_eq!(relation(by_width), "crossing");
    assert_eq!(all["region"]["next"], Value::Null);
    assert_eq!(all["region"]["total"], all["region"]["returned"]);

    let front_only = query(&mut session, json!({"bounds":region,"layer":front})).unwrap();
    assert!(!ids(&front_only, "track").contains(&on_back.to_string()));
    assert!(ids(&front_only, "track").contains(&inside.to_string()));
    assert_eq!(ids(&front_only, "via"), BTreeSet::from([via.clone()]), "a through via spans every copper layer");

    let vias = query(&mut session, json!({"bounds":region,"kinds":["vias"]})).unwrap();
    assert_eq!(vias["region"]["returned"], 1);
    assert_eq!(vias["region"]["objects"][0]["kind"], "via");
    assert_eq!(vias["region"]["kinds"], json!(["vias"]));

    // Pads of the placed fixture parts are found around their own centres.
    let pad = view(&session).footprints().flat_map(|f| f.pads).find(|p| p.copper.is_some()).unwrap();
    let around = bounds(pad.center, pad.center);
    let pads = query(&mut session, json!({"bounds":around,"kinds":["pads","footprints"]})).unwrap();
    let objects = pads["region"]["objects"].as_array().unwrap();
    assert!(objects.iter().any(|o| o["kind"] == "pad" && o["pad"] == pad.number.as_str() && o["center"] == json!(pad.center)));
    assert!(objects.iter().any(|o| o["kind"] == "footprint"));
    assert_eq!(objects[0]["kind"], "footprint", "footprints come before pads");
}

/// Pages of one revision partition the full ordered result, and a continuation from an older
/// revision is refused as stale.
#[test]
fn pages_partition_the_result_and_refuse_a_stale_continuation() {
    let mut session = routed_fixture();
    let front = copper_layers(&session)[0];
    for i in 0..40 {
        let y = 230. + i as f64;
        track(&mut session, front, mm(230., y), mm(231., y));
    }
    let region = bounds(mm(229., 229.), mm(232., 275.));
    let full = query(&mut session, json!({"bounds":region,"limit":1000})).unwrap();
    let full_keys: Vec<_> = full["region"]["objects"].as_array().unwrap().iter().map(key).collect();
    assert_eq!(full_keys.len(), 40);

    let mut keys = Vec::new();
    let mut params = json!({"bounds":region,"limit":7});
    let mut pages = 0;
    loop {
        let page = query(&mut session, params.clone()).unwrap();
        pages += 1;
        assert!(page["region"]["returned"].as_u64().unwrap() <= 7);
        keys.extend(page["region"]["objects"].as_array().unwrap().iter().map(key));
        let Some(next) = page["region"]["next"].as_object() else { break };
        assert_eq!(next["expected_revision"], page["revision"]);
        params["offset"] = next["offset"].clone();
        params["expected_revision"] = next["expected_revision"].clone();
    }
    assert_eq!(pages, 6);
    assert_eq!(keys, full_keys, "pages concatenate to the full result in the same order");
    assert_eq!(keys.iter().collect::<BTreeSet<_>>().len(), keys.len(), "no record appears twice");

    let first = query(&mut session, json!({"bounds":region,"limit":7})).unwrap();
    let next = first["region"]["next"].clone();
    track(&mut session, front, mm(240., 280.), mm(241., 280.));
    let stale = query(&mut session, json!({"bounds":region,"limit":7,"offset":next["offset"],"expected_revision":next["expected_revision"]}));
    assert!(matches!(stale, Err(CommandError::StaleRevision { current }) if current == session.revision()), "{stale:?}");
    let unanchored = query(&mut session, json!({"bounds":region,"offset":7}));
    assert!(matches!(unanchored, Err(CommandError::InvalidParams(_))), "{unanchored:?}");
}

/// Dense copper is split into pages that each stay within the byte budget, so a default page
/// is far below the agent's ~50,000-character working limit and the live reply limit.
#[test]
fn dense_copper_stays_within_the_byte_budget() {
    let mut session = routed_fixture();
    let front = copper_layers(&session)[0];
    for row in 0..3 {
        let y = 300. + 3. * row as f64;
        let points: Vec<_> = (0..201).map(|i| mm(300. + 0.5 * i as f64, if i % 2 == 0 { y } else { y + 1. })).collect();
        session.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":200_000,"points":points,"expected_revision":session.revision()})).unwrap();
    }
    let region = bounds(mm(299., 299.), mm(401., 310.));
    let default = query(&mut session, json!({"bounds":region,"limit":1000})).unwrap();
    assert_eq!(default["region"]["total"], 600);
    let bytes = default["region"]["bytes"].as_u64().unwrap();
    assert!(bytes <= super::DEFAULT_MAX_BYTES, "{bytes}");
    let reply = serde_json::to_vec(&default).unwrap().len() as u64;
    assert!(reply <= super::DEFAULT_MAX_BYTES + 1024, "{reply}");
    assert!(default["region"]["next"].is_object());

    let small = query(&mut session, json!({"bounds":region,"limit":1000,"max_bytes":super::MIN_MAX_BYTES})).unwrap();
    assert!(small["region"]["bytes"].as_u64().unwrap() <= super::MIN_MAX_BYTES);
    assert!(small["region"]["returned"].as_u64().unwrap() < default["region"]["returned"].as_u64().unwrap());
}

/// Unknown boards, inverted or malformed bounds, non-copper layers and unknown kinds are
/// refused before any data is gathered.
#[test]
fn refuses_unknown_board_invalid_bounds_layer_and_kind() {
    let mut session = routed_fixture();
    let region = bounds(mm(0., 0.), mm(10., 10.));
    let unknown = query(&mut session, json!({"board":Uuid::from_u128(7),"bounds":region}));
    assert!(matches!(unknown, Err(CommandError::NotFound(_))), "{unknown:?}");
    let inverted = query(&mut session, json!({"bounds":bounds(mm(10., 0.), mm(0., 10.))}));
    assert!(matches!(inverted, Err(CommandError::InvalidParams(_))), "{inverted:?}");
    let missing = query(&mut session, json!({"bounds":{"min":mm(0., 0.)}}));
    assert!(matches!(missing, Err(CommandError::InvalidParams(_))), "{missing:?}");
    let outline = view(&session).setup().unwrap().layers().iter().find(|l| l.purpose != LayerPurpose::Copper).unwrap().id;
    let layer = query(&mut session, json!({"bounds":region,"layer":outline}));
    assert!(matches!(layer, Err(CommandError::InvalidParams(_))), "{layer:?}");
    let kind = query(&mut session, json!({"bounds":region,"kinds":["silkscreen"]}));
    assert!(matches!(kind, Err(CommandError::InvalidParams(_))), "{kind:?}");
    let limit = query(&mut session, json!({"bounds":region,"limit":0}));
    assert!(matches!(limit, Err(CommandError::InvalidParams(_))), "{limit:?}");
}

/// The query publishes no revision and adds no history step.
#[test]
fn inspection_is_read_only() {
    let mut session = routed_fixture();
    let front = copper_layers(&session)[0];
    track(&mut session, front, mm(202., 202.), mm(204., 202.));
    let (revision, undo, redo) = (session.revision(), session.undo.len(), session.redo.len());
    let reply = query(&mut session, json!({"bounds":bounds(mm(-500., -500.), mm(500., 500.))})).unwrap();
    assert_eq!(reply["revision"], revision);
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), (revision, undo, redo));
    assert!(crate::is_read_command(INSPECT_REGION));
}

/// One focused sample for #579: a region page of a large synthetic board against the full
/// project inspection. Run explicitly with `--ignored --nocapture`; timings are one sample.
#[test]
#[ignore = "measurement, run explicitly"]
fn measure_region_page_against_full_inspection() {
    let mut session = routed_fixture();
    let front = copper_layers(&session)[0];
    // 20 rows of 250 zigzag tracks: 5000 tracks over a 125 mm × 100 mm area.
    for row in 0..20 {
        let y = 300. + 5. * row as f64;
        let points: Vec<_> = (0..251).map(|i| mm(300. + 0.5 * i as f64, if i % 2 == 0 { y } else { y + 1. })).collect();
        session.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":200_000,"points":points,"expected_revision":session.revision()})).unwrap();
    }
    let started = std::time::Instant::now();
    let full = serde_json::to_vec(&session.inspect()).unwrap();
    let full_time = started.elapsed();
    let region = bounds(mm(320., 320.), mm(330., 330.));
    let started = std::time::Instant::now();
    let page = query(&mut session, json!({"bounds":region})).unwrap();
    let page_time = started.elapsed();
    let page_bytes = serde_json::to_vec(&page).unwrap().len();
    let mut calls = 1;
    let mut params = json!({"bounds":region});
    let mut reply = page.clone();
    while let Some(next) = reply["region"]["next"].as_object().cloned() {
        params["offset"] = next["offset"].clone();
        params["expected_revision"] = next["expected_revision"].clone();
        reply = query(&mut session, params.clone()).unwrap();
        calls += 1;
    }
    eprintln!(
        "tracks={} full_inspection_bytes={} full_inspection_ms={:.2} region_total={} region_first_page_bytes={} region_first_page_ms={:.2} region_calls={}",
        view(&session).tracks().len(),
        full.len(),
        full_time.as_secs_f64() * 1e3,
        page["region"]["total"],
        page_bytes,
        page_time.as_secs_f64() * 1e3,
        calls
    );
}

/// Pads and footprints are selected and reported by their effective copper: a larger opposite
/// land reaches a strip the default land does not, only on its own layer, and once that
/// override omits copper the pad no longer meets the strip or the omitted layer.
#[test]
fn pads_use_effective_layer_copper_including_overrides_and_omissions() {
    use crate::board::padstack::{LayerFeature, SET_PAD_PROPERTIES, tests::route_edit_fixture};

    let mut session = route_edit_fixture();
    let footprint = view(&session).footprints().next().unwrap();
    let id = footprint.id.clone();
    let pad = &footprint.pads[0];
    let super::CopperLayers::Resolved { layers: order, .. } = pad.copper_layers.clone().unwrap() else { panic!("resolved copper") };
    let (front, back) = (order[0], *order.last().unwrap());
    let default = pad.default_copper_land().unwrap();
    let opposite = pad.copper_land_on(back).unwrap();
    assert!(opposite.size_nm.0 > default.size_nm.0, "the fixture's opposite land is the larger one");
    // A thin strip beside the pad on the side away from pad 2, beyond the 1.5 mm default
    // circle and inside the 2.5 mm opposite square.
    let c = pad.center;
    let away = footprint.pads[1].center;
    let (dx, dy) = (away.x_nm - c.x_nm, away.y_nm - c.y_nm);
    let strip = if dx.abs() >= dy.abs() {
        let x = c.x_nm - dx.signum() * 1_025_000;
        json!({"min":{"x_nm":x - 25_000,"y_nm":c.y_nm - 50_000},"max":{"x_nm":x + 25_000,"y_nm":c.y_nm + 50_000}})
    } else {
        let y = c.y_nm - dy.signum() * 1_025_000;
        json!({"min":{"x_nm":c.x_nm - 50_000,"y_nm":y - 25_000},"max":{"x_nm":c.x_nm + 50_000,"y_nm":y + 25_000}})
    };
    let pads_in = |session: &mut Session, params: Value| -> Vec<Value> {
        let reply = query(session, params).unwrap();
        reply["region"]["objects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|o| o["kind"] == "pad" && o["footprint"] == json!(id) && o["pad"] == "1")
            .cloned()
            .collect()
    };
    let footprint_in = |session: &mut Session, params: Value| -> bool {
        let reply = query(session, params).unwrap();
        reply["region"]["objects"].as_array().unwrap().iter().any(|o| o["kind"] == "footprint" && o["id"] == json!(id))
    };

    let all = pads_in(&mut session, json!({"bounds":strip,"kinds":["pads"]}));
    assert_eq!(all.len(), 1, "every effective land counts without a layer filter");
    assert_eq!(all[0]["corners"], json!(default.corners), "the unfiltered record keeps the default land");
    assert!(
        all[0]["copper_overrides"].as_array().unwrap().iter().any(|o| o["layer"] == json!(back) && o["land"]["corners"] == json!(opposite.corners))
    );
    assert!(footprint_in(&mut session, json!({"bounds":strip,"kinds":["footprints"]})));
    assert!(pads_in(&mut session, json!({"bounds":strip,"kinds":["pads"],"layer":front})).is_empty());
    assert!(!footprint_in(&mut session, json!({"bounds":strip,"kinds":["footprints"],"layer":front})));
    let on_back = pads_in(&mut session, json!({"bounds":strip,"kinds":["pads"],"layer":back}));
    assert_eq!(on_back.len(), 1);
    assert_eq!(on_back[0]["corners"], json!(opposite.corners), "a filtered record reports that layer's land");
    assert!(footprint_in(&mut session, json!({"bounds":strip,"kinds":["footprints"],"layer":back})));

    let mut properties = view(&session).pad_properties(&id, "1").unwrap().effective.clone();
    properties.adopt_legacy_stack();
    properties.pad_stack.as_mut().unwrap().copper[0].feature = LayerFeature::Omitted;
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":id,"pad":"1","properties":properties,"expected_revision":session.revision()})).unwrap();
    assert!(view(&session).footprint(&id).unwrap().pads[0].copper_land_on(back).is_none());
    let around = bounds(c, c);
    assert!(pads_in(&mut session, json!({"bounds":around,"kinds":["pads"],"layer":back})).is_empty(), "omitted copper is not on the layer");
    assert!(!footprint_in(&mut session, json!({"bounds":around,"kinds":["footprints"],"layer":back})));
    assert_eq!(pads_in(&mut session, json!({"bounds":around,"kinds":["pads"],"layer":front})).len(), 1);
    assert!(pads_in(&mut session, json!({"bounds":strip,"kinds":["pads"]})).is_empty(), "an omission adds no copper");
    let unfiltered = pads_in(&mut session, json!({"bounds":around,"kinds":["pads"]}));
    assert!(unfiltered[0]["copper_overrides"].as_array().unwrap().iter().any(|o| o["layer"] == json!(back) && o["land"].is_null()));
}

/// A board with active teardrops is refused before any record is selected, like the other
/// copper reads, instead of answering a page with unresolved nets.
#[test]
fn refuses_a_board_with_teardrops() {
    use crate::board::teardrop::{Length, Parameters, Record};

    let mut session = routed_fixture();
    let front = copper_layers(&session)[0];
    let at = mm(250., 250.);
    session.apply(crate::ADD_VIA, &json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()})).unwrap();
    let end = mm(250.6, 250.);
    session.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":[at,end],"expected_revision":session.revision()})).unwrap();
    let track = view(&session).tracks().iter().find(|t| t.start == at).unwrap().id;
    let board = view(&session);
    let record = Record {
        id: Uuid::from_u128(1),
        via: board.vias().iter().find(|via| via.at == at).unwrap().id,
        track,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    // Store the intent in the snapshot directly: this test is about the read, and the edit
    // command's outline prerequisite is covered by the teardrop tests.
    let mut project = (*session.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut project.board).teardrops.push(record);
    session.open_snapshot(std::sync::Arc::new(project));
    assert!(!view(&session).teardrops().is_empty());
    let refused = query(&mut session, json!({"bounds":bounds(mm(240., 240.), mm(260., 260.))}));
    assert!(matches!(&refused, Err(CommandError::Unavailable(reason)) if reason == crate::board::teardrop::UNSUPPORTED), "{refused:?}");
    let direct = session.region_query(&json!({"bounds":bounds(mm(240., 240.), mm(260., 260.))}));
    assert!(matches!(direct, Err(CommandError::Unavailable(_))), "the query refuses on its own too");
}

/// Pad-owned copper artwork joined to a land extends the pad's copper beyond the land
/// corners; a region touching only that extra copper still finds the pad, and the reported
/// `copper_bounds` covers it.
#[test]
fn pads_include_pad_owned_copper_beyond_the_land_corners() {
    use crate::{
        board::{
            definition::USER_ARTWORK_FORMAT,
            user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
        },
        library_graphics::{Fill, Geometry, Graphic},
    };
    use std::sync::Arc;

    let mut session = routed_fixture();
    let footprint = view(&session).footprints().next().unwrap().id;
    let mut snapshot = session.snapshot().unwrap();
    let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    let key = physical.footprints()[0].key().unwrap();
    let mut definition = physical.definitions[&key].as_ref().clone();
    let pad = definition.pads.iter().find(|pad| pad.number == "1").unwrap().center;
    definition.revision += 1;
    definition.format = USER_ARTWORK_FORMAT.into();
    // A 0.2 mm wide strap from the land's centre 3 mm outward, joined to the land.
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number: "1".into() } },
        shape: Graphic {
            geometry: Geometry::Rectangle {
                min: Point { x_nm: pad.x_nm - 100_000, y_nm: pad.y_nm },
                max: Point { x_nm: pad.x_nm + 100_000, y_nm: pad.y_nm + 3_000_000 },
            },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    physical.footprints[0].definition_revision = definition.revision;
    physical.definitions.insert((key.0, key.1, definition.revision), Arc::new(definition));
    session.open_snapshot(snapshot);

    let placed = view(&session).footprint(&footprint).unwrap();
    assert_eq!(placed.pad_copper_error, None);
    // The strap is compiled into the mounting layer's effective land.
    let front = copper_layers(&session)[0];
    let land = placed.pads.iter().find(|pad| pad.number == "1").unwrap().copper_land_on(front).unwrap();
    let corners = super::points_box(land.corners).unwrap();
    let extent = super::points_box(land.bounds_points()).unwrap();

    let copper_view = view(&session).footprints_for_copper().find(|placed| placed.id == footprint).unwrap();
    assert_eq!(copper_view.pad_copper_error, None);
    assert!(copper_view.graphics.is_empty());
    let copper_land = copper_view.pads.iter().find(|pad| pad.number == "1").unwrap().copper_land_on(front).unwrap();
    assert_eq!(super::points_box(copper_land.bounds_points()), Some(extent));

    // The side where the strap reaches farthest past the land corners.
    let reach = [corners[0] - extent[0], corners[1] - extent[1], extent[2] - corners[2], extent[3] - corners[3]];
    let side = (0..4).max_by(|a, b| reach[*a].total_cmp(&reach[*b])).unwrap();
    assert!(reach[side] > 1_000_000., "the strap extends the copper: {reach:?}");
    let (cx, cy) = (((corners[0] + corners[2]) / 2.) as i64, ((corners[1] + corners[3]) / 2.) as i64);
    let beyond = |edge: f64, sign: f64| (edge + sign * reach[side] / 2.) as i64;
    let at = match side {
        0 => Point { x_nm: beyond(corners[0], -1.), y_nm: cy },
        1 => Point { x_nm: cx, y_nm: beyond(corners[1], -1.) },
        2 => Point { x_nm: beyond(corners[2], 1.), y_nm: cy },
        _ => Point { x_nm: cx, y_nm: beyond(corners[3], 1.) },
    };
    let reply = query(&mut session, json!({"bounds":bounds(at, at),"kinds":["pads","footprints"]})).unwrap();
    let objects = reply["region"]["objects"].as_array().unwrap();
    let found = objects.iter().find(|o| o["kind"] == "pad" && o["footprint"] == json!(footprint) && o["pad"] == "1").expect("the strap's pad");
    assert_eq!(found["copper_bounds"], super::box_json(extent));
    assert!(objects.iter().any(|o| o["kind"] == "footprint" && o["id"] == json!(footprint)));
}
