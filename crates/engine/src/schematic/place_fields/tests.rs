use super::*;
use crate::{PLACE_SYMBOL, SET_SYMBOL_FIELDS, persistence::encode_documents};

const MM: i64 = 1_000_000;

/// Run one edit at the current revision.
fn run(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"))
}

fn session() -> Session {
    let mut s = Session::default();
    s.execute("project.new", &json!({})).unwrap();
    s
}

/// Place a symbol and give it a value.
fn symbol(s: &mut Session, definition: &str, x_nm: i64, rotation: u16, value: &str) -> String {
    run(s, PLACE_SYMBOL, json!({"definition":definition,"x_nm":x_nm,"y_nm":0,"rotation":rotation}));
    let id = s.project().unwrap().symbols().last().unwrap().id();
    run(s, SET_SYMBOL_FIELDS, json!({"symbol":id,"value":value}));
    id
}

/// Four upright capacitors 5.08 mm apart, whose values reach into the next capacitor.
fn capacitor_row() -> (Session, Vec<String>) {
    let mut s = session();
    let ids = (0..4).map(|i| symbol(&mut s, "capacitor", i * 4 * GRID_NM, 90, "100nF")).collect();
    (s, ids)
}

fn report(s: &mut Session, extra: Value) -> Value {
    run(s, PLACE_FIELDS, extra)["field_placement"].clone()
}

/// The drawn reference and value texts that still cover something.
fn covering(s: &Session) -> Vec<String> {
    let project = s.project().unwrap();
    let scene = Scene::new(project);
    let mut found = Vec::new();
    for symbol in project.symbols() {
        for field in drawn(project, symbol) {
            if !scene.covered(&symbol.id(), &field.id, &field_box(symbol.position, &field)).is_empty() {
                found.push(format!("{} {}", symbol.id(), field.id));
            }
        }
    }
    found
}

/// The reported case: crowded capacitors end with every field clear, in one undo step that
/// keeps bodies and wiring, and the dry run reports the same moves without editing.
#[test]
fn crowded_capacitors_get_clear_fields_in_one_undo_step() {
    let (mut s, _) = capacitor_row();
    assert!(!covering(&s).is_empty(), "the row starts with covered neighbours");
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let revision = s.revision();

    let preview = run(&mut s, PLACE_FIELDS, json!({"dry_run":true}));
    assert_eq!((preview["dry_run"].clone(), s.revision()), (json!(true), revision));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    let applied = report(&mut s, json!({}));
    assert_eq!(applied, preview["field_placement"]);
    assert_eq!((applied["checked_count"].clone(), applied["blocked_count"].clone()), (json!(8), json!(0)));
    assert!(applied["moved_count"].as_u64().unwrap() > 0);
    assert_eq!(covering(&s), Vec::<String>::new());
    let after = s.snapshot().unwrap();
    assert!(before.same_connectivity(&after));
    assert!(before.symbols().iter().zip(after.symbols()).all(|(a, b)| (a.position, a.pins()) == (b.position, b.pins())));

    let settled = s.revision();
    assert_eq!(report(&mut s, json!({}))["moved_count"], 0);
    assert_eq!(s.revision(), settled, "nothing left to move adds no undo step");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}

/// The result depends on the symbols, not on the order they are listed in.
#[test]
fn request_order_does_not_matter() {
    let (mut s, mut ids) = capacitor_row();
    let forward = report(&mut s, json!({"symbols":ids,"dry_run":true}));
    ids.reverse();
    assert_eq!(report(&mut s, json!({"symbols":ids,"dry_run":true})), forward);
}

/// Text someone placed stays unless asked for; it is counted as kept.
#[test]
fn saved_offsets_are_kept_unless_included() {
    let mut s = session();
    let id = symbol(&mut s, "resistor", 0, 0, "10k");
    let layout = Layout { offset: Some(Point { x_nm: 0, y_nm: 0 }), ..Layout::default() };
    run(&mut s, SET_SYMBOL_FIELDS, json!({"symbol":id,"field_layout":{"value":layout}}));
    let kept = report(&mut s, json!({}));
    assert_eq!((kept["kept_count"].clone(), kept["moved_count"].clone()), (json!(1), json!(0)));
    let moved = report(&mut s, json!({"include_moved":true}));
    assert_eq!((moved["kept_count"].clone(), moved["moved"][0]["field"].clone()), (json!(0), json!("value")));
    assert_eq!(moved["moved"][0]["covers"][0], json!({"kind":"symbol","id":id}));
    assert_eq!(covering(&s), Vec::<String>::new());
}

