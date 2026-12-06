use super::*;
use crate::{
    ASSIGN_FOOTPRINT, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_SYMBOL,
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
};

/// Exercise technical layers on both configured boards and legacy boards with assigned parts.
fn session(configured: bool, placed: bool) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true,})).unwrap();
    if configured {
        s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    }
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let component = s.inspect()["project"]["components"][0]["id"].clone();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":definition.library,
        "definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"2","2":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();
    if placed {
        s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":5_000_000,"y_nm":-2_000_000,"expected_revision":s.revision()}))
            .unwrap();
    }
    s
}

/// Commands address the layer UUID, never its display name or position.
fn edge(s: &Session) -> Uuid {
    s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id
}

fn points() -> Value {
    json!([{"x_nm":-20_000_001,"y_nm":-15_000_001},{"x_nm":20_000_002,"y_nm":-15_000_001},{"x_nm":15_000_002,"y_nm":15_000_002}])
}

/// Open and closed geometry survives folders/archives, preserves assignments, and shares history.
#[test]
fn edge_geometry_is_layer_addressed_persistent_and_atomic() {
    for configured in [false, true] {
        for placed in [false, true] {
            let mut s = session(configured, placed);
            let before = encode_documents(s.snapshot().unwrap()).unwrap();
            let old: Value = serde_json::from_slice(&before[&crate::persistence::test_board_path(&before)]).unwrap();
            let layer = edge(&s);
            s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points(),"closed":false,"expected_revision":s.revision()})).unwrap();
            let graphic = s.project().unwrap().boards().next().unwrap().drawings()[0].clone();
            assert_eq!(graphic.layer, layer);
            assert_eq!(s.project().unwrap().boards().next().unwrap().setup().is_some(), configured);
            let after = encode_documents(s.snapshot().unwrap()).unwrap();
            let board: Value = serde_json::from_slice(&after[&crate::persistence::test_board_path(&after)]).unwrap();
            assert_eq!(board["format"], crate::persistence::CURRENT_BOARD_FORMAT);
            assert_eq!(board["assignments"], old["assignments"]);
            assert_eq!(board["footprints"], old["footprints"]);
            for (path, bytes) in &before {
                if !path.ends_with("board.json") {
                    assert_eq!(&after[path], bytes);
                }
            }
            assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);
            assert_eq!(encode_documents(decode_packed(&encode_packed(s.snapshot().unwrap()).unwrap()).unwrap().project).unwrap(), after);
            let revision = s.revision();
            s.apply(SET_DRAWING, &json!({"drawing":graphic.id,"points":graphic.points,"closed":false,"expected_revision":revision})).unwrap();
            assert_eq!(s.revision(), revision);
            s.apply(SET_DRAWING, &json!({"drawing":graphic.id,"points":graphic.points,"closed":true,"expected_revision":revision})).unwrap();
            s.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
            s.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
            s.apply("edit.redo", &json!({})).unwrap();
            s.apply(DELETE_DRAWING, &json!({"drawing":graphic.id,"expected_revision":s.revision()})).unwrap();
            assert!(s.project().unwrap().boards().next().unwrap().drawings().is_empty());
            assert!(crate::persistence::encode(s.snapshot().unwrap()).is_err());
        }
    }
}

/// Unknown/copper layers, stale edits and invalid references are refused without touching history.
#[test]
fn invalid_geometry_and_storage_are_rejected() {
    let mut s = session(true, false);
    let before = s.inspect();
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let layer = edge(&s);
    let copper = s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    let base = json!({"layer":layer,"points":points(),"closed":false,"expected_revision":s.revision()});
    for (key, value) in [
        ("layer", json!(Uuid::from_u128(1))),
        ("layer", json!(copper)),
        ("expected_revision", json!(0)),
        ("points", json!([{"x_nm":0,"y_nm":0},{"x_nm":0,"y_nm":0}])),
        ("board", json!(Uuid::from_u128(1))),
    ] {
        let mut bad = base.clone();
        bad[key] = value;
        assert!(s.apply(ADD_DRAWING, &bad).is_err(), "{bad}");
        assert_eq!(s.inspect(), before);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    }
    s.apply(ADD_DRAWING, &base).unwrap();
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    for wrong_format in [false, true] {
        let mut changed = original.clone();
        let mut board: Value = serde_json::from_slice(&changed[&crate::persistence::test_board_path(&changed)]).unwrap();
        if wrong_format {
            board["format"] = json!("pcbcraft-board/7");
        } else {
            board["graphics"]["items"][0]["layer"] = json!(Uuid::from_u128(1));
        }
        changed.insert(crate::persistence::test_board_path(&changed), serde_json::to_vec(&board).unwrap());
        assert!(decode_documents(&changed).is_err());
    }
}

/// Adding copper later on an empty board preserves the technical layer's existing identity.
#[test]
fn later_stackup_setup_preserves_edge_layer() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true,})).unwrap();
    let layer = edge(&s);
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points(),"closed":true,"expected_revision":s.revision()})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    assert_eq!(edge(&s), layer);
    assert_eq!(s.project().unwrap().boards().next().unwrap().drawings()[0].layer, layer);
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
}

