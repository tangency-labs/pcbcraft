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
/// A layer from another board and a copper layer get separate messages: the first names the layer
/// ID as not belonging to this board, the second asks for a non-copper layer.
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
    // A layer from another board is named as foreign, not mistaken for copper.
    let mut message = |layer: Uuid| {
        let mut bad = base.clone();
        bad["layer"] = json!(layer);
        s.apply(ADD_DRAWING, &bad).unwrap_err().to_string()
    };
    let foreign = message(Uuid::from_u128(1));
    assert!(foreign.contains("is not a layer of this board") && foreign.contains(&Uuid::from_u128(1).to_string()), "{foreign}");
    assert!(message(copper).contains("select a non-copper layer"));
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
    assert_marks(&curved, "pcbcraft-board/85");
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
/// to pcbcraft-board/85 and board clipboard to pcbcraft-clipboard/14, translate and rotate arc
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
        (json!({"layer":layer,"points":[p(0, 0),p(5_000_000, 0)],"closed":true}), "3–256 bounded distinct consecutive points"),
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

    // Board storage steps lazily to pcbcraft-board/85 and round-trips byte-identically.
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_doc: Value = serde_json::from_slice(&after[&board_path]).unwrap();
    assert_eq!(board_doc["format"], "pcbcraft-board/85");
    assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);

    // /59 with drawing arcs is refused; /85 without arcs or with explicit empty arcs is refused.
    let mut downgrade = after.clone();
    let mut doc = board_doc.clone();
    doc["format"] = json!("pcbcraft-board/59");
    downgrade.insert(board_path.clone(), serde_json::to_vec(&doc).unwrap());
    let err = decode_documents(&downgrade).unwrap_err();
    assert!(err.contains("pcbcraft-board/85"), "{err}");

    let mut empty_arcs = after.clone();
    let mut doc = board_doc.clone();
    doc["graphics"]["items"][0]["arcs"] = json!([]);
    empty_arcs.insert(board_path.clone(), serde_json::to_vec(&doc).unwrap());
    let err = decode_documents(&empty_arcs).unwrap_err();
    assert!(err.contains("nonempty"), "{err}");

    let mut no_arcs = before.clone();
    let mut doc: Value = serde_json::from_slice(&no_arcs[&board_path]).unwrap();
    doc["format"] = json!("pcbcraft-board/85");
    no_arcs.insert(board_path.clone(), serde_json::to_vec(&doc).unwrap());
    let err = decode_documents(&no_arcs).unwrap_err();
    assert!(err.contains("pcbcraft-board/85"), "{err}");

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
    assert!(err.contains("does not match its circular copper arcs or curved drawings"), "{err}");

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