/// Text with no clear spot stays where it is and names what it covers.
#[test]
fn blocked_text_stays_and_is_reported() {
    let mut s = session();
    let id = symbol(&mut s, "resistor", 0, 0, "10k");
    let wall = vec!["x".repeat(60); 12].join("\n");
    // The second note fills the gaps between the first one's lines.
    for y_nm in [-60 * MM, -52 * MM] {
        run(&mut s, "schematic.place_text", json!({"text":wall,"x_nm":-100 * MM,"y_nm":y_nm,"height_nm":10 * MM}));
    }
    let before = s.snapshot().unwrap();
    let blocked = report(&mut s, json!({}));
    assert_eq!((blocked["moved_count"].clone(), blocked["blocked_count"].clone()), (json!(0), json!(2)), "{blocked}");
    assert_eq!(blocked["blocked"][0]["symbol"], json!(id));
    assert_eq!(blocked["blocked"][0]["covers"][0]["kind"], "text");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// In every pose the saved offset draws the text at the reported sheet position.
#[test]
fn reported_positions_match_the_drawn_text_in_every_pose() {
    for mirrored in [false, true] {
        for rotation in [0, 90, 180, 270] {
            let mut s = session();
            let id = symbol(&mut s, "resistor", 10 * GRID_NM, rotation, "10k");
            if mirrored {
                run(&mut s, "schematic.mirror_symbol", json!({"symbol":id,"axis":"horizontal"}));
            }
            let layout = Layout { offset: Some(Point { x_nm: 0, y_nm: 0 }), ..Layout::default() };
            run(&mut s, SET_SYMBOL_FIELDS, json!({"symbol":id,"field_layout":{"reference":layout,"value":layout}}));
            let moved = report(&mut s, json!({"include_moved":true}));
            assert_eq!(moved["moved_count"], 2, "{rotation} {mirrored}: {moved}");
            let project = s.project().unwrap();
            let symbol = &project.symbols()[0];
            for (field, entry) in drawn(project, symbol).iter().zip(moved["moved"].as_array().unwrap()) {
                let at = Point { x_nm: symbol.position.x_nm + field.offset.x_nm, y_nm: symbol.position.y_nm + field.offset.y_nm };
                assert_eq!((json!(field.id), json!(at)), (entry["field"].clone(), entry["to"].clone()), "{rotation} {mirrored}");
            }
            assert_eq!(covering(&s), Vec::<String>::new(), "{rotation} {mirrored}");
        }
    }
}

/// A label name moved away from its anchor is avoided where it is drawn, not at the anchor.
#[test]
fn a_moved_label_name_is_avoided_where_it_is_drawn() {
    let mut s = session();
    let id = symbol(&mut s, "resistor", 0, 0, "100k");
    let layout = |x_nm, y_nm| Layout { offset: Some(Point { x_nm, y_nm }), ..Layout::default() };
    run(&mut s, SET_SYMBOL_FIELDS, json!({"symbol":id,"field_layout":{"value":layout(20 * MM, 0)}}));
    let add = |s: &mut Session, name: &str, y_nm: i64, text: Layout| {
        run(s, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":0,"y_nm":y_nm,"text":text}));
    };
    add(&mut s, "FAR", 60 * MM, layout(20 * MM, 30 * MM));
    let clear = report(&mut s, json!({"include_moved":true,"dry_run":true}));
    assert_eq!(clear["moved_count"], 0, "{clear}");
    add(&mut s, "SIG", 30 * MM, layout(20 * MM, -30 * MM));
    let moved = report(&mut s, json!({"include_moved":true}));
    assert_eq!((&moved["moved_count"], &moved["moved"][0]["covers"][0]["kind"]), (&json!(1), &json!("net_label")), "{moved}");
    assert_eq!(covering(&s), Vec::<String>::new());
}

/// A label holding a variable takes the room of the value shown on the sheet.
#[test]
fn a_label_variable_is_measured_by_its_value() {
    let mut s = session();
    let id = symbol(&mut s, "resistor", 0, 0, "100k");
    let layout = Layout { offset: Some(Point { x_nm: 20 * MM, y_nm: 0 }), ..Layout::default() };
    run(&mut s, SET_SYMBOL_FIELDS, json!({"symbol":id,"field_layout":{"value":layout}}));
    let set = |s: &mut Session, value: &str| run(s, crate::parameters::SET, json!({"scope":"project","name":"SIGNAL_NAME","value":value}));
    set(&mut s, "A");
    // The name is drawn one grid above the anchor, so on the value's line and ending before it.
    run(&mut s, crate::net_labels::ADD, json!({"name":"${SIGNAL_NAME}","style":"local","x_nm":10 * MM,"y_nm":GRID_NM}));
    let short = report(&mut s, json!({"include_moved":true,"dry_run":true}));
    assert_eq!(short["moved_count"], 0, "{short}");
    set(&mut s, "LONG_SIGNAL_NAME");
    let long = report(&mut s, json!({"include_moved":true,"dry_run":true}));
    assert_eq!((&long["moved_count"], &long["moved"][0]["covers"][0]["kind"]), (&json!(1), &json!("net_label")), "{long}");
}

/// Unknown and repeated symbols refuse the whole request.
#[test]
fn unknown_and_repeated_symbols_are_refused() {
    let (mut s, ids) = capacitor_row();
    let before = s.snapshot().unwrap();
    for symbols in [json!(["symbol-9999"]), json!([ids[0], ids[0]])] {
        assert!(s.execute(PLACE_FIELDS, &json!({"symbols":symbols,"expected_revision":s.revision()})).is_err());
    }
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A leg counts only when it passes through the inside of the text; a slanted one whose box
/// overlaps the text can still miss it.
#[test]
fn legs_count_only_through_the_inside() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let area = Extent { min: p(0, 0), max: p(10, 4) };
    assert!(crosses(&area, p(-5, 2), p(15, 2)));
    assert!(crosses(&area, p(5, 2), p(5, 20)));
    assert!(!crosses(&area, p(-5, 4), p(15, 4)), "along an edge");
    assert!(crosses(&area, p(-2, -2), p(6, 6)));
    assert!(!crosses(&area, p(8, -4), p(16, 4)), "past a corner");
}

/// Text moves off a drawn line, but a rectangle drawn around the symbol and its text is no
/// obstacle.
#[test]
fn drawn_lines_count_and_the_inside_of_a_drawn_frame_does_not() {
    let mut s = session();
    let id = symbol(&mut s, "resistor", 0, 0, "10k");
    let at = |x: i64, y: i64| json!({"x_nm":x * GRID_NM,"y_nm":y * GRID_NM});
    run(&mut s, "schematic.place_graphic", json!({"shape":{"kind":"rectangle","start":at(-40, -40),"end":at(40, 40)}}));
    assert_eq!(covering(&s), Vec::<String>::new());

    let value = {
        let project = s.project().unwrap();
        let symbol = &project.symbols()[0];
        let field = drawn(project, symbol).into_iter().find(|field| field.id == "value").unwrap();
        field_box(symbol.position, &field)
    };
    let x = (value.min.x_nm + value.max.x_nm) / 2;
    let line = json!([{"x_nm":x,"y_nm":value.min.y_nm - GRID_NM / 2},{"x_nm":x,"y_nm":value.max.y_nm + GRID_NM / 2}]);
    run(&mut s, "schematic.place_graphic", json!({"shape":{"kind":"line","points":line}}));
    let drawing = s.project().unwrap().graphics().last().unwrap().object_id();
    let placed = report(&mut s, json!({}));
    assert_eq!((placed["moved_count"].clone(), placed["blocked_count"].clone()), (json!(1), json!(0)));
    assert_eq!(placed["moved"][0]["symbol"], json!(id));
    assert_eq!(placed["moved"][0]["covers"], json!([{"kind":"drawing","id":drawing}]));
    assert_eq!(covering(&s), Vec::<String>::new());
}

/// A drawn line counts with its width and round ends, at any angle. Text that only touches the
/// ink is clear.
#[test]
fn drawn_lines_count_with_their_stroke_width() {
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    let area = Extent { min: at(0, 0), max: at(10 * MM, 2 * MM) };
    let meets = |a, b, width: i64| Leg { ends: [a, b], half_nm: width / 2 }.meets(&area);
    for (a, b) in [
        (at(-5 * MM, 2 * MM + 900_000), at(15 * MM, 2 * MM + 900_000)), // beside the long edge
        (at(10 * MM + 900_000, MM), at(20 * MM, MM)),                   // a round end
        (at(9 * MM, 4 * MM + 200_000), at(12 * MM, MM + 200_000)),      // slanted past a corner
    ] {
        assert!(!meets(a, b, 0), "the centre line misses the text: {a:?}");
        assert!(meets(a, b, 2 * MM), "the ink covers it: {a:?}");
    }
    assert!(!meets(at(-5 * MM, 3 * MM), at(15 * MM, 3 * MM), 2 * MM), "touching is clear");
    // The line's box overlaps the text, but a 1 mm stroke stays 0.35 mm from its corner.
    assert!(!meets(at(9 * MM, 4 * MM + 200_000), at(12 * MM, MM + 200_000), MM));
}

/// Text clear of a wide line's centre but under its ink is moved, and the inside of a wide frame
/// stays available.
#[test]
fn text_under_a_wide_stroke_is_moved() {
    let mut s = session();
    let id = symbol(&mut s, "resistor", 0, 0, "10k");
    let value = {
        let project = s.project().unwrap();
        let symbol = &project.symbols()[0];
        let field = drawn(project, symbol).into_iter().find(|field| field.id == "value").unwrap();
        field_box(symbol.position, &field)
    };
    let corner = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    let frame = json!({"kind":"rectangle","start":corner(-40 * GRID_NM, -40 * GRID_NM),"end":corner(40 * GRID_NM, 40 * GRID_NM)});
    run(&mut s, "schematic.place_graphic", json!({"shape":frame,"stroke_width_nm":2 * MM}));
    assert_eq!(covering(&s), Vec::<String>::new());

    let x = value.max.x_nm + 900_000;
    let line = json!({"kind":"line","points":[corner(x, value.min.y_nm),corner(x, value.max.y_nm)]});
    run(&mut s, "schematic.place_graphic", json!({"shape":line,"stroke_width_nm":2 * MM}));
    let placed = report(&mut s, json!({}));
    let moved = placed["moved"].as_array().unwrap().iter().find(|moved| moved["field"] == "value").expect("the value moves");
    assert_eq!(moved["symbol"], json!(id));
    assert_eq!(moved["covers"][0]["kind"], "drawing");
    assert_eq!(covering(&s), Vec::<String>::new());
}

/// Lettering in a symbol's drawing is avoided on the side of its anchor where the canvas draws
/// it, in every pose.
#[test]
fn symbol_lettering_counts_where_its_pose_draws_it() {
    let mut s = session();
    let (_, mut docs) = crate::library::bundled_documents().find(|(id, _)| *id == "power").unwrap();
    let mut manifest: Value = serde_json::from_str(&docs["library.json"]).unwrap();
    manifest["id"] = json!("lettered");
    let mut definition: Value = serde_json::from_str(&docs["symbols/gnd.json"]).unwrap();
    definition["units"][0]["drawing"] = json!([{"type":"text","at_nm":[0,0],"text":"LETTERS","align":"start"}]);
    docs.retain(|path, _| path == "library.json");
    docs.insert("library.json".into(), manifest.to_string());
    docs.insert("symbols/gnd.json".into(), definition.to_string());
    s.execute(crate::library::sources::LOAD, &json!({"source":"custom","documents":docs})).unwrap();
    let definition = s.libraries().latest_symbol("lettered", "gnd").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    run(
        &mut s,
        PLACE_SYMBOL,
        json!({"library":"lettered","definition":"gnd","definition_revision":definition.revision(),"definition_digest":digest,"x_nm":0,"y_nm":0}),
    );
    let id = s.project().unwrap().symbols()[0].id();
    let width = text_width("LETTERS", GRID_NM);
    for mirrored in [false, true] {
        if mirrored {
            run(&mut s, "schematic.mirror_symbol", json!({"symbol":id,"axis":"horizontal"}));
        }
        for rotation in [0, 90, 180, 270] {
            run(&mut s, "schematic.move_symbol", json!({"symbol":id,"x_nm":0,"y_nm":0,"rotation":rotation}));
            let project = s.project().unwrap();
            assert_eq!(project.symbols()[0].is_mirrored(), mirrored);
            let left = match (rotation, mirrored) {
                (0, false) | (180, true) => 0,
                (0, true) | (180, false) => -width,
                _ => -width / 2,
            };
            let lettering = Extent { min: Point { x_nm: left, y_nm: -GRID_NM / 2 }, max: Point { x_nm: left + width, y_nm: GRID_NM / 2 } };
            let scene = Scene::new(project);
            assert!(scene.obstacles.iter().any(|obstacle| obstacle.kind == Kind::Symbol && obstacle.extent == lettering), "{rotation} {mirrored}");
        }
    }
}