/// Technical-layer widths survive native/clipboard codecs alongside upstream reference
/// overrides, while Undo restores the old format and malformed stroke values are atomic.
#[test]
fn physical_graphics_preserve_widths_reference_overrides_and_history() {
    let mut s = session(true, true);
    let view = s.project().unwrap().boards().next().unwrap();
    let footprint = view.footprints().next().unwrap().id.clone();
    let board = view.target.board;
    let layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Silkscreen).unwrap().id;
    s.apply(
        crate::board::reference::SET_REFERENCE_TEXT,
        &json!({"board":board,"footprint":footprint,"appearance":{"text":"Input"},"expected_revision":s.revision()}),
    )
    .unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&before[&crate::persistence::test_board_path(&before)]).unwrap()["format"],
        crate::persistence::CURRENT_BOARD_FORMAT
    );
    for width in [0, 9_999, 10_000_001] {
        assert!(
            s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points(),"closed":false,"stroke_nm":width,"expected_revision":s.revision()}))
                .is_err()
        );
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points(),"closed":false,"stroke_nm":250_000,"expected_revision":s.revision()})).unwrap();
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&after[&crate::persistence::test_board_path(&after)]).unwrap()["format"],
        crate::persistence::CURRENT_BOARD_FORMAT
    );
    assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);
    let view = s.project().unwrap().boards().next().unwrap();
    let id = view.drawings()[0].id;
    let fragment = crate::board::clipboard::BoardFragment::capture(
        s.project().unwrap(),
        &crate::board::clipboard::BoardSelection { drawings: [id].into(), ..Default::default() },
        false,
    )
    .unwrap();
    let text = fragment.to_text().unwrap();
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["format"], "pcbcraft-clipboard/2");
    assert_eq!(value["drawings"][0]["stroke_nm"], 250_000);
    assert_eq!(crate::board::clipboard::BoardFragment::from_text(&text).unwrap().to_text().unwrap(), text);
    let mut malformed = after.clone();
    let mut value: Value = serde_json::from_slice(&malformed[&crate::persistence::test_board_path(&malformed)]).unwrap();
    value["format"] = json!("pcbcraft-board/15");
    malformed.insert(crate::persistence::test_board_path(&malformed), serde_json::to_vec(&value).unwrap());
    assert!(decode_documents(&malformed).is_err());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// Each visible manufacturing surface receives only its own explicit board artwork;
/// the outline and opposite surfaces remain byte-identical.
#[test]
fn technical_graphics_reach_their_fabrication_layers() {
    let mut s = session(true, false);
    s.apply(ADD_DRAWING, &json!({"layer":edge(&s),"points":points(),"closed":true,"expected_revision":s.revision()})).unwrap();
    for (purpose, label) in [(LayerPurpose::Silkscreen, "Silkscreen_Top"), (LayerPurpose::Mask, "Mask_Top"), (LayerPurpose::Paste, "Paste_Top")] {
        let view = s.project().unwrap().boards().next().unwrap();
        let layer = view.layers().into_iter().find(|l| l.purpose == purpose && l.side == Some(super::super::setup::Side::Front)).unwrap().id;
        let before = view.fabrication_outputs().unwrap();
        s.apply(ADD_DRAWING,&json!({"layer":layer,"points":[{"x_nm":0,"y_nm":0},{"x_nm":1_000_000,"y_nm":0}],"closed":false,"stroke_nm":250_000,"expected_revision":s.revision()})).unwrap();
        let after = s.project().unwrap().boards().next().unwrap().fabrication_outputs().unwrap();
        let changed: Vec<_> = before.iter().zip(&after).filter(|(a, b)| a.contents != b.contents).map(|(_, b)| b.name.as_str()).collect();
        assert_eq!(changed.len(), 1, "{label}: {changed:?}");
        assert!(changed[0].contains(label));
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    }
}