/// Filled silkscreen polygons refuse circular-arc edges on both add and set without mutating
/// state, while a separate curved drawing coexists on board/85 and clipboard/14 and lazily
/// steps back to board/62 when the curved drawing is removed.
#[test]
fn filled_drawing_cannot_carry_arcs_and_coexists_with_curved_drawings() {
    use crate::board::clipboard::{BoardFragment, BoardSelection};
    let mut s = session(true, false);
    let outline = edge(&s);
    let silk = s
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(super::super::setup::Side::Front))
        .unwrap()
        .id;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let polygon = [p(0, 0), p(4_000_000, 0), p(4_000_000, 4_000_000), p(0, 4_000_000)];
    let arc_on_edge_0 = json!([{"edge":0,"center":{"x_nm":2_000_000,"y_nm":0},"direction":"clockwise"}]);

    // Refusing filled + arcs on ADD_DRAWING preserves revision and snapshot.
    let before_rev = s.revision();
    let before_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let err = s
        .apply(ADD_DRAWING, &json!({"layer":silk,"points":polygon,"closed":true,"filled":true,"arcs":arc_on_edge_0,"expected_revision":before_rev}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("filled silkscreen polygons cannot carry circular-arc edges"), "{err}");
    assert_eq!(s.revision(), before_rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_docs);

    // Add a valid filled silkscreen polygon (format /62) and verify SET_DRAWING refuses adding arcs.
    s.apply(ADD_DRAWING, &json!({"layer":silk,"points":polygon,"closed":true,"filled":true,"expected_revision":s.revision()})).unwrap();
    let filled_id = s.project().unwrap().boards().next().unwrap().drawings()[0].id;
    let filled_rev = s.revision();
    let filled_only_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_path = crate::persistence::test_board_path(&filled_only_docs);
    assert_eq!(serde_json::from_slice::<Value>(&filled_only_docs[&board_path]).unwrap()["format"], "pcbcraft-board/62");
    assert_eq!(s.project().unwrap().board_write_format(), "pcbcraft-board/62");
    let err = s
        .apply(SET_DRAWING, &json!({"drawing":filled_id,"points":polygon,"closed":true,"arcs":arc_on_edge_0,"expected_revision":filled_rev}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("filled silkscreen polygons cannot carry circular-arc edges"), "{err}");
    assert_eq!(s.revision(), filled_rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), filled_only_docs);

    // Add a separate curved outline drawing; storage steps to /85 and clipboard to /14.
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer":outline,
            "points":[p(15_000_000, 15_000_000), p(25_000_000, 15_000_000)],
            "closed":true,
            "arcs":[
                {"edge":0,"center":{"x_nm":20_000_000,"y_nm":15_000_000},"direction":"clockwise"},
                {"edge":1,"center":{"x_nm":20_000_000,"y_nm":15_000_000},"direction":"clockwise"}
            ],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let curved_id = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id != filled_id).unwrap().id;
    let both_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&both_docs[&board_path]).unwrap()["format"], "pcbcraft-board/85");
    assert_eq!(s.project().unwrap().board_write_format(), "pcbcraft-board/85");
    assert_eq!(encode_documents(decode_documents(&both_docs).unwrap()).unwrap(), both_docs);

    // Metered DocumentsEncoder agrees with encode_documents on both /85 and /62 boards.
    let mut encoder = crate::persistence::DocumentsEncoder::new(s.snapshot().unwrap());
    let metered = loop {
        if let Some(docs) = encoder.step(1).unwrap() {
            break docs;
        }
    };
    assert_eq!(metered, both_docs);

    // Clipboard carrying both a filled polygon and a curved drawing uses /14 and round-trips.
    let clip_text =
        BoardFragment::capture(s.project().unwrap(), &BoardSelection { drawings: [filled_id, curved_id].into(), ..Default::default() }, false)
            .unwrap()
            .to_text()
            .unwrap();
    let clip: Value = serde_json::from_str(&clip_text).unwrap();
    assert_eq!(clip["format"], "pcbcraft-clipboard/14");
    assert_eq!(BoardFragment::from_text(&clip_text).unwrap().to_text().unwrap(), clip_text);

    // Removing the curved drawing steps storage lazily back to /62 (preserving the filled drawing).
    s.apply(DELETE_DRAWING, &json!({"drawing":curved_id,"expected_revision":s.revision()})).unwrap();
    let after_delete_curved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&after_delete_curved[&board_path]).unwrap()["format"], "pcbcraft-board/62");
    assert_eq!(s.project().unwrap().board_write_format(), "pcbcraft-board/62");
    let mut encoder = crate::persistence::DocumentsEncoder::new(s.snapshot().unwrap());
    let metered_filled = loop {
        if let Some(docs) = encoder.step(1).unwrap() {
            break docs;
        }
    };
    assert_eq!(metered_filled, after_delete_curved);

    // Removing the filled drawing too returns to /59.
    s.apply(DELETE_DRAWING, &json!({"drawing":filled_id,"expected_revision":s.revision()})).unwrap();
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&plain[&board_path]).unwrap()["format"], crate::persistence::CURRENT_BOARD_FORMAT);
    assert_eq!(s.project().unwrap().board_write_format(), crate::persistence::CURRENT_BOARD_FORMAT);
}

#[test]
fn non_square_text_aligns_the_physical_stroke_with_its_anchor() {
    use crate::schematic::TextAlign;
    let anchor = Point { x_nm: 2_000_000, y_nm: 4_000_000 };
    let radius = 75_000;
    let mut drawing = Drawing {
        code: None,
        id: Uuid::nil(),
        layer: Uuid::nil(),
        points: vec![anchor],
        closed: false,
        filled: false,
        stroke_nm: Some(2 * radius),
        arcs: Vec::new(),
        text: Some(Text {
            content: "Ω".into(),
            height_nm: 1_000_000,
            width_nm: 2_000_000,
            rotation_mdeg: 0,
            horizontal: TextAlign::Start,
            vertical: VerticalAlign::Top,
            mirrored: false,
        }),
    };
    let ohm = drawing.text_paths();
    assert_eq!(ohm.iter().flatten().map(|point| point.x_nm).min(), Some(anchor.x_nm + radius));
    drawing.text.as_mut().unwrap().content = "?".into();
    assert_ne!(ohm, drawing.text_paths());
    drawing.text.as_mut().unwrap().horizontal = TextAlign::End;
    assert_eq!(drawing.text_paths().iter().flatten().map(|point| point.x_nm).max(), Some(anchor.x_nm - radius));
}

/// Copying standalone board silkscreen text (`/13`) together with a curved drawing promotes
/// the clipboard envelope to `pcbcraft-clipboard/14`, round-trips cleanly, and pastes both
/// items with transformed coordinates and arc centers.
#[test]
fn clipboard_14_coexists_with_13_standalone_board_text() {
    use crate::{
        board::clipboard::{BoardFragment, BoardSelection, PASTE},
        schematic::TextAlign,
    };

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let layers = s.project().unwrap().boards().next().unwrap().layers();
    let silk = layers.iter().find(|l| l.purpose == LayerPurpose::Silkscreen).unwrap().id;
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;

    let label = Text {
        content: "U1 TOP".into(),
        height_nm: 1_200_000,
        width_nm: 1_000_000,
        rotation_mdeg: 0,
        horizontal: TextAlign::Start,
        vertical: VerticalAlign::Middle,
        mirrored: false,
    };
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": silk,
            "points": [{"x_nm": 10_000_000, "y_nm": 10_000_000}],
            "closed": false,
            "stroke_nm": 150_000,
            "text": label,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let text_id = s.project().unwrap().boards().next().unwrap().drawings()[0].id;

    // Text alone uses pcbcraft-clipboard/13 and round-trips cleanly.
    let text_only = BoardFragment::capture(s.project().unwrap(), &BoardSelection { drawings: [text_id].into(), ..Default::default() }, false)
        .unwrap()
        .to_text()
        .unwrap();
    let text_clip: Value = serde_json::from_str(&text_only).unwrap();
    assert_eq!(text_clip["format"], "pcbcraft-clipboard/13");
    assert_eq!(BoardFragment::from_text(&text_only).unwrap().to_text().unwrap(), text_only);

    // Add a curved drawing; copying both uses pcbcraft-clipboard/14 and round-trips cleanly.
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": outline,
            "points": [{"x_nm": 15_000_000, "y_nm": 10_000_000}, {"x_nm": 25_000_000, "y_nm": 10_000_000}],
            "closed": true,
            "arcs": [
                {"edge": 0, "center": {"x_nm": 20_000_000, "y_nm": 10_000_000}, "direction": "clockwise"},
                {"edge": 1, "center": {"x_nm": 20_000_000, "y_nm": 10_000_000}, "direction": "clockwise"}
            ],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let curved_id = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id != text_id).unwrap().id;

    let combined =
        BoardFragment::capture(s.project().unwrap(), &BoardSelection { drawings: [text_id, curved_id].into(), ..Default::default() }, false)
            .unwrap()
            .to_text()
            .unwrap();
    let combined_clip: Value = serde_json::from_str(&combined).unwrap();
    assert_eq!(combined_clip["format"], "pcbcraft-clipboard/14");
    assert_eq!(BoardFragment::from_text(&combined).unwrap().to_text().unwrap(), combined);

    // Pasting the /14 fragment restores both the standalone text drawing and the curved drawing
    // with rotated/translated coordinates and arc centers.
    s.apply(PASTE, &json!({"text": combined, "x_nm": 50_000_000, "y_nm": 20_000_000, "rotation": 90, "expected_revision": s.revision()})).unwrap();
    let drawings = s.project().unwrap().boards().next().unwrap().drawings();
    assert_eq!(drawings.len(), 4);
    let pasted_text = drawings.iter().find(|d| d.id != text_id && d.text.is_some()).unwrap();
    let pasted_curved = drawings.iter().find(|d| d.id != curved_id && !d.arcs.is_empty()).unwrap();
    assert_eq!(pasted_text.layer, silk);
    assert_eq!(pasted_text.stroke_nm, Some(150_000));
    assert_eq!(pasted_text.text.as_ref().unwrap().content, "U1 TOP");
    assert_eq!(pasted_text.text.as_ref().unwrap().height_nm, 1_200_000);
    assert_eq!(pasted_text.text.as_ref().unwrap().width_nm, 1_000_000);
    assert_eq!(pasted_text.text.as_ref().unwrap().rotation_mdeg, 90_000);
    assert_eq!(pasted_text.points.len(), 1);
    assert_ne!(pasted_text.points[0], Point { x_nm: 10_000_000, y_nm: 10_000_000 });
    assert_eq!(pasted_curved.layer, outline);
    assert_eq!(pasted_curved.arcs.len(), 2);
    assert_eq!(pasted_curved.arcs[0].center, pasted_curved.arcs[1].center);
    assert_ne!(pasted_curved.arcs[0].center, Point { x_nm: 20_000_000, y_nm: 10_000_000 });
}