/// Drawing arcs and test-point marks select independent native features of the same board.
#[test]
fn curved_board_format_preserves_pad_and_via_marks_across_clear_and_undo() {
    use crate::board::track::tests::{routed_fixture, view};
    use crate::{ADD_VIA, SET_TEST_POINT};

    let mut s = routed_fixture();
    s.apply(ADD_VIA, &json!({"at":{"x_nm":0,"y_nm":20_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}))
        .unwrap();
    let pad = json!({"kind":"pad","footprint":view(&s).footprints().next().unwrap().id,"pad":"1"});
    let via = json!({"kind":"via","via":view(&s).vias()[0].id});
    let mark = |s: &mut Session, target, purpose, sides| {
        let board = s.project().unwrap().board_target().unwrap().board;
        s.apply(SET_TEST_POINT, &json!({"board":board,"target":target,"purpose":purpose,"sides":sides,"expected_revision":s.revision()})).unwrap();
    };
    mark(&mut s, pad.clone(), "assembly", "top");
    mark(&mut s, via.clone(), "fabrication", "bottom");
    let marks = json!([{"target":pad,"flags":{"assembly":"top"}},{"target":via,"flags":{"fabrication":"bottom"}}]);
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let points = [p(5_000_000, 0), p(0, 5_000_000)];
    s.apply(
        ADD_DRAWING,
        &json!({"layer":edge(&s),"points":points,"closed":false,"expected_revision":s.revision(),
        "arcs":[{"edge":0,"center":p(0,0),"direction":"clockwise"}]}),
    )
    .unwrap();
    let id = view(&s).drawings().into_iter().find(|drawing| !drawing.arcs.is_empty()).unwrap().id;
    let curved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&curved);
    let assert_marks = |docs: &crate::persistence::Documents, version: &str| {
        let board: Value = serde_json::from_slice(&docs[&path]).unwrap();
        assert_eq!(board["format"], version);
        assert_eq!(board["test_points"], marks);
        assert_eq!(&encode_documents(decode_documents(docs).unwrap()).unwrap(), docs);
    };
    assert_marks(&curved, "pcbcraft-board/69");
    s.open_snapshot(decode_documents(&curved).unwrap());
    s.apply(SET_DRAWING, &json!({"drawing":id,"points":points,"closed":false,"arcs":[],"expected_revision":s.revision()})).unwrap();
    let straight = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_marks(&straight, "pcbcraft-board/59");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), curved);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), straight);
}