/// A board with a code and Keep layout saves both under the code format, and deleting the code
/// leaves the board in the Keep layout format.
#[test]
fn a_code_and_keep_layout_share_the_code_format() {
    let mut s = session(true, false);
    let code = add_code(&mut s, "A1");
    s.execute("pcb.set_dimension_follow", &json!({"mode":"keep_layout","expected_revision":s.revision()})).unwrap();
    let saved_board = |s: &Session| -> Value {
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
        serde_json::from_slice(&saved[&crate::persistence::test_board_path(&saved)]).unwrap()
    };
    let both = saved_board(&s);
    assert_eq!((&both["format"], &both["dimension_follow"]), (&json!("pcbcraft-board/91"), &json!("keep_layout")));
    s.apply(DELETE_DRAWING, &json!({"drawing":code,"expected_revision":s.revision()})).unwrap();
    assert_eq!(saved_board(&s)["format"], "pcbcraft-board/90");
}

/// Add a silkscreen code and return its ID.
fn add_code(s: &mut Session, content: &str) -> Uuid {
    let layers = s.project().unwrap().boards().next().unwrap().layers();
    let silk = layers.iter().find(|l| l.purpose == LayerPurpose::Silkscreen && l.side == Some(super::super::setup::Side::Front)).unwrap().id;
    s.apply(
        ADD_DRAWING,
        &json!({"layer":silk,"points":[{"x_nm":1_000_000,"y_nm":2_000_000}],"closed":false,
            "code":{"symbology":"qr","content":content,"module_nm":300_000},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.project().unwrap().boards().next().unwrap().drawings().iter().find(|drawing| drawing.code.is_some()).unwrap().id
}

/// A code saves only its text and settings under its own board format, which no other board uses,
/// and reaches the silkscreen Gerber as one dark region per derived rectangle.
#[test]
fn a_code_survives_storage_and_reaches_the_silkscreen_gerber() {
    let mut s = session(true, false);
    s.apply(ADD_DRAWING, &json!({"layer":edge(&s),"points":points(),"closed":true,"expected_revision":s.revision()})).unwrap();
    let empty = encode_documents(s.snapshot().unwrap()).unwrap();
    let before = s.project().unwrap().boards().next().unwrap().fabrication_outputs().unwrap();
    add_code(&mut s, "https://example.com/board");
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let path = crate::persistence::test_board_path(&saved);
    let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/91");
    let relabelled = |documents: &BTreeMap<String, Vec<u8>>, format: &str| {
        let mut documents = documents.clone();
        let mut board: Value = serde_json::from_slice(&documents[&path]).unwrap();
        board["format"] = json!(format);
        documents.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        decode_documents(&documents).unwrap_err()
    };
    assert!(relabelled(&saved, "pcbcraft-board/85").contains(
        "code drawings require board format pcbcraft-board/91, pcbcraft-board/92, pcbcraft-board/93, pcbcraft-board/94, pcbcraft-board/95, pcbcraft-board/97, pcbcraft-board/98, pcbcraft-board/99, pcbcraft-board/100, pcbcraft-board/101, pcbcraft-board/102 or pcbcraft-board/103"
    ));
    let mut limited = Session::default();
    limited.open_snapshot(s.snapshot().unwrap());
    let runs = json!([{"classes":[null, null],"layers":"same","gap_nm":300_000,"length_nm":20_000_000}]);
    let limited_board = limited.project().unwrap().board_target().unwrap().board;
    let rules =
        json!({"board":limited_board,"rules":crate::board::rules::Values::default(),"parallel_runs":runs,"expected_revision":limited.revision()});
    limited.apply(crate::SET_RULES, &rules).unwrap();
    let both = encode_documents(limited.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&both[&path]).unwrap()["format"], "pcbcraft-board/92", "a limit carries the code");
    assert_eq!(encode_documents(decode_documents(&both).unwrap()).unwrap(), both);
    assert!(relabelled(&empty, "pcbcraft-board/91").contains(
        "code drawings require board format pcbcraft-board/91, pcbcraft-board/92, pcbcraft-board/93, pcbcraft-board/94, pcbcraft-board/95, pcbcraft-board/97, pcbcraft-board/98, pcbcraft-board/99, pcbcraft-board/100, pcbcraft-board/101, pcbcraft-board/102 or pcbcraft-board/103"
    ));
    // A saved centre at the end of the integer range is refused before the bounds are added to it.
    for (axis, value) in [("x_nm", i64::MIN), ("y_nm", i64::MAX)] {
        let mut documents = saved.clone();
        let mut board = board.clone();
        let items = board["graphics"]["items"].as_array_mut().unwrap();
        items.iter_mut().find(|item| item.get("code").is_some()).unwrap()["points"][0][axis] = json!(value);
        documents.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        assert!(decode_documents(&documents).is_err(), "{axis} {value}");
    }

    let view = s.project().unwrap().boards().next().unwrap();
    let drawing = view.drawings().into_iter().find(|drawing| drawing.code.is_some()).unwrap();
    let ink = view.drawing_code_ink(&drawing);
    let after = view.fabrication_outputs().unwrap();
    let changed: Vec<_> = before.iter().zip(after).filter(|(old, new)| old.contents != new.contents).map(|(_, new)| new).collect();
    assert_eq!(changed.len(), 1);
    assert!(changed[0].name.contains("Silkscreen_Top"));
    assert_eq!(changed[0].contents.matches("G36*").count(), ink.len());

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), empty);
}

/// A code belongs on silkscreen, takes no other artwork settings, and keeps its settings when only
/// its position changes.
#[test]
fn a_code_refuses_other_artwork_settings_and_keeps_its_own_when_moved() {
    let mut s = session(true, false);
    let id = add_code(&mut s, "A1");
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let code = json!({"symbology":"qr","content":"A1","module_nm":300_000});
    let at = json!([{"x_nm":0,"y_nm":0}]);
    let refused = json!({"layer":edge(&s),"points":at,"closed":false,"code":code,"expected_revision":s.revision()});
    s.apply(ADD_DRAWING, &refused).unwrap_err();
    for (key, value) in [
        ("points", points()),
        ("closed", json!(true)),
        ("stroke_nm", json!(150_000)),
        ("code", json!({"symbology":"qr","content":"","module_nm":300_000})),
        ("code", json!({"symbology":"qr","content":"A1","module_nm":1})),
        ("points", json!([{"x_nm":crate::schematic::MAX_CENTER_NM,"y_nm":0}])),
    ] {
        let mut params = json!({"drawing":id,"points":at,"closed":false,"expected_revision":s.revision()});
        params[key] = value;
        s.apply(SET_DRAWING, &params).unwrap_err();
    }
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    s.apply(SET_DRAWING, &json!({"drawing":id,"points":at,"closed":false,"expected_revision":s.revision()})).unwrap();
    let moved = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|drawing| drawing.id == id).unwrap();
    assert_eq!((moved.points[0], moved.code.unwrap().content.as_str()), (Point { x_nm: 0, y_nm: 0 }, "A1"));
}

/// A copied code needs its own clipboard format, and a turned paste turns the code with it.
#[test]
fn a_copied_code_turns_with_the_paste() {
    use crate::board::clipboard::{BoardFragment, BoardSelection, PASTE};
    let mut s = session(true, false);
    let id = add_code(&mut s, "A1");
    let text = BoardFragment::capture(s.project().unwrap(), &BoardSelection { drawings: [id].into(), ..Default::default() }, false)
        .unwrap()
        .to_text()
        .unwrap();
    assert!(text.contains("pcbcraft-clipboard/15"));
    assert_eq!(BoardFragment::from_text(&text).unwrap().to_text().unwrap(), text);
    for other in ["pcbcraft-clipboard/13", "pcbcraft-clipboard/14"] {
        assert!(BoardFragment::from_text(&text.replace("pcbcraft-clipboard/15", other)).is_err());
    }
    s.apply(PASTE, &json!({"text":text,"x_nm":9_000_000,"y_nm":9_000_000,"rotation":90,"expected_revision":s.revision()})).unwrap();
    let drawings = s.project().unwrap().boards().next().unwrap().drawings();
    let turns: BTreeSet<_> = drawings.iter().filter_map(|drawing| drawing.code.as_ref()).map(|code| code.rotation_deg).collect();
    assert_eq!(turns, [0, 90].into());
}