/// Circular-arc drawing edges enforce the shared 1 nm circle contract, step board storage lazily
/// to pcbcraft-board/69 and board clipboard to pcbcraft-clipboard/14, translate and rotate arc
/// centers on move and paste, include arc extrema in outline bounds, and export native Gerber arcs.
#[test]
fn curved_drawing_validation_format_clipboard_move_and_fabrication() {
    let mut s = session(true, false);
    let layer = edge(&s);
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});

    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_path = crate::persistence::test_board_path(&before);
    assert_eq!(serde_json::from_slice::<Value>(&before[&board_path]).unwrap()["format"], "pcbcraft-board/59");

    // Refuse invalid arc cases without mutating state or bytes:
    // >1 nm off circle, zero radius, zero sweep, out-of-range edge, duplicate edge,
    // positional array forms, unknown fields, and 2-pt closed polyline.
    let bad_cases = [
        (
            json!({"layer":layer,"points":[p(5_000_000, 0),p(0, 5_000_002)],"arcs":[{"edge":0,"center":p(0, 0),"direction":"clockwise"}],"closed":false}),
            "circle",
        ),
        (
            json!({"layer":layer,"points":[p(0, 0),p(5_000_000, 0)],"arcs":[{"edge":0,"center":p(0, 0),"direction":"clockwise"}],"closed":false}),
            "nonzero radius",
        ),
        (
            json!({"layer":layer,"points":[p(5_000_000, 0),p(5_000_001, 0)],"arcs":[{"edge":0,"center":p(0, 0),"direction":"clockwise"}],"closed":false}),
            "nonzero angular sweep",
        ),
        (
            json!({"layer":layer,"points":[p(5_000_000, 0),p(0, 5_000_000)],"arcs":[{"edge":1,"center":p(0, 0),"direction":"clockwise"}],"closed":false}),
            "out of range",
        ),
        (
            json!({"layer":layer,"points":[p(5_000_000, 0),p(0, 5_000_000)],"arcs":[{"edge":0,"center":p(0, 0),"direction":"clockwise"},{"edge":0,"center":p(0, 0),"direction":"counterclockwise"}],"closed":false}),
            "duplicate",
        ),
        (json!({"layer":layer,"points":[p(5_000_000, 0),p(0, 5_000_000)],"arcs":[[0, [0, 0], "clockwise"]],"closed":false}), "circular arc edge"),
        (
            json!({"layer":layer,"points":[p(5_000_000, 0),p(0, 5_000_000)],"arcs":[{"edge":0,"center":[0, 0],"direction":"clockwise"}],"closed":false}),
            "circular arc edge",
        ),
        (
            json!({"layer":layer,"points":[p(5_000_000, 0),p(0, 5_000_000)],"arcs":[{"edge":0,"center":p(0, 0),"direction":"clockwise","extra":1}],"closed":false}),
            "circular arc edge",
        ),
        (json!({"layer":layer,"points":[p(0, 0),p(5_000_000, 0)],"closed":true}), "2–256 bounded distinct consecutive points"),
    ];
    for (mut params, expected_msg) in bad_cases {
        params["expected_revision"] = json!(s.revision());
        let err = s.apply(ADD_DRAWING, &params).unwrap_err().to_string();
        assert!(err.contains(expected_msg), "expected '{expected_msg}' in '{err}' for {params}");
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }

    // Exact 1 nm off-circle boundary is accepted.
    s.apply(
        ADD_DRAWING,
        &json!({"layer":layer,"points":[p(5_000_000, 0),p(0, 5_000_001)],"arcs":[{"edge":0,"center":p(0, 0),"direction":"clockwise"}],"closed":false,"expected_revision":s.revision()}),
    )
    .unwrap();
    let id = s.project().unwrap().boards().next().unwrap().drawings()[0].id;

    // Replace with a 2-point closed circle (two semicircles) centered at (20, 15) mm, r = 5 mm.
    s.apply(
        SET_DRAWING,
        &json!({
            "drawing":id,
            "points":[p(15_000_000, 15_000_000),p(25_000_000, 15_000_000)],
            "arcs":[
                {"edge":1,"center":p(20_000_000, 15_000_000),"direction":"clockwise"},
                {"edge":0,"center":p(20_000_000, 15_000_000),"direction":"clockwise"}
            ],
            "closed":true,
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    // Canonical arc order by edge index.
    assert_eq!(view.drawings()[0].arcs.iter().map(|a| a.edge).collect::<Vec<_>>(), vec![0, 1]);
    // Outline bounds include the vertical cardinal extrema of the circle.
    assert_eq!(view.outline_bounds(), Some((Point { x_nm: 15_000_000, y_nm: 10_000_000 }, Point { x_nm: 25_000_000, y_nm: 20_000_000 })));

    // Fabrication exports the closed curved outline as native Gerber arcs with G75.
    let outputs = view.fabrication_outputs().unwrap();
    let profile = outputs.iter().find(|file| file.name.ends_with("-Outline.gbr")).unwrap();
    assert!(profile.contents.contains("G75*\n"));
    assert_eq!(profile.contents.lines().filter(|line| *line == "G02*").count(), 2);

    // Board storage steps lazily to pcbcraft-board/69 and round-trips byte-identically.
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_doc: Value = serde_json::from_slice(&after[&board_path]).unwrap();
    assert_eq!(board_doc["format"], "pcbcraft-board/69");
    assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);

    // /59 with drawing arcs is refused; /69 without arcs or with explicit empty arcs is refused.
    let mut downgrade = after.clone();
    let mut doc = board_doc.clone();
    doc["format"] = json!("pcbcraft-board/59");
    downgrade.insert(board_path.clone(), serde_json::to_vec(&doc).unwrap());
    let err = decode_documents(&downgrade).unwrap_err();
    assert!(err.contains("pcbcraft-board/69"), "{err}");

    let mut empty_arcs = after.clone();
    let mut doc = board_doc.clone();
    doc["graphics"]["items"][0]["arcs"] = json!([]);
    empty_arcs.insert(board_path.clone(), serde_json::to_vec(&doc).unwrap());
    let err = decode_documents(&empty_arcs).unwrap_err();
    assert!(err.contains("nonempty"), "{err}");

    let mut no_arcs = before.clone();
    let mut doc: Value = serde_json::from_slice(&no_arcs[&board_path]).unwrap();
    doc["format"] = json!("pcbcraft-board/69");
    no_arcs.insert(board_path.clone(), serde_json::to_vec(&doc).unwrap());
    let err = decode_documents(&no_arcs).unwrap_err();
    assert!(err.contains("pcbcraft-board/69"), "{err}");

    // Board clipboard steps to pcbcraft-clipboard/14 and rotates arc centers on paste.
    let fragment = crate::board::clipboard::BoardFragment::capture(
        s.project().unwrap(),
        &crate::board::clipboard::BoardSelection { drawings: [id].into(), ..Default::default() },
        false,
    )
    .unwrap();
    let text = fragment.to_text().unwrap();
    let clip: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(clip["format"], "pcbcraft-clipboard/14");
    assert_eq!(crate::board::clipboard::BoardFragment::from_text(&text).unwrap().to_text().unwrap(), text);

    let mut bad_clip = clip.clone();
    bad_clip["format"] = json!("pcbcraft-clipboard/2");
    let err = crate::board::clipboard::BoardFragment::from_text(&bad_clip.to_string()).unwrap_err().to_string();
    assert!(err.contains("unsupported board clipboard format"), "{err}");

    let mut no_arc_clip = clip.clone();
    no_arc_clip["drawings"][0].as_object_mut().unwrap().remove("arcs");
    let err = crate::board::clipboard::BoardFragment::from_text(&no_arc_clip.to_string()).unwrap_err().to_string();
    assert!(err.contains("unsupported board clipboard format"), "{err}");

    s.apply(crate::board::clipboard::PASTE, &json!({"text":text,"x_nm":40_000_000,"y_nm":15_000_000,"rotation":90,"expected_revision":s.revision()}))
        .unwrap();
    let drawings = s.project().unwrap().boards().next().unwrap().drawings();
    assert_eq!(drawings.len(), 2);
    let pasted = drawings.into_iter().find(|d| d.id != id).unwrap();
    assert_eq!(pasted.arcs.len(), 2);
    assert_eq!(pasted.arcs[0].center, Point { x_nm: 40_000_000, y_nm: 10_000_000 });
    assert!(pasted.points.iter().all(|pt| pt.x_nm == 40_000_000));
    assert_eq!((pasted.points[0].y_nm - pasted.points[1].y_nm).abs(), 10_000_000);

    // Moving a curved drawing translates both vertices and arc centers together.
    s.apply(
        crate::board::movement::MOVE_ITEMS,
        &json!({"items":{"drawings":[id]},"dx_nm":2_000_000,"dy_nm":-1_000_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    let moved = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id == id).unwrap();
    assert_eq!(moved.arcs[0].center, Point { x_nm: 22_000_000, y_nm: 14_000_000 });
    assert_eq!(moved.points[0], Point { x_nm: 17_000_000, y_nm: 14_000_000 });

    // Clearing arcs via set_drawing reverts format lazily; undo/redo restores exact bytes.
    s.apply("edit.undo", &json!({})).unwrap();
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
    s.apply(
        SET_DRAWING,
        &json!({
            "drawing":id,
            "points":[p(15_000_000, 15_000_000),p(25_000_000, 15_000_000),p(20_000_000, 20_000_000)],
            "closed":true,
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let cleared = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&cleared[&board_path]).unwrap()["format"], "pcbcraft-board/59");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), cleared);
    s.apply("edit.undo", &json!({})).unwrap();
    s.apply("edit.undo", &json!({})).unwrap();
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}
/// A configured board with one added mechanical layer, carrying the given open or closed paths.
fn mechanical_paths(paths: &[(&[(i64, i64)], bool)]) -> (Session, Vec<Uuid>) {
    let mut s = session(true, false);
    let mut setup = json!(s.project().unwrap().board_setup().unwrap());
    let layer = Uuid::from_u128(0x6d65_6368);
    setup["layers"].as_array_mut().unwrap().push(json!({"id":layer,"name":"Mechanical 1","purpose":"mechanical"}));
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    s.apply(ADD_DRAWING, &json!({"layer":edge(&s),"points":points(),"closed":true,"expected_revision":s.revision()})).unwrap();
    let mut ids = Vec::new();
    for (path, closed) in paths {
        let before: BTreeSet<_> = s.project().unwrap().boards().next().unwrap().drawings().into_iter().map(|d| d.id).collect();
        let points: Vec<_> = path.iter().map(|(x, y)| json!({"x_nm":x,"y_nm":y})).collect();
        s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":closed,"stroke_nm":150_000,"expected_revision":s.revision()})).unwrap();
        ids.extend(s.project().unwrap().boards().next().unwrap().drawings().into_iter().map(|d| d.id).filter(|id| !before.contains(id)));
    }
    (s, ids)
}

const MM: i64 = 1_000_000;

/// Four separate edges of a square, drawn in mixed directions on a mechanical layer, replace
/// the outline in one undo step; the edges stay and Undo restores the previous bytes.
#[test]
fn closed_mechanical_chain_replaces_outline_in_one_undo_step() {
    let (mut s, ids) = mechanical_paths(&[
        (&[(0, 0), (30 * MM, 0)], false),
        (&[(30 * MM, 20 * MM), (30 * MM, 0)], false),
        (&[(30 * MM, 20 * MM), (0, 20 * MM)], false),
        (&[(0, 0), (0, 20 * MM)], false),
    ]);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let old = s.project().unwrap().boards().next().unwrap().drawings();
    let outline = edge(&s);
    let result = s.execute(SET_OUTLINE_FROM_DRAWINGS, &json!({"drawings":ids,"expected_revision":s.revision()})).unwrap();
    let report = &result["outline_from_drawings"];
    assert_eq!(report["replaced"], json!([old.iter().find(|d| d.layer == outline).unwrap().id]));
    let view = s.project().unwrap().boards().next().unwrap();
    let edges: Vec<_> = view.drawings().into_iter().filter(|d| d.layer == outline).collect();
    assert_eq!(edges.len(), 1);
    assert!(edges[0].closed);
    assert_eq!(edges[0].stroke_nm, Some(150_000));
    let corners: Vec<_> = edges[0].points.iter().map(|p| (p.x_nm, p.y_nm)).collect();
    assert_eq!(corners, [(0, 0), (30 * MM, 0), (30 * MM, 20 * MM), (0, 20 * MM)]);
    assert_eq!(view.outline_bounds(), Some((Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 30 * MM, y_nm: 20 * MM })));
    for id in &ids {
        assert!(view.drawings().iter().any(|d| d.id == *id));
    }
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// An open chain names both unjoined ends, a branch names its point, and outline or unknown
/// sources are refused; none of them changes revision, history or bytes. A dry run reports
/// an outer loop with a closed cut-out and leaves the project untouched.
#[test]
fn open_or_branched_chains_are_refused_with_their_points() {
    let (mut s, ids) = mechanical_paths(&[
        (&[(0, 0), (30 * MM, 0), (30 * MM, 20 * MM)], false),
        (&[(30 * MM, 20 * MM), (0, 20 * MM)], false),
        (&[(0, 20 * MM), (0, MM)], false),
        (&[(30 * MM, 20 * MM), (40 * MM, 20 * MM)], false),
        (&[(10 * MM, 5 * MM), (12 * MM, 5 * MM), (12 * MM, 7 * MM)], true),
    ]);
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let refuse = |s: &mut Session, drawings: Value| {
        let error = s.execute(SET_OUTLINE_FROM_DRAWINGS, &json!({"drawings":drawings,"expected_revision":revision})).unwrap_err();
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
        error.to_string()
    };
    let gap = refuse(&mut s, json!(ids[..3]));
    assert!(gap.contains("(0, 0)") && gap.contains("(0, 1000000)"), "{gap}");
    let branch = refuse(&mut s, json!([ids[0], ids[1], ids[2], ids[3]]));
    assert!(branch.contains("branch at (30000000, 20000000)"), "{branch}");
    let outline = edge_drawing(&s);
    assert!(refuse(&mut s, json!([outline])).contains("Board Outline"));
    assert!(refuse(&mut s, json!([Uuid::from_u128(1)])).contains("unknown board drawing"));
    s.apply(
        SET_DRAWING,
        &json!({"drawing":ids[2],"points":[{"x_nm":0,"y_nm":20 * MM},{"x_nm":0,"y_nm":0}],"closed":false,"expected_revision":s.revision()}),
    )
    .unwrap();
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let dry = s
        .execute(SET_OUTLINE_FROM_DRAWINGS, &json!({"drawings":[ids[0], ids[1], ids[2], ids[4]],"dry_run":true,"expected_revision":revision}))
        .unwrap();
    assert_eq!(dry["outline_from_drawings"]["loops"].as_array().unwrap().len(), 2);
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}

/// Reject non-simple or non-manufacturable topology on both apply and dry-run, leaving
/// the original outline, revision and both history stacks intact.
#[test]
fn invalid_outline_topology_is_refused_without_replacing_the_board() {
    let (mut s, ids) = mechanical_paths(&[
        (&[(0, 0), (10 * MM, 10 * MM), (0, 10 * MM), (10 * MM, 0)], true), // bow-tie
        (&[(0, 0), (5 * MM, 0), (2 * MM, 0), (0, 5 * MM)], true),          // doubled-back edge
        (&[(0, 0), (10 * MM, 0), (10 * MM, 10 * MM), (0, 10 * MM)], true), // outer
        (&[(11 * MM, MM), (13 * MM, MM), (13 * MM, 3 * MM), (11 * MM, 3 * MM)], true), // disjoint
        (&[(0, MM), (2 * MM, MM), (2 * MM, 4 * MM), (0, 4 * MM)], true),   // touches outer
        (&[(2 * MM, 2 * MM), (6 * MM, 2 * MM), (6 * MM, 6 * MM), (2 * MM, 6 * MM)], true), // good cut-out
        (&[(5 * MM, 5 * MM), (7 * MM, 5 * MM), (7 * MM, 7 * MM), (5 * MM, 7 * MM)], true), // overlaps cut-out
        (&[(3 * MM, 3 * MM), (4 * MM, 3 * MM), (4 * MM, 4 * MM), (3 * MM, 4 * MM)], true), // nested cut-out
    ]);
    let layer = edge(&s);
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points(),"closed":true,"expected_revision":s.revision()})).unwrap();
    s.apply("edit.undo", &json!({})).unwrap();
    let revision = s.revision();
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let history = (s.undo.len(), s.redo.len());
    assert!(history.1 > 0);
    for (drawings, reason) in [
        (vec![ids[0]], "crosses or overlaps itself"),
        (vec![ids[1]], "crosses or overlaps itself"),
        (vec![ids[2], ids[3]], "exactly one outer outline"),
        (vec![ids[2], ids[4]], "cross, touch or overlap"),
        (vec![ids[2], ids[5], ids[6]], "cross, touch or overlap"),
        (vec![ids[2], ids[5], ids[7]], "cannot enclose another cut-out"),
    ] {
        for dry_run in [false, true] {
            let error =
                s.execute(SET_OUTLINE_FROM_DRAWINGS, &json!({"drawings":drawings,"expected_revision":revision,"dry_run":dry_run})).unwrap_err();
            assert!(error.to_string().contains(reason), "{error}");
            assert_eq!(revision, s.revision());
            assert_eq!(bytes, encode_documents(s.snapshot().unwrap()).unwrap());
            assert_eq!(history, (s.undo.len(), s.redo.len()));
        }
    }
}