/// The code holds the filled-in project parameter while the file keeps the expression.
#[test]
fn a_code_encodes_the_resolved_project_parameter() {
    let mut s = session(true, false);
    let id = add_code(&mut s, "${BATCH}");
    s.apply(crate::parameters::SET, &json!({"scope":"project","name":"BATCH","value":"2026-12","expected_revision":s.revision()})).unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    let drawing = view.drawings().into_iter().find(|drawing| drawing.id == id).unwrap();
    assert_eq!(drawing.code.as_ref().unwrap().content, "${BATCH}");
    let written = code::Code { content: "2026-12".into(), ..drawing.code.clone().unwrap() };
    assert_eq!(view.drawing_code_ink(&drawing), written.ink(drawing.points[0]));
}

#[test]
fn a_code_that_grows_past_the_coordinate_limit_keeps_its_original_ink_and_gerber() {
    let mut s = session(true, false);
    let outline = json!([
        {"x_nm":750_000_000,"y_nm":-100_000_000},
        {"x_nm":980_000_000,"y_nm":-100_000_000},
        {"x_nm":980_000_000,"y_nm":100_000_000},
        {"x_nm":750_000_000,"y_nm":100_000_000}
    ]);
    s.apply(ADD_DRAWING, &json!({"layer":edge(&s),"points":outline,"closed":true,"expected_revision":s.revision()})).unwrap();
    let id = add_code(&mut s, "${BATCH}");
    let centre = Point { x_nm: 900_000_000, y_nm: 0 };
    let at = json!([{"x_nm":centre.x_nm,"y_nm":centre.y_nm}]);
    let code = json!({"symbology":"qr","content":"${BATCH}","module_nm":code::MAX_MODULE_NM});
    s.apply(SET_DRAWING, &json!({"drawing":id,"points":at,"code":code,"closed":false,"expected_revision":s.revision()})).unwrap();
    let top_silkscreen =
        |view: BoardView<'_>| view.fabrication_outputs().unwrap().into_iter().find(|file| file.name.contains("Silkscreen_Top")).unwrap().contents;
    let original = top_silkscreen(s.project().unwrap().boards().next().unwrap());
    assert!(original.contains("G36*"));

    let value = "x".repeat(code::MAX_CONTENT_BYTES);
    s.apply(crate::parameters::SET, &json!({"scope":"project","name":"BATCH","value":value,"expected_revision":s.revision()})).unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    let drawing = view.drawings().into_iter().find(|drawing| drawing.id == id).unwrap();
    let authored = drawing.code.as_ref().unwrap();
    let expanded = code::Code { content: value, ..authored.clone() };
    assert!(expanded.validate().is_ok());
    assert!(!crate::wire::valid_point(&expanded.bounds(centre).unwrap().max));
    assert_eq!(view.resolved_code(authored, Some(centre)).as_ref(), authored);
    assert_eq!(view.drawing_code_ink(&drawing), drawing.code_ink());
    assert_eq!(top_silkscreen(view), original);
}

/// A code decides the board format whether it is saved before or after a drawing with arcs.
#[test]
fn a_code_beside_an_arc_saves_in_either_order() {
    let mut s = session(true, false);
    let layer = edge(&s);
    let p = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    s.apply(
        ADD_DRAWING,
        &json!({"layer":layer,"points":[p(5_000_000, 0),p(0, 5_000_000)],"arcs":[{"edge":0,"center":p(0, 0),"direction":"clockwise"}],
            "closed":false,"expected_revision":s.revision()}),
    )
    .unwrap();
    add_code(&mut s, "A1");
    let mut first = BTreeSet::new();
    for _ in 0..2 {
        let mut project = (*s.snapshot().unwrap()).clone();
        let items = &mut std::sync::Arc::make_mut(&mut project.board).drawings.as_mut().unwrap().items;
        let [one, two] = &mut items[..] else { panic!("two drawings") };
        std::mem::swap(&mut one.id, &mut two.id);
        items.sort_by_key(|drawing| drawing.id);
        first.insert(items[0].code.is_some());
        s.open_snapshot(std::sync::Arc::new(project));
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        let board: Value = serde_json::from_slice(&saved[&crate::persistence::test_board_path(&saved)]).unwrap();
        assert_eq!(board["format"], "pcbcraft-board/91");
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    }
    assert_eq!(first.len(), 2, "both orders were saved");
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
        (vec![ids[0]], "edges 1 and 3; edge starts (nm): (0, 0) and (0, 10000000)"),
        (vec![ids[1]], "edges 1 and 2; edge starts (nm): (0, 0) and (5000000, 0)"),
        (vec![ids[2], ids[3]], "exactly one outer outline"),
        (vec![ids[2], ids[4]], "cross, touch or overlap at edges 4 and 1; edge starts (nm): (0, 10000000) and (0, 1000000)"),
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

#[test]
fn selected_unequal_radius_arc_keeps_its_start_circle_in_either_order() {
    let path = [(-5 * MM - 1, 0), (5 * MM, 0)];
    let (mut s, ids) = mechanical_paths(&[(&path, false), (&path, false)]);
    let points = path.map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    let set_arc = |s: &mut Session, id: Uuid, direction: &str| {
        let arcs = json!([{"edge":0,"center":{"x_nm":0,"y_nm":0},"direction":direction}]);
        s.apply(SET_DRAWING, &json!({"drawing":id,"points":points,"closed":false,"arcs":arcs,"expected_revision":s.revision()})).unwrap();
        arcs
    };
    let arcs = set_arc(&mut s, ids[1], "clockwise");
    for drawings in [[ids[0], ids[1]], [ids[1], ids[0]]] {
        let revision = s.revision();
        for dry_run in [true, false] {
            let params = json!({"drawings":drawings,"expected_revision":revision,"dry_run":dry_run});
            let result = s.execute(SET_OUTLINE_FROM_DRAWINGS, &params).unwrap();
            assert_eq!(result["outline_from_drawings"]["loops"], json!([points]));
            assert_eq!(result["outline_from_drawings"]["arcs"], json!([arcs]));
        }
        s.apply("edit.undo", &json!({})).unwrap();
    }
    set_arc(&mut s, ids[0], "counterclockwise");
    let revision = s.revision();
    for dry_run in [true, false] {
        let params = json!({"drawings":ids,"expected_revision":revision,"dry_run":dry_run});
        let error = s.execute(SET_OUTLINE_FROM_DRAWINGS, &params).unwrap_err();
        assert!(error.to_string().contains("conflicting unequal-radius arc directions at (-5000001, 0)"), "{error}");
        assert_eq!(s.revision(), revision);
    }
}

/// Two complementary semicircles form a closed outline; retracing the same sweep does not.
#[test]
fn selected_arcs_must_not_retrace_one_another() {
    let (mut s, ids) = mechanical_paths(&[(&[(-5 * MM, 0), (5 * MM, 0)], false), (&[(5 * MM, 0), (-5 * MM, 0)], false)]);
    let revision = s.revision();
    for dry_run in [true, false] {
        let params = json!({"drawings":ids,"expected_revision":revision,"dry_run":dry_run});
        let error = s.execute(SET_OUTLINE_FROM_DRAWINGS, &params).unwrap_err();
        assert!(error.to_string().contains("edges 1 and 2; edge starts (nm): (-5000000, 0) and (5000000, 0)"), "{error}");
        assert_eq!(s.revision(), revision);
    }
    let set_half = |s: &mut Session, id, x, direction| {
        let points = [Point { x_nm: x, y_nm: 0 }, Point { x_nm: -x, y_nm: 0 }];
        s.apply(SET_DRAWING, &json!({"drawing":id,"points":points,"closed":false,"arcs":[{"edge":0,"center":{"x_nm":0,"y_nm":0},"direction":direction}],"expected_revision":s.revision()})).unwrap();
    };
    set_half(&mut s, ids[0], -5 * MM, "clockwise");
    set_half(&mut s, ids[1], 5 * MM, "counterclockwise");
    let revision = s.revision();
    let error = s.execute(SET_OUTLINE_FROM_DRAWINGS, &json!({"drawings":ids,"expected_revision":revision})).unwrap_err();
    assert!(error.to_string().contains("edges 1 and 2; edge starts (nm): (-5000000, 0) and (5000000, 0)"), "{error}");
    assert_eq!(s.revision(), revision);
    set_half(&mut s, ids[1], 5 * MM, "clockwise");
    s.execute(SET_OUTLINE_FROM_DRAWINGS, &json!({"drawings":ids,"expected_revision":s.revision()})).unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    let outline = view.drawings().into_iter().find(|d| d.layer == edge(&s)).unwrap();
    assert_eq!(outline.points.len(), 2);
    assert_eq!(outline.arcs.len(), 2);
    assert_eq!(view.outline_bounds(), Some((Point { x_nm: -5 * MM, y_nm: -5 * MM }, Point { x_nm: 5 * MM, y_nm: 5 * MM })));
}

/// A line leaves the arc's shared vertex just outside its sweep; its other circle root rounds
/// onto that vertex in floating point. The simple loop is accepted on dry run and apply.
#[test]
fn selected_line_beside_a_shared_arc_vertex_is_a_simple_loop() {
    let (p, u, e) = ((99_999_999, 99_999_998), (599_999_996, -400 * MM), (-899_999_998, 99_999_999));
    let (mut s, ids) = mechanical_paths(&[(&[p, u], false), (&[u, e], false), (&[e, p], false)]);
    let points = [e, p].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    let center = Point { x_nm: -400 * MM, y_nm: -400 * MM };
    let arcs = json!([{"edge":0,"center":center,"direction":"counterclockwise"}]);
    s.apply(SET_DRAWING, &json!({"drawing":ids[2],"points":points,"closed":false,"arcs":arcs,"expected_revision":s.revision()})).unwrap();
    let ring = [p, u, e].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    let revision = s.revision();
    for dry_run in [true, false] {
        let params = json!({"drawings":ids,"expected_revision":revision,"dry_run":dry_run});
        let result = s.execute(SET_OUTLINE_FROM_DRAWINGS, &params).unwrap();
        assert_eq!(result["outline_from_drawings"]["loops"], json!([ring]));
        assert_eq!(result["outline_from_drawings"]["arcs"], json!([[{"edge":2,"center":center,"direction":"counterclockwise"}]]));
    }
    assert_eq!(s.revision(), revision + 1);
}

/// The replacement is checked with the footprint-owned cut-outs that physical outputs add to
/// it: an outline that leaves a cut-out outside the board, or a curved outline beside one, is
/// refused on dry run and apply with the cut-out's location, and an enclosing outline applies.
#[test]
fn selected_outline_is_checked_with_footprint_owned_cutouts() {
    use std::sync::Arc;
    let (mut s, ids) = mechanical_paths(&[
        (&[(0, 0), (10 * MM, 0), (10 * MM, 10 * MM), (0, 10 * MM)], true),
        (&[(-10 * MM, 0), (10 * MM, 0)], false),
        (&[(10 * MM, 0), (-10 * MM, 0)], false),
        (&[(-10 * MM, -10 * MM), (10 * MM, -10 * MM), (10 * MM, 10 * MM), (-10 * MM, 10 * MM)], true),
    ]);
    for (id, x) in [(ids[1], -10 * MM), (ids[2], 10 * MM)] {
        let points = [Point { x_nm: x, y_nm: 0 }, Point { x_nm: -x, y_nm: 0 }];
        let arcs = json!([{"edge":0,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"}]);
        s.apply(SET_DRAWING, &json!({"drawing":id,"points":points,"closed":false,"arcs":arcs,"expected_revision":s.revision()})).unwrap();
    }
    let component = s.inspect()["project"]["components"][0]["id"].clone();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    // The unturned footprint at the origin puts its cut-out at (5, -5)..(7, -3) mm on the board.
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let key = board.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = crate::board::definition::USER_ARTWORK_FORMAT.to_owned();
    let ring = [(5, -5), (7, -5), (7, -3), (5, -3)];
    definition.outline_cutouts = vec![ring.map(|(x, y)| Point { x_nm: x * MM, y_nm: y * MM }).to_vec()];
    s.open_snapshot(Arc::new(project));
    assert!(s.project().unwrap().boards().next().unwrap().profile_drawings().is_ok(), "the old outline encloses the cut-out");
    let revision = s.revision();
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    for (drawings, reason) in [
        (json!([ids[0]]), "footprint cutouts must be enclosed by board material"),
        (json!([ids[1], ids[2]]), "do not yet support curved Board Outline drawings"),
    ] {
        for dry_run in [true, false] {
            let params = json!({"drawings":drawings,"expected_revision":revision,"dry_run":dry_run});
            let error = s.execute(SET_OUTLINE_FROM_DRAWINGS, &params).unwrap_err().to_string();
            assert!(error.contains("do not form a valid board profile") && error.contains(reason), "{error}");
            assert!(error.contains("footprint-owned outline path at (5000000, -5000000)"), "{error}");
            assert_eq!(s.revision(), revision);
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
        }
    }
    s.execute(SET_OUTLINE_FROM_DRAWINGS, &json!({"drawings":[ids[3]],"expected_revision":revision})).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(s.project().unwrap().boards().next().unwrap().profile_drawings().unwrap().len(), 2);
}

fn edge_drawing(s: &Session) -> Uuid {
    let outline = edge(s);
    s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.layer == outline).unwrap().id
}