/// DRC treats selected cut-outs as holes, the space around them as board, and disallows
/// copper beyond the outer edge of the replacement outline.
#[test]
fn selected_outline_and_cutout_control_drc_containment() {
    use crate::board::drc::{Kind, Rules};
    let (mut s, ids) = mechanical_paths(&[
        (&[(0, 0), (10 * MM, 0), (10 * MM, 10 * MM), (0, 10 * MM)], true),
        (&[(3 * MM, 2 * MM), (6 * MM, 2 * MM), (6 * MM, 6 * MM), (3 * MM, 6 * MM)], true),
    ]);
    for x in [4, 8, 12] {
        s.apply(
            crate::ADD_VIA,
            &json!({"at":{"x_nm":x * MM,"y_nm":3 * MM},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    s.execute(SET_OUTLINE_FROM_DRAWINGS, &json!({"drawings":ids,"expected_revision":s.revision()})).unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    let cutout = view.drawings().into_iter().find(|drawing| drawing.layer == edge(&s) && drawing.points[0].x_nm == 3 * MM).unwrap().id.to_string();
    let report = view.check_design(Rules::default());
    let outside: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::OutsideBoard).collect();
    assert_eq!(outside.len(), 2, "{report:?}");
    assert!(outside.iter().any(|v| v.at.x_nm == 4 * MM && v.message == "Copper lies inside a board cut-out" && v.items.contains(&cutout)));
    assert!(outside.iter().any(|v| v.at.x_nm == 12 * MM && v.message == "Copper lies outside the Board Outline"));
}

/// Reversing a multi-edge source flips its true arc direction and remaps the edge index;
/// a dry run reports the same geometry without writing it.
#[test]
fn selected_mixed_chain_preserves_and_reverses_circular_edges() {
    let (mut s, ids) = mechanical_paths(&[
        (&[(0, 0), (10 * MM, 0)], false),
        (&[(0, 10 * MM), (10 * MM, 10 * MM), (10 * MM, 0)], false),
        (&[(0, 10 * MM), (0, 0)], false),
    ]);
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let center = p(10 * MM, 5 * MM);
    let points = [p(0, 10 * MM), p(10 * MM, 10 * MM), p(10 * MM, 0)];
    s.apply(SET_DRAWING, &json!({"drawing":ids[1],"points":points,"closed":false,"arcs":[{"edge":1,"center":center,"direction":"counterclockwise"}],"expected_revision":s.revision()})).unwrap();
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let preview = s.execute(SET_OUTLINE_FROM_DRAWINGS, &json!({"drawings":ids,"expected_revision":revision,"dry_run":true})).unwrap();
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    let outline = edge(&s);
    s.execute(SET_OUTLINE_FROM_DRAWINGS, &json!({"drawings":ids,"expected_revision":revision})).unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    let drawing = view.drawings().into_iter().find(|d| d.layer == outline).unwrap();
    assert_eq!(drawing.points, [p(0, 0), p(10 * MM, 0), p(10 * MM, 10 * MM), p(0, 10 * MM)]);
    assert_eq!(drawing.arcs, [DrawingArc { edge: 1, center, direction: crate::board::arc::Direction::Clockwise }]);
    assert_eq!(preview["outline_from_drawings"]["arcs"], json!([drawing.arcs]));
    assert_eq!(view.outline_bounds(), Some((p(0, 0), p(15 * MM, 10 * MM))));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}

/// Two complementary semicircles form a closed outline; retracing the same sweep does not.
#[test]
fn selected_arcs_must_not_retrace_one_another() {
    let (mut s, ids) = mechanical_paths(&[(&[(-5 * MM, 0), (5 * MM, 0)], false), (&[(5 * MM, 0), (-5 * MM, 0)], false)]);
    let set_half = |s: &mut Session, id, x, direction| {
        let points = [Point { x_nm: x, y_nm: 0 }, Point { x_nm: -x, y_nm: 0 }];
        s.apply(SET_DRAWING, &json!({"drawing":id,"points":points,"closed":false,"arcs":[{"edge":0,"center":{"x_nm":0,"y_nm":0},"direction":direction}],"expected_revision":s.revision()})).unwrap();
    };
    set_half(&mut s, ids[0], -5 * MM, "clockwise");
    set_half(&mut s, ids[1], 5 * MM, "counterclockwise");
    let revision = s.revision();
    let error = s.execute(SET_OUTLINE_FROM_DRAWINGS, &json!({"drawings":ids,"expected_revision":revision})).unwrap_err();
    assert!(error.to_string().contains("crosses or overlaps itself"), "{error}");
    assert_eq!(s.revision(), revision);
    set_half(&mut s, ids[1], 5 * MM, "clockwise");
    s.execute(SET_OUTLINE_FROM_DRAWINGS, &json!({"drawings":ids,"expected_revision":s.revision()})).unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    let outline = view.drawings().into_iter().find(|d| d.layer == edge(&s)).unwrap();
    assert_eq!(outline.points.len(), 2);
    assert_eq!(outline.arcs.len(), 2);
    assert_eq!(view.outline_bounds(), Some((Point { x_nm: -5 * MM, y_nm: -5 * MM }, Point { x_nm: 5 * MM, y_nm: 5 * MM })));
}

fn edge_drawing(s: &Session) -> Uuid {
    let outline = edge(s);
    s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.layer == outline).unwrap().id
}

/// Selected-ID lookup returns only the addressed authored drawings, and nothing for empty or
/// unknown selections.
#[test]
fn drawings_for_ids_returns_only_selected_drawings() {
    let mut s = session(false, false);
    let layer = edge(&s);
    for closed in [false, true] {
        s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points(),"closed":closed,"expected_revision":s.revision()})).unwrap();
    }
    let view = s.project().unwrap().boards().next().unwrap();
    let all = view.drawings();
    assert_eq!(all.len(), 2);
    assert_eq!(view.drawings_for_ids(&BTreeSet::from([all[1].id, Uuid::from_u128(1)])), vec![all[1].clone()]);
    assert!(view.drawings_for_ids(&BTreeSet::new()).is_empty());
    assert!(view.drawings_for_ids(&BTreeSet::from([Uuid::from_u128(1)])).is_empty());

    // A retained rectangle from an older file is found by its compatibility ID before any edit.
    let mut legacy = s.project().unwrap().clone();
    let board = std::sync::Arc::make_mut(&mut legacy.board);
    board.drawings = None;
    let corner = |at: i64| Point { x_nm: at, y_nm: at };
    board.outline = Some(super::super::outline::Outline::rectangle(corner(-5_000_000), corner(5_000_000)).unwrap());
    let view = legacy.boards().next().unwrap();
    let outline = view.drawings();
    assert_eq!(outline.len(), 1);
    assert_eq!(view.drawings_for_ids(&BTreeSet::from([outline[0].id])), outline);
}

/// A concave polygon is dark material in the assigned Gerber and remains filled in native and clipboard data.
#[test]
fn filled_silkscreen_survives_storage_and_fabrication() {
    use crate::board::clipboard::{BoardFragment, BoardSelection};
    let mut s = session(true, false);
    s.apply(ADD_DRAWING, &json!({"layer":edge(&s),"points":points(),"closed":true,"expected_revision":s.revision()})).unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    let layer = view
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(super::super::setup::Side::Front))
        .unwrap()
        .id;
    let before = view.fabrication_outputs().unwrap();
    let polygon = [[0, 0], [3_000_000, 0], [3_000_000, 1_000_000], [1_000_000, 1_000_000], [1_000_000, 3_000_000], [0, 3_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let params = json!({"layer":layer,"points":polygon,"closed":true,"filled":true,"expected_revision":s.revision()});
    for (key, value) in [("layer", json!(edge(&s))), ("closed", json!(false))] {
        let mut invalid = params.clone();
        invalid[key] = value;
        assert!(s.apply(ADD_DRAWING, &invalid).is_err());
    }
    s.apply(ADD_DRAWING, &params).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let path = crate::persistence::test_board_path(&saved);
    let mut board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/62");
    board["format"] = json!(crate::persistence::CURRENT_BOARD_FORMAT);
    let mut old = saved.clone();
    old.insert(path, serde_json::to_vec(&board).unwrap());
    assert!(decode_documents(&old).unwrap_err().contains("filled drawings require format 62"));
    let project = s.project().unwrap();
    let view = project.boards().next().unwrap();
    let artwork = view.drawings().into_iter().find(|drawing| drawing.filled).unwrap();
    let copy =
        BoardFragment::capture(project, &BoardSelection { drawings: [artwork.id].into(), ..Default::default() }, false).unwrap().to_text().unwrap();
    assert!(copy.contains("pcbcraft-clipboard/12"));
    assert_eq!(BoardFragment::from_text(&copy).unwrap().to_text().unwrap(), copy);
    let after = view.fabrication_outputs().unwrap();
    let changed: Vec<_> = before.iter().zip(after).filter(|(old, new)| old.contents != new.contents).map(|(_, new)| new).collect();
    assert_eq!(changed.len(), 1);
    assert!(changed[0].name.contains("Silkscreen_Top"));
    assert!(changed[0].contents.contains("G36*"));
}

#[test]
fn non_square_text_aligns_the_physical_stroke_with_its_anchor() {
    use crate::schematic::TextAlign;
    let anchor = Point { x_nm: 2_000_000, y_nm: 4_000_000 };
    let radius = 75_000;
    let mut drawing = Drawing {
        id: Uuid::nil(),
        layer: Uuid::nil(),
        points: vec![anchor],
        closed: false,
        filled: false,
        stroke_nm: Some(2 * radius),
        text: Some(Text {
            content: "Ω".into(),
            height_nm: 1_000_000,
            width_nm: 2_000_000,
            rotation_mdeg: 0,
            horizontal: TextAlign::Start,
            vertical: VerticalAlign::Top,
            mirrored: false,
        }),
        arcs: Vec::new(),
    };
    let ohm = drawing.text_paths();
    assert_eq!(ohm.iter().flatten().map(|point| point.x_nm).min(), Some(anchor.x_nm + radius));
    drawing.text.as_mut().unwrap().content = "?".into();
    assert_ne!(ohm, drawing.text_paths());
    drawing.text.as_mut().unwrap().horizontal = TextAlign::End;
    assert_eq!(drawing.text_paths().iter().flatten().map(|point| point.x_nm).max(), Some(anchor.x_nm - radius));
}
