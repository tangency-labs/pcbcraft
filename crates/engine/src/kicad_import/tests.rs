use super::*;
use crate::persistence::{decode_documents, encode_documents};

const DIVIDER: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/divider.kicad_sch"));

/// A finished file import replaces the open project as one undo step, with the project exactly
/// as the importer built it. A read-only session refuses it and keeps what it has.
#[test]
fn a_finished_file_import_is_adopted_as_one_undo_step() {
    let imported = import(DIVIDER, "Divider").unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Before"})).unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.adopt_kicad_import(&imported).unwrap();
    assert_eq!(revision, session.revision());
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &imported.project));
    session.apply("edit.undo", &json!({})).unwrap();
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &before));

    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(before.clone());
    let revision = reader.revision();
    assert!(matches!(reader.adopt_kicad_import(&imported), Err(CommandError::OutOfScope { command: IMPORT_FILES })));
    assert!(Arc::ptr_eq(&reader.snapshot().unwrap(), &before));
    assert_eq!(reader.revision(), revision);
}

/// Importing the same files again over the project they gave keeps the object IDs the session
/// reserved since then, so a later save cannot hand a retired ID out again.
#[test]
fn a_repeated_file_import_keeps_the_reserved_ids() {
    let imported = import(DIVIDER, "Divider").unwrap();
    let mut session = Session::default();
    session.adopt_kicad_import(&imported).unwrap();
    let wire = json!({
        "from": {"x_nm": 254_000_000, "y_nm": 254_000_000},
        "to": {"x_nm": 266_700_000, "y_nm": 254_000_000},
        "bends": [],
        "expected_revision": session.revision(),
    });
    session.apply("schematic.draw_wire", &wire).unwrap();
    let reserved = session.snapshot().unwrap().numeric_id_high_water;
    assert!(reserved > imported.project.numeric_id_high_water, "the edit reserved new IDs");

    session.adopt_kicad_import(&imported).unwrap();
    let again = session.snapshot().unwrap();
    assert!(again.same_document(&imported.project));
    assert_eq!(again.numeric_id_high_water, reserved);
    assert_eq!(again.highest_id(), imported.project.highest_id(), "only the reservation is kept");
}

#[test]
fn imported_filled_arc_keeps_its_solid_segment() {
    use crate::{
        library_graphics::{Fill, Geometry, Graphic},
        schematic::Shape,
    };
    let source = file(&place("T:Tri", "Q1", 20., 20., 0, "")).replace(
        "(rectangle (start -1.27 -1.27) (end 1.27 1.27))",
        "(arc (start -1 0) (mid 0 1) (end 1 0) (stroke (width 0.2)) (fill (type outline)))",
    );
    let imported = import(&source, "Filled segment").unwrap();
    assert!(imported.project.symbols()[0].unit_definition().graphics().iter().any(|shape| matches!(
        shape, Shape::Graphic(Graphic { geometry: Geometry::Polyline { closed: true, points }, fill: Fill::Solid, .. })
        if points.len() > 3
    )));
}

#[test]
fn imported_local_label_keeps_text_above_its_wire_at_either_end() {
    let source = file(
        r#"(wire (pts (xy 20 30) (xy 40 30)))
           (label "Signal" (at 20 30 0) (effects (font (size 1.27 1.27)) (justify left bottom)))
           (label "Signal" (at 40 30 180) (effects (font (size 1.27 1.27)) (justify right bottom)))"#,
    );
    let imported = import(&source, "Label direction").unwrap();
    let saved = encode_documents(imported.project).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    let [left, right] = reopened.net_labels() else { panic!("expected both labels") };
    let left_text = left.text.as_ref().unwrap();
    let right_text = right.text.as_ref().unwrap();
    assert_eq!((left.at, left.rotation, left_text.align), (crate::schematic::Point { x_nm: 20_000_000, y_nm: 30_000_000 }, 0, TextAlign::Start));
    assert_eq!((right.at, right.rotation, right_text.align), (crate::schematic::Point { x_nm: 40_000_000, y_nm: 30_000_000 }, 180, TextAlign::End));
    let left_offset = left_text.offset.unwrap();
    let right_offset = right_text.offset.unwrap();
    assert_eq!(left_offset.x_nm, right_offset.x_nm);
    assert_eq!(left_offset.y_nm, -right_offset.y_nm);
    assert!(left_offset.x_nm > 0 && left_offset.y_nm < 0);
    assert_eq!((left_text.rotation, right_text.rotation), (0, 0));
}

/// The nets of a project as sorted groups of `reference.pin`, unconnected pins left out.
fn nets(project: &Project) -> BTreeSet<BTreeSet<String>> {
    let connectivity = project.connectivity();
    let mut groups: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    for symbol in project.symbols() {
        let reference = project.reference(symbol);
        for terminal in symbol.terminals() {
            if let Some(net) = connectivity.net_index_for(terminal) {
                groups.entry(net).or_default().insert(format!("{reference}.{}", terminal.number()));
            }
        }
    }
    groups.into_values().filter(|g| g.len() > 1).collect()
}

/// `["R1.2", "R2.1"]` as a net.
fn net(pins: &[&str]) -> BTreeSet<String> {
    pins.iter().map(|p| (*p).to_owned()).collect()
}

#[test]
fn imports_the_divider_with_its_parts_values_and_connections() {
    let imported = import(DIVIDER, "Divider").unwrap();
    let project = &imported.project;
    assert_eq!(project.name, "Divider");
    let mut parts: Vec<(String, String, String)> =
        project.symbols().iter().map(|s| (project.reference(s), s.unit_id().to_owned(), project.value(s).to_owned())).collect();
    parts.sort();
    assert_eq!(
        parts,
        [
            ("#PWR01".into(), "main".into(), "+3V3".into()),
            ("#PWR02".into(), "main".into(), "GND".into()),
            ("R1".into(), "main".into(), "10k".into()),
            ("R2".into(), "main".into(), "10k".into()),
            ("U1".into(), "a".into(), "Buffer2".into()),
            ("U1".into(), "b".into(), "Buffer2".into()),
        ]
    );
    // U1's two units are one part; its shared supply pins appear in both.
    assert_eq!(project.components().count(), 5);
    let found = nets(project);
    assert!(found.contains(&net(&["#PWR01.1", "R1.1"])), "{found:?}");
    assert!(found.contains(&net(&["R1.2", "R2.1"])), "{found:?}");
    assert!(found.contains(&net(&["#PWR02.1", "R2.2"])), "{found:?}");
    let report: Vec<_> = imported.report.notes().collect();
    assert!(!report.iter().any(|(what, _)| what.contains("text")), "{report:?}");
    let texts: Vec<_> = project.texts().iter().map(|t| (t.text.as_str(), t.at.x_nm, t.align)).collect();
    assert_eq!(texts, [("Divider sets VOUT to half of 3.3 V", 90_170_000, TextAlign::Start)]);
}

#[test]
fn an_imported_project_saves_and_reopens_unchanged() {
    let imported = import(DIVIDER, "Divider").unwrap();
    let saved = encode_documents(imported.project.clone()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    assert_eq!(nets(&reopened), nets(&imported.project));
    let symbol = &reopened.symbols()[0].definition;
    assert!(symbol.library.starts_with(LIBRARY_PREFIX) && symbol.library.len() == LIBRARY_PREFIX.len() + 16, "{}", symbol.library);
    // The same file gives the same library identity; a different one does not.
    assert_eq!(import(DIVIDER, "Again").unwrap().project.symbols()[0].definition.library, symbol.library);
    let other = import(&file(&place("T:R", "R1", 0.0, 0.0, 0, "")), "Other").unwrap();
    assert_ne!(other.project.symbols()[0].definition.library, symbol.library);
    assert_eq!(symbol.provenance.as_ref().unwrap().license, "NOASSERTION");
}

/// A file with an asymmetric three-pin symbol `T:Tri`, a two-pin `T:R`, a `power:GND`, and `items`.
fn file(items: &str) -> String {
    let pin = |kind: &str, x: f64, y: f64, angle: u32, number: &str| {
        format!("(pin {kind} line (at {x} {y} {angle}) (length 1.27) (name \"~\") (number \"{number}\"))")
    };
    format!(
        r##"(kicad_sch (version 20231120) (uuid "aaaaaaaa-0000-4000-8000-000000000000")
        (lib_symbols
          (symbol "T:Tri" (property "Reference" "Q") (property "Value" "Tri")
            (symbol "Tri_1_1" (rectangle (start -1.27 -1.27) (end 1.27 1.27)) {} {} {}))
          (symbol "T:R" (property "Reference" "R") (property "Value" "R") (symbol "R_1_1" {} {}))
          (symbol "power:GND" (power) (property "Reference" "#PWR") (property "Value" "GND")
            (symbol "GND_1_1" (pin power_in line (at 0 0 270) (length 0) hide (name "GND") (number "1"))))
          (symbol "power:PWR_FLAG" (power) (property "Reference" "#FLG") (property "Value" "PWR_FLAG")
            (symbol "PWR_FLAG_1_1" (pin power_out line (at 0 0 90) (length 0) (name "pwr") (number "1"))))
          (symbol "T:Dual" (property "Reference" "U") (property "Value" "Dual")
            (symbol "Dual_0_1" (pin passive line (at 0 5.08 270) (length 1.27) (number "5")))
            (symbol "Dual_1_1" (pin passive line (at -5.08 0 0) (length 1.27) (number "1")))
            (symbol "Dual_2_1" (pin passive line (at -5.08 0 0) (length 1.27) (number "2")))))
        {items})"##,
        pin("input", -3.81, 0.0, 0, "1"),
        pin("output", 3.81, 1.27, 180, "2"),
        pin("passive", 0.0, -3.81, 90, "3"),
        pin("passive", 0.0, 3.81, 270, "1"),
        pin("passive", 0.0, -3.81, 90, "2"),
    )
}

/// A placed symbol line for [`file`].
fn place(lib: &str, reference: &str, x: f64, y: f64, angle: u32, mirror: &str) -> String {
    let mirror = if mirror.is_empty() { String::new() } else { format!("(mirror {mirror})") };
    // A power symbol's Value is its net name, the same as its pin's.
    let value = lib.strip_prefix("power:").unwrap_or("v");
    format!(r#"(symbol (lib_id "{lib}") (at {x} {y} {angle}) {mirror} (unit 1) (property "Reference" "{reference}") (property "Value" "{value}"))"#)
}

/// A wire line for [`file`] through the given points in millimetres.
fn wire(points: &[(f64, f64)]) -> String {
    format!("(wire (pts {}))", points.iter().map(|(x, y)| format!("(xy {x} {y})")).collect::<String>())
}

#[test]
fn every_rotation_and_mirror_puts_each_pin_where_kicad_does() {
    let mut items = String::new();
    let mut expected = Vec::new();
    for (i, (angle, mirror)) in [0, 90, 180, 270].into_iter().flat_map(|a| [(a, ""), (a, "x"), (a, "y")]).enumerate() {
        let (x, y) = (25.4 * (i % 4) as f64, 25.4 * (i / 4) as f64);
        items.push_str(&place("T:Tri", &format!("Q{}", i + 1), x, y, angle, mirror));
        let symbol = PlacedSymbol {
            uuid: None,
            lib_symbol: "T:Tri".into(),
            lib_id: "T:Tri".into(),
            at: Point { x_nm: (x * 1e6).round() as i64, y_nm: (y * 1e6).round() as i64 },
            rotation_mdeg: angle as i32 * 1000,
            mirror: match mirror {
                "x" => Mirror::X,
                "y" => Mirror::Y,
                _ => Mirror::None,
            },
            unit: 1,
            declared_unit: 1,
            body_style: 1,
            reference: format!("Q{}", i + 1),
            reference_from: Default::default(),
            instances: Vec::new(),
            properties: Vec::new(),
            alternates: Default::default(),
            in_bom: true,
            on_board: true,
            dnp: false,
            exclude_from_sim: false,
            in_pos_files: true,
        };
        for (number, (px, py)) in [("1", (-3.81, 0.0)), ("2", (3.81, 1.27)), ("3", (0.0, -3.81))] {
            let library = Point { x_nm: (px * 1e6_f64).round() as i64, y_nm: (py * 1e6_f64).round() as i64 };
            expected.push((symbol.reference.clone(), number.to_owned(), kicad_pin_position(&symbol, library).unwrap()));
        }
    }
    let imported = import(&file(&items), "Poses").unwrap();
    let project = &imported.project;
    let mut found = Vec::new();
    for symbol in project.symbols() {
        for (terminal, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
            found.push((project.reference(symbol), terminal.number().to_owned(), Point { x_nm: at.x_nm, y_nm: at.y_nm }));
        }
    }
    found.sort();
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn kicad_pin_rules_turn_counterclockwise_then_mirror() {
    let symbol = |rotation_mdeg, mirror| PlacedSymbol {
        uuid: None,
        lib_symbol: String::new(),
        lib_id: String::new(),
        at: Point { x_nm: 0, y_nm: 0 },
        rotation_mdeg,
        mirror,
        unit: 1,
        declared_unit: 1,
        body_style: 1,
        reference: String::new(),
        reference_from: Default::default(),
        instances: Vec::new(),
        properties: Vec::new(),
        alternates: Default::default(),
        in_bom: true,
        on_board: true,
        dnp: false,
        exclude_from_sim: false,
        in_pos_files: true,
    };
    // A pin to the right of the origin in the library (y upward).
    let right = Point { x_nm: 10, y_nm: 0 };
    let up = Point { x_nm: 0, y_nm: 10 };
    let p = |x, y| Point { x_nm: x, y_nm: y };
    assert_eq!(kicad_pin_position(&symbol(0, Mirror::None), right), Some(p(10, 0)));
    // A quarter turn counterclockwise takes the right-hand pin to the top: y -10 on the sheet.
    assert_eq!(kicad_pin_position(&symbol(90_000, Mirror::None), right), Some(p(0, -10)));
    // The library's up is the sheet's up.
    assert_eq!(kicad_pin_position(&symbol(0, Mirror::None), up), Some(p(0, -10)));
    assert_eq!(kicad_pin_position(&symbol(0, Mirror::Y), right), Some(p(-10, 0)));
    assert_eq!(kicad_pin_position(&symbol(0, Mirror::X), up), Some(p(0, 10)));
    // Turned first, then mirrored left to right: the top pin stays on top.
    assert_eq!(kicad_pin_position(&symbol(90_000, Mirror::Y), right), Some(p(0, -10)));
}

/// A wire that ends on another wire's middle without a junction dot is refused with its point:
/// KiCad 10 leaves it unconnected (its netlist keeps the two apart and its ERC flags the loose
/// end), but a native wire would join it. A crossing without a dot doesn't connect, and a dot
/// at the T joins the wires.
#[test]
fn t_joints_without_a_dot_refuse_and_crossings_without_a_dot_do_not_connect() {
    // R1 vertical at x=0: pins at y=-3.81 (1) and 3.81 (2). R2 at x=10.16.
    // A wire from R1.2 runs right and ends on the middle of a vertical wire to R2.2 (a T).
    // A horizontal wire from R3.1 crosses that vertical wire without a dot.
    let items = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("T:R", "R2", 10.16, 0.0, 0, ""),
        place("T:R", "R3", -10.16, 15.24, 90, ""),
        wire(&[(0.0, 3.81), (0.0, 7.62), (10.16, 7.62)]),
        wire(&[(10.16, 3.81), (10.16, 20.32)]),
        // R3 turned a quarter: its pin 1 is at the left, pin 2 at the right.
        wire(&[(-6.35, 15.24), (15.24, 15.24)]),
    ]
    .concat();
    let refused = import(&file(&items), "T");
    assert!(
        matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("a wire ends on another wire's middle at (10.16 mm, 7.62 mm) without a junction dot")),
        "{refused:?}"
    );

    let dotted = [items, "(junction (at 10.16 7.62))".into()].concat();
    let found = nets(&import(&file(&dotted), "T").unwrap().project);
    assert_eq!(found, BTreeSet::from([net(&["R1.2", "R2.2"])]), "{found:?}");
}

/// A pin that sits on a wire's middle, where the wire isn't broken, is refused with the part,
/// pin and point, since KiCad leaves it off that wire's net; a junction dot on the pin joins it.
#[test]
fn a_pin_on_a_wire_middle_refuses_without_a_dot() {
    // R1 and R3 are joined by a wire under them; R2's lower pin sits on that wire's middle.
    let items = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("T:R", "R2", 10.16, 3.81, 0, ""),
        place("T:R", "R3", 20.32, 0.0, 0, ""),
        wire(&[(0.0, 3.81), (0.0, 7.62), (20.32, 7.62), (20.32, 3.81)]),
    ]
    .concat();
    let refused = import(&file(&items), "Pin");
    assert!(
        matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("R2 pin 2 sits on a wire's middle at (10.16 mm, 7.62 mm) without a junction dot")),
        "{refused:?}"
    );

    let dotted = [items, "(junction (at 10.16 7.62))".into()].concat();
    let imported = import(&file(&dotted), "Pin").unwrap();
    assert_eq!(nets(&imported.project), BTreeSet::from([net(&["R1.2", "R2.2", "R3.2"])]));
}

#[test]
fn a_junction_dot_joins_crossing_wires() {
    let items = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("T:R", "R2", -10.16, 7.62, 90, ""),
        wire(&[(0.0, 3.81), (0.0, 12.7)]),
        wire(&[(-6.35, 7.62), (6.35, 7.62)]),
        "(junction (at 0 7.62))".into(),
    ]
    .concat();
    let found = nets(&import(&file(&items), "Dot").unwrap().project);
    assert_eq!(found, BTreeSet::from([net(&["R1.2", "R2.2"])]), "{found:?}");
}

#[test]
fn a_power_symbol_on_a_pin_or_a_label_on_a_pin_connects_like_kicad() {
    let items = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("T:R", "R2", 10.16, 0.0, 0, ""),
        // GND sits right on R1's lower pin, with no wire.
        place("power:GND", "#PWR01", 0.0, 3.81, 0, ""),
        // And on a wire from R2's lower pin.
        place("power:GND", "#PWR02", 10.16, 7.62, 0, ""),
        wire(&[(10.16, 3.81), (10.16, 7.62)]),
        // Labels named alike on the two upper pins.
        r#"(label "TOP" (at 0 -3.81 0)) (label "TOP" (at 10.16 -3.81 0))"#.into(),
    ]
    .concat();
    let imported = import(&file(&items), "Power").unwrap();
    let found = nets(&imported.project);
    assert!(found.contains(&net(&["#PWR01.1", "#PWR02.1", "R1.2", "R2.2"])), "{found:?}");
    assert!(found.contains(&net(&["R1.1", "R2.1"])), "{found:?}");
}

#[test]
fn what_would_change_connections_refuses_the_whole_file() {
    let refused = |items: &str| match import(&file(items), "x") {
        Err(CommandError::InvalidParams(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    let sheet = r#"(sheet (at 0 0) (size 10 10) (property "Sheetname" "A") (property "Sheetfile" "a.kicad_sch"))"#;
    assert!(refused(sheet).contains("sub-sheet"));
    assert!(refused("(bus (pts (xy 0 0) (xy 5 5)))").contains("a bus from (0.00 mm, 0.00 mm) to (5.00 mm, 5.00 mm) is diagonal"));
    assert!(refused(r#"(hierarchical_label "X" (at 0 0 0))"#).contains("hierarchical labels"));
    assert!(refused(&wire(&[(0.0, 0.0), (2.54, 2.54)])).contains("diagonal"));
    assert!(refused(&place("T:Missing", "U1", 0.0, 0.0, 0, "")).contains("doesn't hold"));
    assert!(refused(&place("T:R", "R1", 0.0, 0.0, 45, "")).contains("quarter turn"));
}

/// Every diagonal wire piece is named in one refusal, in file order (#834).
#[test]
fn every_diagonal_wire_is_named_in_file_order() {
    let refused = |items: &str| match import(&file(items), "x") {
        Err(CommandError::InvalidParams(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    // Listed out of coordinate order, so file order is what the message must follow; the
    // second wire's diagonal piece follows a straight one.
    let items =
        [wire(&[(20.32, 5.08), (22.86, 7.62)]), wire(&[(0.0, 10.16), (2.54, 10.16), (5.08, 12.7)]), wire(&[(10.16, 0.0), (7.62, 2.54)])].concat();
    let message = refused(&items);
    let lines: Vec<&str> = message.lines().filter(|line| line.contains("diagonal")).collect();
    assert_eq!(
        lines,
        [
            "- a wire from (20.32 mm, 5.08 mm) to (22.86 mm, 7.62 mm) is diagonal",
            "- a wire from (2.54 mm, 10.16 mm) to (5.08 mm, 12.70 mm) is diagonal",
            "- a wire from (10.16 mm, 0.00 mm) to (7.62 mm, 2.54 mm) is diagonal",
        ],
        "{message}"
    );
}

/// More diagonal pieces than a refusal names: the first 20 are named, the rest counted (#834).
#[test]
fn diagonal_wires_past_the_refusal_cap_are_counted() {
    let items: String = (0..25).map(|i| wire(&[(2.54 * i as f64, 0.0), (2.54 * i as f64 + 2.54, 2.54)])).collect();
    let message = match import(&file(&items), "x") {
        Err(CommandError::InvalidParams(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    let named: Vec<&str> = message.lines().filter(|line| line.contains("diagonal")).collect();
    assert_eq!(named.len(), 20, "{message}");
    assert_eq!(named[0], "- a wire from (0.00 mm, 0.00 mm) to (2.54 mm, 2.54 mm) is diagonal");
    assert_eq!(named[19], "- a wire from (48.26 mm, 0.00 mm) to (50.80 mm, 2.54 mm) is diagonal");
    assert_eq!(message.lines().last(), Some("- and 5 more"), "{message}");
}

/// Two diagonal pieces from the same point are two reasons, told apart by their far ends (#834).
#[test]
fn diagonal_wires_sharing_a_start_are_named_separately() {
    let items = [wire(&[(0.0, 0.0), (2.54, 2.54)]), wire(&[(0.0, 0.0), (2.54, -2.54)])].concat();
    let message = match import(&file(&items), "x") {
        Err(CommandError::InvalidParams(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    let lines: Vec<&str> = message.lines().filter(|line| line.contains("diagonal")).collect();
    assert_eq!(
        lines,
        ["- a wire from (0.00 mm, 0.00 mm) to (2.54 mm, 2.54 mm) is diagonal", "- a wire from (0.00 mm, 0.00 mm) to (2.54 mm, -2.54 mm) is diagonal",],
        "{message}"
    );
}

/// Pieces whose ends differ only past the second decimal are still named apart, and every one of
/// them past the refusal cap is counted (#834).
#[test]
fn diagonal_wires_differing_past_two_decimals_are_named_and_counted_apart() {
    let items: String = (1..=22).map(|i| wire(&[(0.0, 0.0), (2.54 + 0.001 * f64::from(i), 2.54)])).collect();
    let message = match import(&file(&items), "x") {
        Err(CommandError::InvalidParams(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    let named: Vec<&str> = message.lines().filter(|line| line.contains("diagonal")).collect();
    assert_eq!(named.len(), 20, "{message}");
    assert_eq!(named[0], "- a wire from (0.00 mm, 0.00 mm) to (2.541 mm, 2.54 mm) is diagonal");
    assert_eq!(named[1], "- a wire from (0.00 mm, 0.00 mm) to (2.542 mm, 2.54 mm) is diagonal");
    assert_eq!(message.lines().last(), Some("- and 2 more"), "{message}");
}

/// A diagonal wire is refused together with the file's other reasons, such as a diagonal bus
/// (#834).
#[test]
fn diagonal_wires_are_refused_with_other_reasons() {
    let items = ["(bus (pts (xy 0 20) (xy 5 25)))".to_owned(), wire(&[(0.0, 0.0), (2.54, 2.54)])].concat();
    let message = match import(&file(&items), "x") {
        Err(CommandError::InvalidParams(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    assert!(message.contains("a bus from (0.00 mm, 20.00 mm) to (5.00 mm, 25.00 mm) is diagonal"), "{message}");
    assert!(message.contains("- a wire from (0.00 mm, 0.00 mm) to (2.54 mm, 2.54 mm) is diagonal"), "{message}");
    assert!(!message.contains("more"), "{message}");
}

/// Preserve the direct contact both on its own and when a wire branches from it.
#[test]
fn touching_pins_stay_connected_after_save_and_reopen() {
    for branch in [false, true] {
        let mut items = [place("T:R", "R1", 0.0, 0.0, 0, ""), place("T:R", "R2", 0.0, 7.62, 0, "")].concat();
        let mut pins = vec!["R1.2", "R2.1"];
        if branch {
            items.push_str(&place("T:R", "R3", 10.16, 0.0, 0, ""));
            items.push_str(&wire(&[(0.0, 3.81), (10.16, 3.81)]));
            pins.push("R3.2");
        }
        let project = import(&file(&items), "Touching pins").unwrap().project;
        let expected = BTreeSet::from([net(&pins)]);
        assert_eq!(nets(&project), expected);
        assert_eq!(project.wires().len(), 1 + usize::from(branch));
        let contact = project.wires().last().unwrap();
        assert_eq!(project.wire_path(contact), [crate::schematic::Point { x_nm: 0, y_nm: 3_810_000 }]);

        let reopened = decode_documents(&encode_documents(project).unwrap()).unwrap();
        assert_eq!(nets(&reopened), expected);
        assert_eq!(reopened.wire_path(reopened.wires().last().unwrap()).len(), 1);
    }
}

#[test]
fn symbols_the_native_format_cant_hold_are_refused_by_name() {
    let symbol = |pins: &str| {
        format!(
            r#"(kicad_sch (version 20231120) (lib_symbols (symbol "L:Wide" (property "Reference" "U") (symbol "Wide_1_1" {pins})))
            (symbol (lib_id "L:Wide") (at 0 0 0) (unit 1) (property "Reference" "U1")))"#
        )
    };
    let message = |text: String| match import(&text, "x") {
        Err(CommandError::InvalidParams(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    let far = message(symbol(r#"(pin passive line (at 500.001 0 180) (length 2.54) (number "1"))"#));
    assert!(far.contains("`L:Wide`") && far.contains("500 mm"), "{far}");
    let hidden = message(symbol(r#"(pin power_in line (at 0 0 0) (length 2.54) hide (name "VCC") (number "1"))"#));
    assert!(hidden.contains("hidden power pin"), "{hidden}");
    let long_number = message(symbol(r#"(pin passive line (at 0 0 0) (length 2.54) (number "123456789"))"#));
    assert!(long_number.contains("1 to 8"), "{long_number}");
}

/// A symbol with a pin beyond 100 mm keeps its pins, leads and body in format 8 through native
/// reopen and the symbol editor. One whose pins fit 100 mm converts as it did before format 8:
/// its older format, with the drawing beyond 100 mm left out and reported.
#[test]
fn symbols_with_pins_beyond_100_mm_use_the_wide_format_and_survive_native_reopen() {
    let text = r#"(kicad_sch (version 20231120) (paper "A1")
      (lib_symbols
        (symbol "L:Tall" (property "Reference" "U")
          (symbol "Tall_0_1" (rectangle (start -5.08 116.84) (end 5.08 -114.3)))
          (symbol "Tall_1_1"
            (pin passive line (at -7.62 116.84 0) (length 2.54) (number "1"))
            (pin passive line (at -7.62 -114.3 0) (length 2.54) (number "2"))))
        (symbol "L:Short" (property "Reference" "U")
          (symbol "Short_0_1" (rectangle (start -5.08 116.84) (end 5.08 -114.3)))
          (symbol "Short_1_1"
            (pin passive line (at -7.62 2.54 0) (length 2.54) (number "1"))
            (pin passive line (at -7.62 -2.54 0) (length 2.54) (number "2")))))
      (symbol (lib_id "L:Tall") (at 100 200 0) (unit 1) (property "Reference" "U1") (property "Value" "v"))
      (symbol (lib_id "L:Short") (at 300 200 0) (unit 1) (property "Reference" "U2") (property "Value" "v"))
      (wire (pts (xy 92.38 83.16) (xy 80 83.16)))
      (wire (pts (xy 80 83.16) (xy 80 314.3)))
      (wire (pts (xy 80 314.3) (xy 92.38 314.3))))"#;
    let imported = import(text, "Tall symbol").unwrap();
    let notes: Vec<_> = imported.report.notes().collect();
    assert_eq!(notes, [("symbol drawings that are empty or beyond 100 mm left out", 1)], "only the short symbol's body is out of its reach");
    let saved = encode_documents(imported.project).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    assert_eq!(nets(&reopened), BTreeSet::from([net(&["U1.1", "U1.2"])]));

    let tall = reopened.symbols().iter().find(|s| reopened.reference(s) == "U1").unwrap();
    assert_eq!(tall.definition.format(), crate::library::SYMBOL_FORMAT_V8);
    let positions: Vec<_> = tall.pins().into_iter().map(|point| (point.x_nm, point.y_nm)).collect();
    assert_eq!(positions, [(92_380_000, 83_160_000), (92_380_000, 314_300_000)]);
    assert!(tall.unit_definition().pins().iter().all(|pin| pin.appearance.is_some()), "both leads are within the wide reach");
    assert_eq!(tall.unit_definition().drawing.len(), 1, "the body taller than 200 mm is kept");
    let native = crate::authoring::Item::from_symbol(&tall.definition).unwrap().native().unwrap();
    assert_eq!(native["format"], crate::library::SYMBOL_FORMAT_V8);
    let editor = crate::authoring::Session::new(crate::authoring::Item::edit_symbol(&tall.definition).unwrap(), false).unwrap();
    assert_eq!(editor.snapshot().native().unwrap()["units"], native["units"], "the symbol editor opens the wide geometry unchanged");
    assert_eq!(crate::library::read_saved_copy(native).unwrap().default_unit().pins(), tall.unit_definition().pins());

    let short = reopened.symbols().iter().find(|s| reopened.reference(s) == "U2").unwrap();
    assert_eq!(short.definition.format(), crate::library::SYMBOL_FORMAT_V4);
    assert!(short.unit_definition().drawing.is_empty());

    // Near the sheet edge the far pin decides, exactly as for the narrower exact formats.
    let tall_id = tall.id();
    let mut session = crate::Session::default();
    session.open_snapshot(reopened);
    let revision = session.revision();
    let error = session
        .apply(crate::MOVE_SYMBOL, &json!({"symbol":tall_id,"x_nm":0,"y_nm":crate::MAX_CENTER_NM - 100_000_000,"expected_revision":revision}))
        .unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(message) if message.contains("pin outside the schematic bounds")));
    assert_eq!(session.revision(), revision);
}

#[test]
fn exact_pins_and_pinless_mechanical_symbols_survive_native_reopen() {
    let text = r#"(kicad_sch (version 20231120)
      (lib_symbols
        (symbol "L:Wide" (property "Reference" "U")
          (symbol "Wide_1_1"
            (pin passive line (at 15.24 0.75 180) (length 2.54) (number "1"))
            (pin passive line (at 25.01 0.75 0) (length 2.54) (number "2"))))
        (symbol "L:Marker" (property "Reference" "FID")
          (symbol "Marker_1_1" (circle (center 0 0) (radius 1)))))
      (symbol (lib_id "L:Wide") (at 0 0 0) (unit 1) (property "Reference" "U1"))
      (symbol (lib_id "L:Marker") (at 20 2 0) (unit 1) (property "Reference" "FID1"))
      (wire (pts (xy 15.24 -0.75) (xy 25.01 -0.75))))"#;
    let imported = import(text, "Exact pins").unwrap();
    let saved = encode_documents(imported.project).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    let part = reopened.symbols().iter().find(|s| reopened.reference(s) == "U1").unwrap();
    assert_eq!(part.definition.format(), crate::library::SYMBOL_FORMAT_V6);
    let positions: Vec<_> = part.pins().into_iter().map(|point| (point.x_nm, point.y_nm)).collect();
    assert_eq!(positions, [(15_240_000, -750_000), (25_010_000, -750_000)]);
    assert_eq!(nets(&reopened), BTreeSet::from([net(&["U1.1", "U1.2"])]));
    let marker = reopened.symbols().iter().find(|s| reopened.reference(s) == "FID1").unwrap();
    assert!(marker.terminals().is_empty());
    assert!(marker.definition.pins().is_empty());
    assert!(!marker.unit_definition().graphics().is_empty());
    for symbol in [part, marker] {
        let item = crate::authoring::Item::from_symbol(&symbol.definition).unwrap();
        let native = item.native().unwrap();
        assert_eq!(native["format"], crate::library::SYMBOL_FORMAT_V6);
        let edited_copy = crate::library::read_saved_copy(native).unwrap();
        assert_eq!(edited_copy.default_unit().pins(), symbol.unit_definition().pins());
    }
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let part_id = part.id();
    let mut session = crate::Session::default();
    session.open_snapshot(reopened);
    let revision = session.revision();
    let error =
        session.apply(crate::MOVE_SYMBOL, &json!({"symbol":part_id,"x_nm":crate::MAX_CENTER_NM,"y_nm":0,"expected_revision":revision})).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(message) if message.contains("pin outside the schematic bounds")));
    assert_eq!(session.revision(), revision);
}

#[test]
fn pin_labels_keep_source_scale_rotation_and_inset() {
    use crate::{
        library_graphics::Geometry,
        schematic::{Shape, TextAlign},
    };
    let source = r#"(kicad_sch (version 20231120)
      (lib_symbols
        (symbol "L:Amp" (pin_names (offset 0.127)) (property "Reference" "U")
          (symbol "Amp_1_1"
            (pin power_in line (at 0 3.81 270) (length 2.54)
              (name "V+" (effects (font (size 1 1)))) (number "1" (effects (font (size 0.8 0.8)))))
            (pin power_in line (at 0 -3.81 90) (length 2.54)
              (name "V-") (number "2")))))
      (symbol (lib_id "L:Amp") (at 0 0 0) (unit 1) (property "Reference" "U1")))"#;
    let imported = import(source, "Pin text").unwrap();
    let saved = encode_documents(imported.project).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    let graphics = reopened.symbols()[0].unit_definition().graphics();
    let text = |name: &str| {
        graphics
            .iter()
            .find_map(|graphic| {
                let Shape::Graphic(graphic) = graphic else { return None };
                match &graphic.geometry {
                    Geometry::Text { text, at, height_nm, rotation, align } if text == name => Some((*at, *height_nm, *rotation, *align)),
                    _ => None,
                }
            })
            .unwrap()
    };
    let (at, height, rotation, align) = text("V+");
    assert_eq!((at.x_nm, at.y_nm, height, rotation, align), (0, -1_143_000, 1_000_000, 270, TextAlign::End));
    let (at, _, rotation, align) = text("V-");
    assert_eq!((at.y_nm, rotation, align), (1_143_000, 270, TextAlign::Start));
    let (at, height, rotation, align) = text("1");
    assert!(at.x_nm < 0);
    assert_eq!((height, rotation, align), (800_000, 270, TextAlign::Middle));

    let beside = import(&source.replace("(offset 0.127)", "(offset 0)"), "Pin text").unwrap();
    let graphics = beside.project.symbols()[0].unit_definition().graphics();
    assert!(graphics.iter().any(|shape| matches!(shape,
        Shape::Graphic(graphic) if matches!(&graphic.geometry,
            Geometry::Text { text, at, rotation: 270, align: TextAlign::Middle, .. } if text == "V+" && at.x_nm > 0 && at.y_nm == -2_540_000))));

    let default = import(&source.replace("(pin_names (offset 0.127))", ""), "Pin text").unwrap();
    let unit = default.project.symbols()[0].unit_definition();
    assert_eq!(unit.pins()[0].appearance.as_ref().unwrap().name_offset_nm, Some(508_000));
}

#[test]
fn shared_symbol_contacts_preserve_pin_identity_and_nets_through_reopen() {
    let fixture = |items: &str| {
        format!(
            r#"(kicad_sch (version 20231120)
            (lib_symbols (symbol "L:Stack" (property "Reference" "U")
              (symbol "Stack_1_1"
                (pin passive line (at 0 0 0) (length 2.54) (number "1"))
                (pin passive line (at 0 0 0) (length 2.54) (number "2")))))
            (symbol (lib_id "L:Stack") (at 0 0 0) (unit 1) (property "Reference" "U1"))
            (symbol (lib_id "L:Stack") (at 20 0 0) (unit 1) (property "Reference" "U2"))
            {items})"#
        )
    };
    let separate = BTreeSet::from([net(&["U1.1", "U1.2"]), net(&["U2.1", "U2.2"])]);
    let bare = import(&fixture(""), "Bare contacts").unwrap().project;
    assert_eq!(nets(&bare), separate);
    let marked = import(&fixture("(no_connect (at 0 0))"), "Marked contact").unwrap().project;
    assert_eq!(nets(&marked), separate);
    let report = marked.check_no_connects(0);
    assert_eq!(report.total_markers, 2);
    assert!(report.markers.iter().all(|marker| marker.issues.is_empty()));
    assert_eq!(report.total_findings, 2, "the two pins of the unmarked second symbol are unused");

    let mut session = crate::Session::default();
    session.open_snapshot(bare);
    session
        .apply(
            crate::DRAW_WIRE,
            &json!({"from":{"x_nm":10_000_000,"y_nm":0},"to":{"x_nm":10_000_000,"y_nm":5_000_000},"bends":[],"expected_revision":session.revision()}),
        )
        .unwrap();
    let route = &session.project().unwrap().wires()[0];
    let route_id = route.id();
    let free_end = route.endpoints()[0].inspect()["junction"].clone();
    session
        .apply(
            crate::MOVE_WIRE_SEGMENT,
            &json!({"wire":route_id,"at":{"x_nm":10_000_000,"y_nm":2_000_000},"to":{"x_nm":0,"y_nm":2_000_000},
                "connect_ends":[free_end],"expected_revision":session.revision()}),
        )
        .unwrap();
    let project = session.project().unwrap();
    assert_eq!(project.wires()[0].terminals().len(), 1);
    assert_eq!(nets(project), separate);

    let touching = import(&fixture("").replace("(at 20 0 0)", "(at 0 0 0)"), "Touching shared pins").unwrap().project;
    let expected_touch = BTreeSet::from([net(&["U1.1", "U1.2", "U2.1", "U2.2"])]);
    assert_eq!(nets(&touching), expected_touch);
    let reopened_touch = decode_documents(&encode_documents(touching).unwrap()).unwrap();
    assert_eq!(nets(&reopened_touch), expected_touch);

    let wired = import(&fixture(&wire(&[(0.0, 0.0), (20.0, 0.0)])), "Wired contacts").unwrap().project;
    let saved = encode_documents(wired).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    let expected = BTreeSet::from([net(&["U1.1", "U1.2", "U2.1", "U2.2"])]);
    assert_eq!(nets(&reopened), expected);
    assert_eq!(reopened.wires().len(), 1);
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    for symbol in reopened.symbols() {
        assert_eq!(symbol.definition.format(), crate::library::SYMBOL_FORMAT_V7);
        assert_eq!(symbol.terminals().len(), 2);
        let copy = crate::authoring::Item::from_symbol(&symbol.definition).unwrap().native().unwrap();
        assert_eq!(copy["format"], crate::library::SYMBOL_FORMAT_V7);
        copy["units"][0]["pins"].as_array().filter(|pins| pins.len() == 2).expect("both terminal appearances");
    }
}

#[test]
fn no_connect_marks_land_on_pins() {
    let items = [place("T:Tri", "Q1", 0.0, 0.0, 0, ""), "(no_connect (at 3.81 -1.27))".into(), "(no_connect (at 50 50))".into()].concat();
    let imported = import(&file(&items), "NC").unwrap();
    let part = imported.project.components().next().unwrap();
    assert_eq!(part.no_connects.keys().collect::<Vec<_>>(), ["2"]);
    assert!(imported.report.notes().any(|(what, n)| what == "no-connect marks not on a pin or wire end left out" && n == 1));
}

#[test]
fn the_command_replaces_the_project_in_one_undoable_step_or_changes_nothing() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Before"})).unwrap();
    let before = session.snapshot().unwrap();
    let refused = session.execute(IMPORT, &json!({"name": "Bus", "text": file("(bus (pts (xy 0 0) (xy 5 5)))")}));
    assert!(matches!(refused, Err(CommandError::InvalidParams(m)) if m.contains("diagonal")));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    let result = session.execute(IMPORT, &json!({"name": "Divider", "text": DIVIDER})).unwrap();
    assert_eq!(result["revision"], session.revision());
    assert!(result["report"].is_array());
    assert_eq!(session.project().unwrap().texts().len(), 1);
    assert_eq!(session.project().unwrap().name, "Divider");
    assert_eq!(session.project().unwrap().symbols().len(), 6);
    session.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &session.snapshot().unwrap());
}

#[test]
fn read_only_sessions_cannot_import() {
    let mut session = Session::with_scope(crate::SessionScope::ReadOnly);
    let result = session.execute(IMPORT, &json!({"text": DIVIDER}));
    assert!(matches!(result, Err(CommandError::OutOfScope { .. })), "{result:?}");
}

/// Pins that touch in the file connect there as one stack. Placing a mirrored part does not connect its
/// pins on the way, which a stack that is not connected yet would refuse.
#[test]
fn a_mirrored_part_joins_a_stack_of_touching_pins() {
    let items = place("T:Tri", "Q1", 0.0, 0.0, 0, "") + &place("T:Tri", "Q2", -7.62, 0.0, 180, "") + &place("T:Tri", "Q3", -7.62, 0.0, 0, "y");
    let project = import(&file(&items), "Mirrored stack").unwrap().project;
    assert!(nets(&project).iter().any(|pins| pins.is_superset(&net(&["Q1.1", "Q2.1", "Q3.1"]))), "{:?}", nets(&project));
}

#[test]
fn the_net_check_refuses_a_project_whose_connections_differ_from_the_file() {
    let imported = import(DIVIDER, "Divider").unwrap();
    let mut schematic = pcbcraft_kicad::read_schematic(DIVIDER).unwrap();
    let mut report = Report::default();
    let converted: BTreeMap<&str, symbols::Converted> = schematic
        .lib_symbols
        .iter()
        .map(|(name, symbol)| {
            (name.as_str(), symbols::convert(symbol, symbols::native_id(name), &mut symbols::MAX_DRAWING_WORK.clone(), &mut report, false).unwrap())
        })
        .collect();
    // The import places symbols in file order, so the n-th native placement is the n-th KiCad one.
    let mut natives: Vec<_> = imported.project.symbols().iter().collect();
    natives.sort_by_key(|s| s.ordinal);
    let library_pins = LibraryPins::new(&schematic, schematic.symbols.iter().map(|s| s.lib_symbol.as_str()));
    let placed: Vec<Placed> = natives
        .iter()
        .zip(&schematic.symbols)
        .enumerate()
        .map(|(source, (native, symbol))| Placed {
            source,
            symbol: native.ordinal,
            component: native.component,
            pins: pins_of(symbol, &library_pins).unwrap(),
        })
        .collect();
    let segments = |s: &Schematic| wiring::segments(&s.wires.iter().map(|w| w.points.clone()).collect::<Vec<_>>()).unwrap();
    assert!(check_nets(&schematic, &segments(&schematic), &placed, &converted, &imported.project).is_ok());
    // Without the wire from R1 down to the junction, KiCad would leave R1.2 apart.
    schematic.wires.retain(|w| w.uuid.as_deref() != Some("0d1e0000-0000-4000-8000-000000000202"));
    let wrong = check_nets(&schematic, &segments(&schematic), &placed, &converted, &imported.project);
    assert!(matches!(&wrong, Err(CommandError::InvalidParams(m)) if m.contains("differ")), "{wrong:?}");
}

#[test]
fn an_unreadable_item_that_could_connect_refuses_the_file() {
    // A pin without a number would silently drop the wire to it.
    let text = r#"(kicad_sch (version 20231120) (lib_symbols (symbol "L:X" (property "Reference" "U")
        (symbol "X_1_1" (pin passive line (at 0 0 0) (length 1.27) (number "1")) (pin passive line (at 2.54 0 180) (length 1.27)))))
        (symbol (lib_id "L:X") (at 0 0 0) (unit 1) (property "Reference" "U1")))"#;
    let refused = import(text, "x");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("pin without a number")), "{refused:?}");
}

#[test]
fn a_shared_pin_wired_on_one_unit_only_is_one_connection() {
    // U1's common pin 5 is at y = -5.08 above each unit; only unit A's copy is wired to R1.1.
    let items = [
        r#"(symbol (lib_id "T:Dual") (at 0 0 0) (unit 1) (property "Reference" "U1") (property "Value" "Dual"))"#.to_owned(),
        r#"(symbol (lib_id "T:Dual") (at 25.4 0 0) (unit 2) (property "Reference" "U1") (property "Value" "Dual"))"#.to_owned(),
        place("T:R", "R1", 10.16, -15.24, 0, ""),
        wire(&[(0.0, -5.08), (0.0, -19.05), (10.16, -19.05)]),
    ]
    .concat();
    let found = nets(&import(&file(&items), "Shared").unwrap().project);
    assert!(found.contains(&net(&["R1.1", "U1.5"])), "{found:?}");
}

/// U1's two units, whose shared pin 5 sits at (0, -5.08) and (25.4, -5.08), with `items`.
fn shared_pin_units(items: &[&str]) -> String {
    let unit =
        |x: f64, unit: u32| format!(r#"(symbol (lib_id "T:Dual") (at {x} 0 0) (unit {unit}) (property "Reference" "U1") (property "Value" "Dual"))"#);
    file(&[unit(0.0, 1), unit(25.4, 2), items.concat()].concat())
}

/// Local labels, global labels and a power symbol against a label each refuse, naming the part, the
/// pin and both nets.
#[test]
fn units_wiring_a_shared_pin_to_differently_named_nets_are_refused() {
    let ground = place("power:GND", "#PWR01", 0.0, -5.08, 0, "");
    for (items, first, second) in [
        // Each copy wired to a resistor on its own net, as in #1922.
        (
            [
                &place("T:R", "R1", 0.0, -13.97, 0, ""),
                &wire(&[(0.0, -5.08), (0.0, -10.16)]),
                r#"(label "V1" (at 0 -7.62 0))"#,
                &place("T:R", "R2", 25.4, -13.97, 0, ""),
                &wire(&[(25.4, -5.08), (25.4, -10.16)]),
                r#"(label "V2" (at 25.4 -7.62 0))"#,
            ]
            .concat(),
            "V1",
            "V2",
        ),
        (r#"(global_label "V1" (at 0 -5.08 0)) (global_label "V2" (at 25.4 -5.08 0))"#.into(), "V1", "V2"),
        (format!(r#"{ground} (label "V2" (at 25.4 -5.08 0))"#), "GND", "V2"),
    ] {
        let error = import(&shared_pin_units(&[&items]), "Shared").unwrap_err().to_string();
        assert!(error.contains(&format!("U1 pin 5 joins the net `{first}` to the net `{second}`")), "{error}");
    }
}

/// No pin here is on both named nets, but U1's and U2's shared pins join them through R1's net.
#[test]
fn named_nets_joined_through_an_unnamed_net_are_refused() {
    let second = |x: f64, unit: u32| format!(r#"(symbol (lib_id "T:Dual") (at {x} 0 0) (unit {unit}) (property "Reference" "U2"))"#);
    let items = [
        r#"(label "V1" (at 0 -5.08 0))"#,
        &second(50.8, 1),
        &second(76.2, 2),
        &place("T:R", "R1", 25.4, -13.97, 0, ""),
        &wire(&[(25.4, -10.16), (25.4, -5.08), (50.8, -5.08)]),
        r#"(label "V2" (at 76.2 -5.08 0))"#,
    ];
    let error = import(&shared_pin_units(&items), "Chain").unwrap_err().to_string();
    assert!(error.contains("pin 5 joins the net `V1` to the net `V2`"), "{error}");
}

/// A shared pin stays one connection when its units' nets have one name, however it is spelled, when
/// the file's wires already join them, and when at most one is named.
#[test]
fn units_wiring_a_shared_pin_to_one_named_net_still_import() {
    let resistors = [place("T:R", "R1", 0.0, -8.89, 180, ""), place("T:R", "R2", 25.4, -8.89, 180, "")].concat();
    let joined = net(&["R1.1", "R2.1", "U1.5"]);
    for labels in [
        // One name on both, a name on one only, and none.
        r#"(label "V1" (at 0 -5.08 0)) (label "V1" (at 25.4 -5.08 0))"#.to_owned(),
        r#"(global_label "V1" (at 0 -5.08 0)) (global_label "V1" (at 25.4 -5.08 0))"#.into(),
        r#"(label "V1" (at 0 -5.08 0))"#.into(),
        String::new(),
        // Two names the file's own wire already joins.
        [r#"(label "V1" (at 0 -5.08 0)) (label "V2" (at 25.4 -5.08 0))"#, &wire(&[(0.0, -5.08), (25.4, -5.08)])].concat(),
    ] {
        let found = nets(&import(&shared_pin_units(&[&resistors, &labels]), "Shared").unwrap().project);
        assert!(found.contains(&joined), "{labels}: {found:?}");
    }
    // Two spellings of one name, once the project's variables are applied.
    let labels = r#"(label "${RAIL}" (at 0 -5.08 0)) (label "V1" (at 25.4 -5.08 0))"#;
    let settings = json!({"text_variables":{"RAIL":"V1"}});
    let found = nets(&import_with_settings(&shared_pin_units(&[&resistors, labels]), "Shared", Some(&settings)).unwrap().project);
    assert!(found.contains(&joined), "{found:?}");
}

/// The pin's copies are on `V1` and `V2`, which only a wire elsewhere joins, between labels whose
/// variables may spell those names. Without that wire the same labels leave the nets apart.
#[test]
fn shared_pins_follow_nets_joined_through_variable_names() {
    let settings = json!({"text_variables":{"RAIL_A":"V1","RAIL_B":"V2"}});
    let resistors = [place("T:R", "R1", 0.0, -8.89, 180, ""), place("T:R", "R2", 25.4, -8.89, 180, "")].concat();
    for kind in ["label", "global_label"] {
        // The names on U1's two copies, then on the two ends of the wire.
        for names in [["V1", "V2", "${RAIL_A}", "${RAIL_B}"], ["V1", "V2", "V1", "${RAIL_B}"], ["${RAIL_A}", "${RAIL_B}", "V1", "V2"]] {
            let at = ["0 -5.08", "25.4 -5.08", "50.8 20.32", "76.2 20.32"];
            let labels: String = names.iter().zip(at).map(|(name, at)| format!(r#"({kind} "{name}" (at {at} 0))"#)).collect();
            let apart = shared_pin_units(&[&resistors, &labels]);
            let joined = shared_pin_units(&[&resistors, &labels, &wire(&[(50.8, 20.32), (76.2, 20.32)])]);
            // The same file on its own and as a hierarchy of one sheet.
            let attempts = |text: &str| {
                let sheets = hierarchy::load("root.kicad_sch", |_, _| Ok(text.to_owned())).unwrap();
                [import_with_settings(text, "Aliases", Some(&settings)), hierarchy::import_with_settings(&sheets, "Aliases", Some(&settings))]
            };
            for result in attempts(&apart) {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("U1 pin 5 joins the net `V1` to the net `V2`"), "{kind} {names:?}: {error}");
            }
            for result in attempts(&joined) {
                let found = nets(&result.unwrap_or_else(|error| panic!("{kind} {names:?}: {error}")).project);
                assert!(found.contains(&net(&["R1.1", "R2.1", "U1.5"])), "{kind} {names:?}: {found:?}");
            }
        }
    }
}

#[test]
fn a_copied_reference_becomes_a_second_renumbered_part() {
    let items = [place("T:R", "R1", 0.0, 0.0, 0, ""), place("T:R", "R1", 10.16, 0.0, 0, "")].concat();
    let imported = import(&file(&items), "Copies").unwrap();
    let mut references: Vec<String> = imported.project.symbols().iter().map(|s| imported.project.reference(s)).collect();
    references.sort();
    assert_eq!(references.len(), 2);
    assert!(references.contains(&"R1".to_owned()) && references[0] != references[1], "{references:?}");
    assert!(imported.report.notes().any(|(what, _)| what.contains("used by two different parts")));
}

#[test]
fn a_name_used_by_a_label_and_a_power_symbol_is_refused_with_its_name() {
    let items =
        [place("T:R", "R1", 0.0, 0.0, 0, ""), place("power:GND", "#PWR01", 0.0, 3.81, 0, ""), r#"(global_label "GND" (at 0 -3.81 0))"#.into()]
            .concat();
    let refused = import(&file(&items), "Clash");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("`GND`") && m.contains("power symbol")), "{refused:?}");
}

/// KiCad joins a local label to the power symbol of the same name on its sheet.
#[test]
fn a_local_label_joins_the_power_symbol_of_its_name() {
    let items = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("power:GND", "#PWR01", 0.0, 3.81, 0, ""),
        place("T:R", "R2", 20.32, 0.0, 0, ""),
        r#"(label "GND" (at 20.32 3.81 0))"#.into(),
    ]
    .concat();
    let found = nets(&import(&file(&items), "Shared name").unwrap().project);
    let shared = found.iter().filter(|net| net.iter().any(|pin| pin.starts_with("R1.")) && net.iter().any(|pin| pin.starts_with("R2."))).count();
    assert_eq!(shared, 1, "{found:?}");
}

#[test]
fn power_flags_are_left_out_rather_than_refused_on_a_pin() {
    let items = [place("T:R", "R1", 0.0, 0.0, 0, ""), place("power:PWR_FLAG", "#FLG01", 0.0, 3.81, 0, "")].concat();
    let imported = import(&file(&items), "Flag").unwrap();
    assert_eq!(imported.project.symbols().len(), 1);
    assert!(imported.report.notes().any(|(what, n)| what.starts_with("power flags") && n == 1));
}

/// The wires, label names and dangling-wire findings of an import, with its report's counts of
/// left-out stubs and labels.
fn flag_leftovers(items: &[String]) -> (Imported, usize, Vec<String>, usize, (usize, usize)) {
    let imported = import(&file(&items.concat()), "Stubs").unwrap();
    let labels = imported.project.net_labels().iter().map(|label| label.name.clone()).collect();
    let findings =
        crate::erc::run(&imported.project, 1).no_connect().unwrap().wire_findings.iter().filter(|finding| finding.rule == "dangling_wire").count();
    let count = |start: &str| imported.report.notes().find(|(what, _)| what.starts_with(start)).map_or(0, |(_, count)| count);
    let counts = (count("wire stubs"), count("labels that only named"));
    let wires = imported.project.wires().len();
    (imported, wires, labels, findings, counts)
}

/// A wire that only led to a power flag goes with it, and so does a label then left on nothing;
/// the label of the same name on a part stays (#2129).
#[test]
fn a_power_flag_takes_its_stub_and_label_along() {
    let label = |x: f64, y: f64| format!(r#"(global_label "VBUS" (shape input) (at {x} {y} 0))"#);
    let flag = |reference: &str, x: f64, y: f64| place("power:PWR_FLAG", reference, x, y, 0, "");
    let part = |reference: &str, x: f64| [place("T:R", reference, x, 0.0, 0, ""), wire(&[(x, 3.81), (x, 7.62)]), label(x, 7.62)];
    let with = |more: &[String]| flag_leftovers(&[&part("R1", 0.0)[..], &part("R2", 40.64)[..], more].concat());
    let kept = vec!["VBUS".to_owned(); 2];
    let joined = net(&["R1.2", "R2.2"]);
    let stub = with(&[label(20.32, 0.0), wire(&[(20.32, 0.0), (21.59, 0.0), (21.59, 2.54)]), flag("#FLG01", 21.59, 2.54)]);
    assert_eq!((stub.1, stub.2, stub.3, stub.4), (2, kept.clone(), 0, (1, 1)));
    assert!(nets(&stub.0.project).contains(&joined));
    // A flag right on a label, and one at each end of a wire with the label between them.
    let bare = with(&[label(20.32, 0.0), flag("#FLG01", 20.32, 0.0)]);
    assert_eq!((bare.1, bare.2, bare.4), (2, kept.clone(), (0, 1)));
    let between = with(&[label(20.32, 0.0), wire(&[(17.78, 0.0), (22.86, 0.0)]), flag("#FLG01", 17.78, 0.0), flag("#FLG02", 22.86, 0.0)]);
    assert_eq!((between.1, between.2, between.4), (2, kept, (2, 1)));
}

/// Leaving a flag's stub out stops where the wire meets anything else: another wire, a label on
/// the way to a part, or a part's pin.
#[test]
fn a_power_flag_stub_ends_where_the_wire_carries_on() {
    let flag = |x: f64, y: f64| place("power:PWR_FLAG", "#FLG01", x, y, 0, "");
    let pair = [place("T:R", "R1", 0.0, 0.0, 0, ""), place("T:R", "R2", 0.0, 20.32, 180, ""), wire(&[(0.0, 3.81), (0.0, 16.51)])];
    let with = |more: &[String]| flag_leftovers(&[pair.to_vec(), more.to_vec()].concat());
    let joined = net(&["R1.2", "R2.2"]);
    let branch = with(&[wire(&[(0.0, 10.16), (5.08, 10.16)]), "(junction (at 0 10.16))".into(), flag(5.08, 10.16)]);
    assert_eq!((branch.1, branch.3, branch.4), (1, 0, (1, 0)));
    assert!(nets(&branch.0.project).contains(&joined));
    let label = r#"(label "SENSE" (at 5.08 10.16 0))"#.to_owned();
    let named = with(&[wire(&[(0.0, 10.16), (5.08, 10.16), (10.16, 10.16)]), "(junction (at 0 10.16))".into(), label, flag(10.16, 10.16)]);
    assert_eq!((named.2, named.3, named.4), (vec!["SENSE".to_owned()], 0, (1, 0)));
    assert!(nets(&named.0.project).contains(&joined));
    let pin = with(&[wire(&[(0.0, -3.81), (0.0, -7.62)]), flag(0.0, -7.62)]);
    assert_eq!((pin.1, pin.3, pin.4), (1, 0, (1, 0)));
    // A flag on the wire itself has no stub.
    assert_eq!(with(&[flag(0.0, 10.16)]).4, (0, 0));
}

/// Two labels with different names at one point join their nets, so they stay when the flag's stub
/// that held them goes, whether they are local or global (#2129).
#[test]
fn labels_that_join_two_names_stay_without_their_flag() {
    let part = |reference: &str, x: f64, label: &str| [place("T:R", reference, x, 0.0, 0, ""), wire(&[(x, 3.81), (x, 7.62)]), label.to_owned()];
    for kind in ["label", "global_label"] {
        let label = |name: &str, x: f64, y: f64| format!(r#"({kind} "{name}" (at {x} {y} 0))"#);
        let parts = [part("R1", 0.0, &label("A", 0.0, 7.62)), part("R2", 40.64, &label("B", 40.64, 7.62))].concat();
        let both = [label("A", 20.32, 0.0), label("B", 20.32, 0.0)];
        let stub = [wire(&[(20.32, 0.0), (20.32, 2.54)]), place("power:PWR_FLAG", "#FLG01", 20.32, 2.54, 0, "")];
        let bare = [place("power:PWR_FLAG", "#FLG01", 20.32, 0.0, 0, "")];
        for flag in [&stub[..], &bare[..]] {
            let found = flag_leftovers(&[&parts[..], &both[..], flag].concat());
            assert_eq!((found.2.len(), found.4), (4, (flag.len() - 1, 0)), "{kind}");
            assert!(nets(&found.0.project).contains(&net(&["R1.2", "R2.2"])), "{kind}");
        }
    }
}

/// A no-connect mark inside a wire is left out as before, also when a flag's stub elsewhere goes,
/// and so is one on the stub itself (#2129).
#[test]
fn a_stray_no_connect_mark_does_not_cut_a_wire_when_a_stub_goes() {
    let pair = [place("T:R", "R1", 0.0, 0.0, 0, ""), place("T:R", "R2", 0.0, 20.32, 180, ""), wire(&[(0.0, 3.81), (0.0, 16.51)])];
    let stub = [wire(&[(20.32, 0.0), (20.32, 5.08)]), place("power:PWR_FLAG", "#FLG01", 20.32, 0.0, 0, "")];
    for (x, y) in [(0.0, 10.16), (20.32, 2.54), (20.32, 5.08)] {
        let mark = format!("(no_connect (at {x} {y}))");
        let found = flag_leftovers(&[&pair[..], &stub[..], &[mark][..]].concat());
        assert_eq!((found.1, found.3, found.4), (1, 0, (1, 0)));
        assert!(nets(&found.0.project).contains(&net(&["R1.2", "R2.2"])));
        assert!(found.0.report.notes().any(|(what, _)| what.starts_with("no-connect marks not on a pin or wire end")));
    }
}

#[test]
fn an_alternate_body_style_that_moves_pins_refuses_its_symbol() {
    let text = |alternate_x: f64| {
        format!(
            r#"(kicad_sch (version 20231120) (lib_symbols (symbol "L:G" (property "Reference" "U")
            (symbol "G_1_1" (pin input line (at -2.54 0 0) (length 1.27) (number "1")))
            (symbol "G_1_2" (pin input line (at {alternate_x} 0 0) (length 1.27) (number "1")))))
            (symbol (lib_id "L:G") (at 0 0 0) (unit 1) (property "Reference" "U1")))"#
        )
    };
    let refused = import(&text(-5.08), "x");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("body style")), "{refused:?}");
    let same = import(&text(-2.54), "x").unwrap();
    assert!(same.report.notes().any(|(what, _)| what.contains("De Morgan")));
}

#[test]
fn long_staircases_and_loose_loops_are_drawn_in_pieces() {
    // 80 corners from R1.2 to R2.2, more than one native wire may bend through.
    let mut points = vec![(0.0, 3.81)];
    for i in 0..40 {
        let y = 3.81 + 2.54 * (i + 1) as f64;
        points.push((2.54 * i as f64, y));
        points.push((2.54 * (i + 1) as f64, y));
    }
    let (end_x, end_y) = *points.last().unwrap();
    let items = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("T:R", "R2", end_x, end_y + 3.81, 180, ""),
        wire(&points),
        // A closed square of wire touching nothing.
        wire(&[(-20.32, 0.0), (-15.24, 0.0), (-15.24, 5.08), (-20.32, 5.08), (-20.32, 0.0)]),
    ]
    .concat();
    let found = nets(&import(&file(&items), "Pieces").unwrap().project);
    assert!(found.contains(&net(&["R1.2", "R2.2"])), "{found:?}");
}

#[test]
fn more_labels_than_a_sheet_holds_are_refused_before_building() {
    let items: String = (0..300).map(|i| format!("(label \"N{i}\" (at {} 0 0))", i as f64 * 2.54)).collect();
    assert!(matches!(import(&file(&items), "Labels"), Err(CommandError::CapExceeded(m)) if m.contains("300 labels")));
}

#[test]
fn a_wire_ending_where_the_other_mirror_order_puts_a_pin_refuses_the_pose() {
    let symbol = PlacedSymbol {
        uuid: None,
        lib_symbol: "T:Tri".into(),
        lib_id: "T:Tri".into(),
        at: Point { x_nm: 0, y_nm: 0 },
        rotation_mdeg: 90_000,
        mirror: Mirror::X,
        unit: 1,
        declared_unit: 1,
        body_style: 1,
        reference: "Q1".into(),
        reference_from: Default::default(),
        instances: Vec::new(),
        properties: Vec::new(),
        alternates: Default::default(),
        in_bom: true,
        on_board: true,
        dnp: false,
        exclude_from_sim: false,
        in_pos_files: true,
    };
    // Pin 2 sits at (3.81, 1.27) in the library; find where it lands with the other mirror axis.
    let other = PlacedSymbol { mirror: Mirror::Y, ..symbol.clone() };
    let library = Point { x_nm: 3_810_000, y_nm: 1_270_000 };
    let here = kicad_pin_position(&symbol, library).unwrap();
    let there = kicad_pin_position(&other, library).unwrap();
    assert_ne!(here, there);
    let mm = |p: Point| (p.x_nm as f64 / 1e6, p.y_nm as f64 / 1e6);
    let (x, y) = mm(there);
    let dangling = [place("T:Tri", "Q1", 0.0, 0.0, 90, "x"), wire(&[(x, y), (x + 10.16, y)])].concat();
    let refused = import(&file(&dangling), "Ambiguous");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("mirrored before turning")), "{refused:?}");
    // The same wire on the pin where this reading puts it imports.
    let (x, y) = mm(here);
    let attached = [place("T:Tri", "Q1", 0.0, 0.0, 90, "x"), wire(&[(x, y), (x + 10.16, y)])].concat();
    assert!(import(&file(&attached), "Attached").is_ok());
}

#[test]
fn nested_collinear_wires_split_once_and_still_connect() {
    // 3,000 nested runs along one line and 3,000 junction dots on it: one merged run, cut once
    // at every distinct point, rather than every run cut at every point inside it.
    let p = |mm: f64| Point { x_nm: 0, y_nm: (mm * 1e6).round() as i64 };
    let segments: Vec<wiring::Segment> = (0..3000).map(|i| (p(-(i as f64) * 0.01), p(10.0 + i as f64 * 0.01))).collect();
    let cuts: BTreeSet<Point> = (0..3000).map(|i| p(i as f64 * 0.003)).collect();
    let pieces = wiring::split(&segments, &cuts);
    // One merged run, cut at every distinct point on it: as many pieces as points less one.
    let points: BTreeSet<Point> = segments.iter().flat_map(|(a, b)| [*a, *b]).chain(cuts.iter().copied()).collect();
    assert_eq!(pieces.len(), points.len() - 1);
    // And through the import, overlapping wires join the pins at both ends.
    let items = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("T:R", "R2", 0.0, 20.32, 180, ""),
        wire(&[(0.0, 3.81), (0.0, 12.7)]),
        wire(&[(0.0, 7.62), (0.0, 16.51)]),
    ]
    .concat();
    let found = nets(&import(&file(&items), "Overlap").unwrap().project);
    assert!(found.contains(&net(&["R1.2", "R2.2"])), "{found:?}");
}

#[test]
fn a_power_symbol_whose_value_and_pin_name_differ_is_refused() {
    // The library GND symbol's hidden pin is named GND; a Value of AGND would name another net in
    // KiCad 8 than in KiCad 7.
    let items = [place("T:R", "R1", 0.0, 0.0, 0, ""), place("power:GND", "#PWR01", 0.0, 3.81, 0, "")]
        .concat()
        .replace(r##"(property "Reference" "#PWR01") (property "Value" "GND")"##, r##"(property "Reference" "#PWR01") (property "Value" "AGND")"##);
    let refused = import(&file(&items), "Names");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("`AGND`") && m.contains("`GND`")), "{refused:?}");
}

#[test]
fn automatic_numbers_never_take_a_reference_a_later_symbol_keeps() {
    // An unannotated R? first, then R1; and a copy of R1 before R2.
    let items = [
        place("T:R", "R?", 0.0, 0.0, 0, ""),
        place("T:R", "R1", 10.16, 0.0, 0, ""),
        place("T:R", "R1", 20.32, 0.0, 0, ""),
        place("T:R", "R2", 30.48, 0.0, 0, ""),
    ]
    .concat();
    let imported = import(&file(&items), "Order").unwrap();
    let project = &imported.project;
    let at = |x_nm: i64| project.symbols().iter().find(|s| s.position.x_nm == x_nm).map(|s| project.reference(s)).unwrap();
    assert_eq!((at(10_160_000), at(30_480_000)), ("R1".to_owned(), "R2".to_owned()));
    let mut all: Vec<String> = project.symbols().iter().map(|s| project.reference(s)).collect();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 4, "{all:?}");
}

#[test]
fn a_power_flag_that_joins_crossing_wires_refuses_but_one_on_a_net_does_not() {
    // Two wires cross at (0, 7.62) with no dot; a power flag sits right on the crossing.
    let crossing = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("T:R", "R2", -10.16, 7.62, 90, ""),
        wire(&[(0.0, 3.81), (0.0, 12.7)]),
        wire(&[(-6.35, 7.62), (6.35, 7.62)]),
        place("power:PWR_FLAG", "#FLG01", 0.0, 7.62, 0, ""),
    ]
    .concat();
    // A second, harmless flag at the far end of the vertical wire lands in the group the crossing
    // flag joins; only the crossing flag is named.
    let crossing = crossing + &place("power:PWR_FLAG", "#FLG02", 0.0, 12.7, 0, "");
    let refused = import(&file(&crossing), "Flag");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("#FLG01") && !m.contains("#FLG02")), "{refused:?}");
    // On the end of a wire it joins nothing else and is still left out.
    let on_net =
        [place("T:R", "R1", 0.0, 0.0, 0, ""), wire(&[(0.0, 3.81), (0.0, 7.62)]), place("power:PWR_FLAG", "#FLG01", 0.0, 7.62, 0, "")].concat();
    assert!(import(&file(&on_net), "Flag").is_ok());
}

#[test]
fn a_kicad_8_file_names_power_nets_by_value_even_when_the_pin_says_otherwise() {
    // KiCad 8 and later name the net after the Value, so AGND on a GND-pinned symbol is AGND.
    let items = [
        r#"(generator_version "9.0")"#.to_owned(),
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("power:GND", "#PWR01", 0.0, 3.81, 0, ""),
        place("T:R", "R2", 10.16, 0.0, 0, ""),
        place("power:GND", "#PWR02", 10.16, 3.81, 0, ""),
    ]
    .concat()
    .replace(r##"(property "Reference" "#PWR01") (property "Value" "GND")"##, r##"(property "Reference" "#PWR01") (property "Value" "AGND")"##);
    let found = nets(&import(&file(&items), "Eight").unwrap().project);
    // R1 joins AGND alone; R2 joins GND; the two don't meet.
    assert!(found.contains(&net(&["#PWR01.1", "R1.2"])) && found.contains(&net(&["#PWR02.1", "R2.2"])), "{found:?}");
}

#[test]
fn an_alternate_body_style_that_hides_a_pin_refuses_its_symbol() {
    let text = r#"(kicad_sch (version 20231120) (lib_symbols (symbol "L:G" (property "Reference" "U")
        (symbol "G_1_1" (pin input line (at -2.54 0 0) (length 1.27) (number "1")))
        (symbol "G_1_2" (pin input line (at -2.54 0 0) (length 1.27) hide (number "1")))))
        (symbol (lib_id "L:G") (at 0 0 0) (unit 1) (property "Reference" "U1")))"#;
    let refused = import(text, "x");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("hides pins")), "{refused:?}");
}

#[test]
fn power_flags_in_the_middle_of_a_wire_or_on_a_dotted_crossing_are_left_out() {
    // In the middle of a wire from R1 to R2: it joins nothing the wire doesn't.
    let mid = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("T:R", "R2", 0.0, 20.32, 180, ""),
        wire(&[(0.0, 3.81), (0.0, 16.51)]),
        place("power:PWR_FLAG", "#FLG01", 0.0, 10.16, 0, ""),
    ]
    .concat();
    let found = nets(&import(&file(&mid), "Mid").unwrap().project);
    assert!(found.contains(&net(&["R1.2", "R2.2"])), "{found:?}");
    // On a crossing that already has a dot: the dot joins the wires anyway.
    let dotted = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("T:R", "R2", -10.16, 7.62, 90, ""),
        wire(&[(0.0, 3.81), (0.0, 12.7)]),
        wire(&[(-6.35, 7.62), (6.35, 7.62)]),
        "(junction (at 0 7.62))".into(),
        place("power:PWR_FLAG", "#FLG01", 0.0, 7.62, 0, ""),
    ]
    .concat();
    let found = nets(&import(&file(&dotted), "Dotted").unwrap().project);
    assert!(found.contains(&net(&["R1.2", "R2.2"])), "{found:?}");
}

#[test]
fn power_flags_that_join_wires_only_together_refuse() {
    // A pinless wire crosses the wires from R1 and R2 with no dots; a flag on each crossing
    // reaches only one part's net alone, but the two together join R1 and R2.
    let items = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("T:R", "R2", 10.16, 0.0, 0, ""),
        wire(&[(0.0, 3.81), (0.0, 12.7)]),
        wire(&[(10.16, 3.81), (10.16, 12.7)]),
        wire(&[(-5.08, 7.62), (15.24, 7.62)]),
        place("power:PWR_FLAG", "#FLG01", 0.0, 7.62, 0, ""),
        place("power:PWR_FLAG", "#FLG02", 10.16, 7.62, 0, ""),
    ]
    .concat();
    let refused = import(&file(&items), "Together");
    assert!(
        matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("join wires together") && m.contains("#FLG01, #FLG02")),
        "{refused:?}"
    );
}

#[test]
fn a_joining_flag_behind_twenty_harmless_ones_still_refuses() {
    // R1's wire crosses R2's at (0, 7.62) with no dot; #FLG21 sits on the crossing.
    let base = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        place("T:R", "R2", -10.16, 7.62, 90, ""),
        wire(&[(0.0, 3.81), (0.0, 12.7)]),
        wire(&[(-6.35, 7.62), (6.35, 7.62)]),
    ]
    .concat();
    let culprit = place("power:PWR_FLAG", "#FLG21", 0.0, 7.62, 0, "");
    // Twenty flags first at the wire's end, where wires already meet: they aren't checked one
    // by one, so the culprit is still named.
    let at_end: String = (1..=20).map(|n| place("power:PWR_FLAG", &format!("#FLG{n:02}"), 0.0, 12.7, 0, "")).collect();
    let refused = import(&file(&(base.clone() + &at_end + &culprit)), "End");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("power flag #FLG21 sits") && !m.contains("#FLG01")), "{refused:?}");
    // Twenty flags first in the middle of the wire, each harmless alone: the culprit is past
    // the twenty checked, and the file is refused all the same.
    let mid_wire: String = (1..=20).map(|n| place("power:PWR_FLAG", &format!("#FLG{n:02}"), 0.0, 4.0 + 0.15 * n as f64, 0, "")).collect();
    let refused = import(&file(&(base + &mid_wire + &culprit)), "Middle");
    assert!(
        matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("join wires alone or together") && m.contains("and 1 more")),
        "{refused:?}"
    );
}

#[test]
fn a_flag_joining_a_wire_to_a_labelled_wire_without_pins_refuses() {
    // R1's wire crosses a pinless wire carrying the label SENSE, with no dot; the flag on the
    // crossing would give R1's net that name.
    let items = [
        place("T:R", "R1", 0.0, 0.0, 0, ""),
        wire(&[(0.0, 3.81), (0.0, 12.7)]),
        wire(&[(-6.35, 7.62), (6.35, 7.62)]),
        r#"(label "SENSE" (at -6.35 7.62 0))"#.to_owned(),
        place("power:PWR_FLAG", "#FLG01", 0.0, 7.62, 0, ""),
    ]
    .concat();
    let refused = import(&file(&items), "Label");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("#FLG01")), "{refused:?}");
}

#[test]
fn a_unit_drawing_stops_at_the_native_limit_and_the_whole_import_has_a_budget() {
    // 300 rectangles in one unit: the first 256 are kept and the rest are never converted.
    let rectangles = "(rectangle (start -1.27 -1.27) (end 1.27 1.27))".repeat(300);
    let text = format!(
        r#"(kicad_sch (version 20231120) (lib_symbols (symbol "L:Box" (property "Reference" "U")
        (symbol "Box_1_1" {rectangles} (pin input line (at -2.54 0 0) (length 1.27) (number "1")))))
        (symbol (lib_id "L:Box") (at 0 0 0) (unit 1) (property "Reference" "U1")))"#
    );
    let imported = import(&text, "Box").unwrap();
    assert!(imported.report.notes().any(|(what, n)| what.contains("beyond 256 strokes") && n == 1));
    let schematic = pcbcraft_kicad::read_schematic(&text).unwrap();
    let mut budget = symbols::MAX_DRAWING_WORK;
    let converted = symbols::convert(&schematic.lib_symbols["L:Box"], "box".into(), &mut budget, &mut Report::default(), false).unwrap();
    let document: serde_json::Value = serde_json::from_str(&converted.text).unwrap();
    assert_eq!(document["units"][0]["drawing"].as_array().unwrap().len(), 256);
    // Only what was read and converted is paid for: its one unit and one pin read, then 256
    // rectangles of two points and the pin converted.
    assert_eq!(budget, symbols::MAX_DRAWING_WORK - 1 - 1 - 256 * 2 - 1);

    // A common part drawn again in each of 32 units: 70,000 points each come to more than the
    // import's drawing budget, which refuses the file before anything is built.
    let points = (0..70_000).map(|i| format!("(xy {} 0)", i % 2)).collect::<String>();
    let units = (1..=32).map(|u| format!(r#"(symbol "Big_{u}_1" (pin input line (at -2.54 0 0) (length 1.27) (number "{u}")))"#)).collect::<String>();
    let text = format!(
        r#"(kicad_sch (version 20231120) (lib_symbols (symbol "L:Big" (property "Reference" "U")
        (symbol "Big_0_1" (polyline (pts {points}))) {units}))
        (symbol (lib_id "L:Big") (at 0 0 0) (unit 1) (property "Reference" "U1")))"#
    );
    let refused = import(&text, "Big");
    assert!(matches!(&refused, Err(CommandError::CapExceeded(m)) if m.contains("points of drawing, pins and units")), "{refused:?}");
}

/// A file whose symbol `L:Big` has `rectangles` rectangles in its common part and 32 units of
/// one pin each, with `derived` more symbols extending it; each is placed once.
fn big_symbols(rectangles: usize, derived: usize) -> String {
    let drawing = "(rectangle (start -1.27 -1.27) (end 1.27 1.27))".repeat(rectangles);
    let units = (1..=32).map(|u| format!(r#"(symbol "Big_{u}_1" (pin input line (at -2.54 0 0) (length 1.27) (number "{u}")))"#)).collect::<String>();
    let extending = (1..=derived).map(|n| format!(r#"(symbol "L:D{n}" (extends "L:Big"))"#)).collect::<String>();
    let placed = (0..=derived)
        .map(|n| {
            let lib = if n == 0 { "L:Big".to_owned() } else { format!("L:D{n}") };
            format!(r#"(symbol (lib_id "{lib}") (at {} 0 0) (unit 1) (property "Reference" "U{}"))"#, n as f64 * 12.7, n + 1)
        })
        .collect::<String>();
    format!(
        r#"(kicad_sch (version 20231120) (lib_symbols (symbol "L:Big" (property "Reference" "U") (symbol "Big_0_1" {drawing}) {units}) {extending})
        {placed})"#
    )
}

#[test]
fn symbols_beyond_the_library_loaders_sizes_are_refused() {
    // One symbol whose 32 units each draw 256 rectangles: more than a library file holds.
    let refused = import(&big_symbols(256, 0), "One");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("`L:Big`") && m.contains("library file holds")), "{refused:?}");
    // Symbols each within a file's size, sharing one drawing, that together pass a source's
    // size, well within the drawing budget.
    let refused = import(&big_symbols(150, 45), "Many");
    assert!(matches!(&refused, Err(CommandError::CapExceeded(m)) if m.contains("MiB as native documents")), "{refused:?}");
}

#[test]
fn long_pin_numbers_shared_by_derived_symbols_refuse_with_a_short_message() {
    // One huge pin number in a symbol's alternate style only, shared by 50 derived symbols: it
    // refuses as a pin number before the styles are compared.
    let number = "9".repeat(100_000);
    let derived: String = (1..=50).map(|n| format!(r#"(symbol "L:D{n}" (extends "L:G"))"#)).collect();
    let placed: String =
        (1..=50).map(|n| format!(r#"(symbol (lib_id "L:D{n}") (at {} 0 0) (unit 1) (property "Reference" "U{n}"))"#, n * 10)).collect();
    let text = format!(
        r#"(kicad_sch (version 20231120) (lib_symbols (symbol "L:G" (property "Reference" "U")
        (symbol "G_1_1" (pin input line (at -2.54 0 0) (length 1.27) (number "1")))
        (symbol "G_1_2" (pin input line (at -2.54 0 0) (length 1.27) (number "{number}")))) {derived})
        {placed})"#
    );
    let refused = import(&text, "Long");
    assert!(
        matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("pin number `9999999999999999…` isn't") && m.len() < 8_000),
        "{:?}",
        refused.as_ref().err().map(|e| e.to_string().chars().take(300).collect::<String>())
    );
}

#[test]
fn alternate_style_pin_names_compare_in_full() {
    let symbol = |normal: &str, alternate: &str| {
        format!(
            r#"(kicad_sch (version 20231120) (lib_symbols (symbol "L:G" (property "Reference" "U")
            (symbol "G_1_1" (pin input line (at -2.54 0 0) (length 1.27) (name "{normal}") (number "1")))
            (symbol "G_1_2" (pin input line (at -2.54 0 0) (length 1.27) (name "{alternate}") (number "1")))))
            (symbol (lib_id "L:G") (at 0 0 0) (unit 1) (property "Reference" "U1")))"#
        )
    };
    // Names that differ only after the 32 characters kept still differ.
    let prefix = "A".repeat(40);
    let refused = import(&symbol(&format!("{prefix}X"), &format!("{prefix}Y")), "Names");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("names, types or hides pins differently")), "{refused:?}");
    // A name too long to compare refuses rather than being cut short.
    let long = "B".repeat(600);
    let refused = import(&symbol(&long, &long), "Long");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("can't be compared")), "{refused:?}");
    // Equal names of ordinary length import.
    assert!(import(&symbol(&prefix, &prefix), "Same").is_ok());
}

#[test]
fn symbols_sharing_a_drawing_share_one_pin_table() {
    // A base with a common pin and two units, and 50 symbols extending it: one table, read once;
    // and a single-unit symbol with a table of its own.
    let derived: String = (1..=50).map(|n| format!(r#"(symbol "L:D{n}" (extends "L:Base"))"#)).collect();
    let text = format!(
        r#"(kicad_sch (version 20231120) (lib_symbols (symbol "L:Base" (property "Reference" "U")
        (symbol "Base_0_1" (pin passive line (at 0 5.08 270) (length 1.27) (number "9")))
        (symbol "Base_1_1" (pin passive line (at -5.08 0 0) (length 1.27) (number "1")))
        (symbol "Base_2_1" (pin passive line (at -5.08 0 0) (length 1.27) (number "2")))) {derived}
        (symbol "L:One" (property "Reference" "R") (symbol "One_1_1" (pin passive line (at 0 3.81 270) (length 1.27) (number "1")))))
        (symbol (lib_id "L:D7") (at 0 0 0) (unit 1) (property "Reference" "U1")))"#
    );
    let schematic = pcbcraft_kicad::read_schematic(&text).unwrap();
    let pins = LibraryPins::new(&schematic, schematic.lib_symbols.keys().map(String::as_str));
    assert_eq!(pins.tables.len(), 2);
    assert_eq!(pins.by_name.len(), 52);
    let placed = |lib: &str, unit: u32| PlacedSymbol { lib_symbol: lib.to_owned(), unit, ..schematic.symbols[0].clone() };
    let numbers = |symbol: &PlacedSymbol| pins.of(symbol).map(|pin| pin.number.clone()).collect::<Vec<_>>();
    assert_eq!(numbers(&placed("L:D7", 2)), ["9", "2"]);
    assert_eq!(numbers(&placed("L:Base", 1)), ["9", "1"]);
    // A unit the symbol doesn't have shows only the common pins.
    assert_eq!(numbers(&placed("L:D7", 5)), ["9"]);
    // A single-unit symbol shows its unit whichever unit is placed.
    assert_eq!(numbers(&placed("L:One", 3)), ["1"]);
}

/// A KiCad 10 fixture and KiCad 10.0.8's XML netlist export of it.
fn kicad10(name: &str) -> (String, String) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/");
    let read = |extension: &str| std::fs::read_to_string(format!("{dir}{name}.{extension}")).unwrap();
    (read("kicad_sch"), read("xml"))
}

/// The named nets of a KiCad XML netlist as name → `reference.pin`, in the terms PCBCraft uses:
/// KiCad's `/` prefix for a root-sheet local label dropped, its generated `unconnected-…` nets
/// and power symbols (which it doesn't list as parts) left out.
fn kicad_named_nets(xml: &str) -> BTreeMap<String, BTreeSet<String>> {
    let attribute = |line: &str, key: &str| line.split(&format!("{key}=\"")).nth(1).and_then(|rest| rest.split('"').next()).map(str::to_owned);
    let mut nets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut current = None;
    for line in xml.lines().map(str::trim) {
        if line.starts_with("<net ") {
            current = attribute(line, "name").filter(|name| !name.starts_with("unconnected-")).map(|name| name.trim_start_matches('/').to_owned());
        } else if let (Some(name), true) = (&current, line.starts_with("<node ")) {
            let pin = format!("{}.{}", attribute(line, "ref").unwrap(), attribute(line, "pin").unwrap());
            nets.entry(name.clone()).or_default().insert(pin);
        }
    }
    nets
}

/// The named nets of a project as name → `reference.pin`, power symbols left out.
fn named_nets(project: &Project) -> BTreeMap<String, BTreeSet<String>> {
    let connectivity = project.connectivity();
    let mut nets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for symbol in project.symbols() {
        let reference = project.reference(symbol);
        for terminal in symbol.terminals() {
            let Some(index) = connectivity.net_index_for(terminal) else { continue };
            let Some(name) = connectivity.net_names(index).first() else { continue };
            if !reference.starts_with('#') {
                nets.entry(name.clone()).or_default().insert(format!("{reference}.{}", terminal.number()));
            }
        }
    }
    nets
}

/// Every pin of a KiCad XML netlist grouped by net, unconnected pins each on their own. KiCad
/// lists a pin every unit shares once per unit, so groups sharing a pin are merged.
fn kicad_partition(xml: &str) -> BTreeSet<BTreeSet<String>> {
    let attribute = |line: &str, key: &str| line.split(&format!("{key}=\"")).nth(1).and_then(|rest| rest.split('"').next()).map(str::to_owned);
    let mut groups: Vec<BTreeSet<String>> = Vec::new();
    for line in xml.lines().map(str::trim) {
        if line.starts_with("<net ") {
            groups.push(BTreeSet::new());
        } else if let (Some(group), true) = (groups.last_mut(), line.starts_with("<node ")) {
            group.insert(format!("{}.{}", attribute(line, "ref").unwrap(), attribute(line, "pin").unwrap()));
        }
    }
    let mut merged: Vec<BTreeSet<String>> = Vec::new();
    for group in groups {
        let (mut joined, rest): (Vec<_>, Vec<_>) = merged.into_iter().partition(|m| !m.is_disjoint(&group));
        let mut group = group;
        for m in joined.drain(..) {
            group.extend(m);
        }
        merged = rest;
        merged.push(group);
    }
    merged.into_iter().collect()
}

/// Every pin of a project grouped by net, unconnected pins each on their own, power symbols left
/// out as KiCad's netlist leaves them out.
fn partition(project: &Project) -> BTreeSet<BTreeSet<String>> {
    let connectivity = project.connectivity();
    let mut groups: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for symbol in project.symbols() {
        let reference = project.reference(symbol);
        if reference.starts_with('#') {
            continue;
        }
        for terminal in symbol.terminals() {
            let pin = format!("{reference}.{}", terminal.number());
            let key = connectivity.net_index_for(terminal).map_or_else(|| format!("alone {pin}"), |index| format!("net {index}"));
            groups.entry(key).or_default().insert(pin);
        }
    }
    groups.into_values().collect()
}

#[test]
fn a_kicad_10_divider_imports_with_the_nets_kicad_exports() {
    let (text, xml) = kicad10("divider-kicad10");
    let imported = import(&text, "Divider").unwrap();
    let reopened = decode_documents(&encode_documents(imported.project.clone()).unwrap()).unwrap();
    // Which pins connect, unconnected ones included, then the names of the named nets.
    let expected = kicad_partition(&xml);
    assert_eq!(expected.len(), 9, "{expected:?}");
    let names = kicad_named_nets(&xml);
    assert_eq!(names.keys().map(String::as_str).collect::<Vec<_>>(), ["+3V3", "GND", "IN", "VOUT"]);
    for project in [&imported.project, &reopened] {
        assert_eq!(partition(project), expected);
        assert_eq!(named_nets(project), names);
    }
}

#[test]
fn simulation_and_position_file_exclusions_survive_save_and_reopen() {
    let (text, xml) = kicad10("exclusions-kicad10");
    // KiCad's own export marks R1 as left out of position files.
    assert!(xml.contains(r#"<property name="exclude_from_pos_files"/>"#));
    let attributes = |text: &str| {
        let project = import(text, "Flags").unwrap().project;
        let reopened = decode_documents(&encode_documents(project).unwrap()).unwrap();
        let attributes = reopened.components().map(|c| c.metadata.attributes.clone()).collect::<Vec<_>>();
        assert_eq!(attributes.len(), 1);
        let a = &attributes[0];
        (a.exclude_from_simulation, a.exclude_from_position_files, a.exclude_from_bom, a.exclude_from_board, a.do_not_populate)
    };
    assert_eq!(attributes(&text), (true, true, false, false, false));
    // Each flag on its own maps to its own attribute, the position-file one inverted.
    let one = |flag: &str| file(&format!(r#"(symbol (lib_id "T:R") (at 0 0 0) (unit 1) {flag} (property "Reference" "R1") (property "Value" "v"))"#));
    assert_eq!(attributes(&one("(exclude_from_sim yes)")), (true, false, false, false, false));
    assert_eq!(attributes(&one("(in_pos_files no)")), (false, true, false, false, false));
    assert_eq!(attributes(&one("")), (false, false, false, false, false));
}

#[test]
fn a_part_that_joins_its_own_pins_refuses_the_file() {
    // KiCad joins J1.1 and J1.2 through the jumper group; PCBCraft can't, so the file is refused.
    let (text, xml) = kicad10("jumper-kicad10");
    assert_eq!(kicad_named_nets(&xml)["JUMPER_BUS"], net(&["J1.1", "J1.2"]));
    let refused = import(&text, "Jumper");
    assert!(
        matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("J1 (`Fixture:InternalJumper`) joins pins 1+2") && m.contains("jumper pin group")),
        "{refused:?}"
    );
    // Without the group KiCad leaves J1.2 apart, and so does the import.
    let (text, xml) = kicad10("jumper-control");
    let expected = kicad_named_nets(&xml);
    assert_eq!(expected, BTreeMap::from([("JUMPER_BUS".to_owned(), net(&["J1.1"]))]));
    let control = import(&text, "Control").unwrap().project;
    assert_eq!(named_nets(&control), expected);
    assert_eq!(partition(&control), kicad_partition(&xml));
    // A group of one pin joins nothing and imports.
    let single = text.replace("(duplicate_pin_numbers_are_jumpers no)", "(duplicate_pin_numbers_are_jumpers no) (jumper_pin_groups (\"1\"))");
    assert_eq!(partition(&import(&single, "Single").unwrap().project), kicad_partition(&xml));
    // Joining pins that share a number refuses too.
    let duplicate = text.replace("(duplicate_pin_numbers_are_jumpers no)", "(duplicate_pin_numbers_are_jumpers yes)");
    let refused = import(&duplicate, "Duplicate");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("pins that share a number")), "{refused:?}");
}

#[test]
fn kicad_10_counts_as_kicad_8_or_later_for_power_net_names() {
    let says = |version: Option<&str>| value_names_power_nets(&Schematic { generator_version: version.map(str::to_owned), ..Default::default() });
    assert!(says(Some("10.0")) && says(Some("8.0")) && says(Some("9.0")));
    assert!(!says(Some("7.0")) && !says(None));
}

#[test]
fn a_part_shown_in_another_body_style_than_the_normal_one_refuses_the_file() {
    // The control imports with J1.1 on JUMPER_BUS, as KiCad exports it. With J1 showing a style
    // the symbol doesn't have, KiCad 10.0.8 shows none of its pins and exports no nets (#503), so
    // importing the normal style's pins would invent a connection.
    let (control, xml) = kicad10("jumper-control");
    assert_eq!(partition(&import(&control, "Control").unwrap().project), kicad_partition(&xml));
    assert_eq!(control.matches("(body_style 1)").count(), 1);
    let legacy_normal = control.replace("(body_style 1)", "(convert 1)");
    assert_eq!(partition(&import(&legacy_normal, "Legacy control").unwrap().project), kicad_partition(&xml));
    for (selector, style) in [("body_style", 2), ("body_style", 3), ("convert", 2)] {
        let refused = import(&control.replace("(body_style 1)", &format!("({selector} {style})")), "Style");
        assert!(
            matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains(&format!("J1 shows body style {style} of `Fixture:InternalJumper`"))),
            "{refused:?}"
        );
    }
    // A symbol that has the style shown refuses too, wherever that style puts its pins: only the
    // normal style's are read.
    let gate = |shown: u32| {
        format!(
            r#"(kicad_sch (version 20260306) (generator_version "10.0") (lib_symbols (symbol "L:G" (property "Reference" "U")
            (symbol "G_1_1" (pin input line (at -2.54 0 0) (length 1.27) (number "1")))
            (symbol "G_1_2" (pin input line (at -2.54 0 0) (length 1.27) (number "1")))))
            (symbol (lib_id "L:G") (at 0 0 0) (unit 1) (body_style {shown}) (property "Reference" "U1")))"#
        )
    };
    assert!(import(&gate(1), "Gate").is_ok());
    let refused = import(&gate(2), "Gate");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("U1 shows body style 2 of `L:G`")), "{refused:?}");
}

#[test]
fn a_power_flag_shown_in_another_body_style_refuses_the_file() {
    // A flag is left out for what its normal style's pin joins; another style could put the pin
    // elsewhere, so the flag is refused before it is set aside.
    let flag = place("power:PWR_FLAG", "#FLG01", 0.0, 3.81, 0, "");
    let items = |flag: &str| [place("T:R", "R1", 0.0, 0.0, 0, ""), flag.to_owned()].concat();
    assert!(import(&file(&items(&flag)), "Flag").is_ok());
    let refused = import(&file(&items(&flag.replace("(unit 1)", "(unit 1) (body_style 2)"))), "Flag");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("#FLG01 shows body style 2 of `power:PWR_FLAG`")), "{refused:?}");
}

/// An original KiCad 10 schematic with a symbol `L:Gate` of `units` units, each a normal body
/// (a square, input pin `U1` on the left, output `U2` on the right, where `U` is the unit) and a
/// passive pin `99` common to every unit. With `alternate`, the symbol declares
/// `(body_styles demorgan)` and has a De Morgan body that differs: a circle, the input pin moved,
/// an extra pin `U3` and the common pin moved. Part U1 places every unit, side by side, in body
/// style `shown`.
fn de_morgan_gates(units: u32, alternate: bool, shown: u32) -> String {
    let pin = |kind: &str, x: f64, y: f64, angle: u32, name: &str, number: String| {
        format!("(pin {kind} line (at {x} {y} {angle}) (length 2.54) (name \"{name}\") (number \"{number}\"))")
    };
    let mut bodies = format!(r#"(symbol "Gate_0_1" {})"#, pin("passive", 0.0, -5.08, 90, "C", "99".into()));
    if alternate {
        bodies += &format!(r#"(symbol "Gate_0_2" {})"#, pin("passive", 0.0, -7.62, 90, "C", "99".into()));
    }
    for unit in 1..=units {
        bodies += &format!(
            r#"(symbol "Gate_{unit}_1" (rectangle (start -2.54 -2.54) (end 2.54 2.54) (stroke (width 0.254)) (fill (type none))) {} {})"#,
            pin("input", -5.08, 0.0, 0, "A", format!("{unit}1")),
            pin("output", 5.08, 0.0, 180, "Y", format!("{unit}2")),
        );
        if alternate {
            bodies += &format!(
                r#"(symbol "Gate_{unit}_2" (circle (center 0 0) (radius 2.54) (stroke (width 0.254)) (fill (type none))) {} {} {})"#,
                pin("input", -5.08, 1.27, 0, "A", format!("{unit}1")),
                pin("output", 5.08, 0.0, 180, "Y", format!("{unit}2")),
                pin("input", 0.0, 5.08, 270, "B", format!("{unit}3")),
            );
        }
    }
    let declared = if alternate { "(body_styles demorgan)" } else { "" };
    let placed: String = (1..=units)
        .map(|unit| {
            format!(
                r#"(symbol (lib_id "L:Gate") (at {:.2} 50.8 0) (unit {unit}) (body_style {shown}) (property "Reference" "U1") (property "Value" "Gate"))"#,
                25.4 * f64::from(unit)
            )
        })
        .collect();
    format!(
        r#"(kicad_sch (version 20260306) (generator "eeschema") (generator_version "10.0") (uuid "aaaaaaaa-0000-4000-8000-000000000835")
        (paper "A4")
        (lib_symbols (symbol "L:Gate" {declared} (property "Reference" "U") (property "Value" "Gate") {bodies}))
        {placed})"#
    )
}

/// Each placed symbol as reference, unit, terminal numbers, pin positions on the sheet and
/// drawing, in reference and unit order.
type Body = (String, String, Vec<String>, Vec<crate::schematic::Point>, Vec<crate::schematic::Shape>);

/// The [`Body`] of every placed symbol of `project`.
fn bodies(project: &Project) -> Vec<Body> {
    let mut found: Vec<Body> = project
        .symbols()
        .iter()
        .map(|symbol| {
            let numbers = symbol.terminals().iter().map(|terminal| terminal.number().to_owned()).collect();
            (project.reference(symbol), symbol.unit_id().to_owned(), numbers, symbol.pins(), symbol.unit_definition().graphics())
        })
        .collect();
    found.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    found
}

#[test]
fn a_de_morgan_symbol_placed_in_its_normal_body_imports_that_body() {
    // KiCad 10 writes `(body_styles demorgan)` on a symbol with a De Morgan body (#503, #835).
    // Placed in the normal body, the part imports exactly as the same symbol without the
    // alternate body would: only the normal body's pins and drawing, and the common pin where
    // the normal body puts it.
    let imported = import(&de_morgan_gates(1, true, 1), "Declared").unwrap();
    let control = import(&de_morgan_gates(1, false, 1), "Control").unwrap();
    let found = bodies(&imported.project);
    assert_eq!(found, bodies(&control.project));
    let [(reference, _, numbers, _, drawing)] = found.as_slice() else { panic!("one placed symbol expected: {found:?}") };
    assert_eq!(reference, "U1");
    assert_eq!(numbers.iter().map(String::as_str).collect::<BTreeSet<_>>(), BTreeSet::from(["11", "12", "99"]));
    assert!(!drawing.is_empty());
    let note = "alternate (De Morgan) body of `L:Gate` left out";
    assert!(imported.report.notes().any(|(what, count)| what == note && count == 1), "{:?}", imported.report.notes().collect::<Vec<_>>());
    assert!(!control.report.notes().any(|(what, _)| what == note));
    // Without the declaration, a file may not say which body a part shows, so an alternate body
    // that differs still refuses the symbol.
    let undeclared = de_morgan_gates(1, true, 1).replace("(body_styles demorgan)", "");
    let refused = import(&undeclared, "Undeclared");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("places, names, types or hides pins differently")), "{refused:?}");
}

#[test]
fn a_de_morgan_symbol_placed_in_its_alternate_body_is_refused() {
    let refused = import(&de_morgan_gates(1, true, 2), "Alternate");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("U1 shows body style 2 of `L:Gate`")), "{refused:?}");
    // One unit of several in the alternate body refuses the file too.
    let one = de_morgan_gates(2, true, 1).replacen("(unit 2) (body_style 1)", "(unit 2) (body_style 2)", 1);
    let refused = import(&one, "One alternate");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("U1 shows body style 2 of `L:Gate`")), "{refused:?}");
}

#[test]
fn a_body_styles_setting_other_than_de_morgan_is_refused_by_name() {
    let declared = de_morgan_gates(1, true, 1);
    for (setting, named) in [
        (r#"(body_styles "Open" "Closed")"#, "library symbol setting `body_styles Open Closed` left out"),
        ("(body_styles mystery)", "library symbol setting `body_styles mystery` left out"),
        // A quoted string is not the bare `demorgan` keyword.
        (r#"(body_styles "demorgan")"#, "library symbol setting `body_styles demorgan` left out"),
    ] {
        let refused = import(&declared.replace("(body_styles demorgan)", setting), "Other");
        assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains(named)), "{setting}: {refused:?}");
    }
}

#[test]
fn every_unit_of_a_multi_unit_de_morgan_symbol_imports_its_normal_body() {
    let imported = import(&de_morgan_gates(3, true, 1), "Declared").unwrap();
    let control = import(&de_morgan_gates(3, false, 1), "Control").unwrap();
    let found = bodies(&imported.project);
    assert_eq!(found, bodies(&control.project));
    let units: Vec<(&str, &str)> = found.iter().map(|(reference, unit, ..)| (reference.as_str(), unit.as_str())).collect();
    assert_eq!(units, [("U1", "a"), ("U1", "b"), ("U1", "c")]);
    for ((_, _, numbers, _, _), unit) in found.iter().zip(1..) {
        let expected = BTreeSet::from([format!("{unit}1"), format!("{unit}2"), "99".to_owned()]);
        assert_eq!(numbers.iter().cloned().collect::<BTreeSet<_>>(), expected);
    }
    // The units are one part, and the symbol is noted once.
    assert_eq!(imported.project.components().count(), 1);
    let note = "alternate (De Morgan) body of `L:Gate` left out";
    assert!(imported.report.notes().any(|(what, count)| what == note && count == 1));
}

#[test]
fn a_local_power_symbol_imports_as_a_global_one_and_says_so() {
    let (text, xml) = kicad10("divider-kicad10");
    let note = "local power symbols imported as global ones (the same net on a single sheet)";
    assert!(!import(&text, "Divider").unwrap().report.notes().any(|(what, _)| what == note));
    // The fixture's netlist is KiCad's export of the `(power global)` file; in the review of
    // #503 KiCad 10.0.8 kept `(power local)` on GND and exported the same pins on it.
    // Normalize the checkout's newlines before matching across fixture lines.
    let text = text.replace("\r\n", "\n");
    let gnd = "(symbol \"power:GND\"\n\t\t\t(power global)";
    assert_eq!(text.matches(gnd).count(), 1);
    let local = text.replace(gnd, "(symbol \"power:GND\"\n\t\t\t(power local)");
    for input in [&local, &local.replace('\n', "\r\n")] {
        let imported = import(input, "Divider").unwrap();
        assert!(imported.report.notes().any(|(what, n)| what == note && n == 1), "{:?}", imported.report);
        assert_eq!(partition(&imported.project), kicad_partition(&xml));
        assert_eq!(named_nets(&imported.project), kicad_named_nets(&xml));
    }
}

#[test]
fn a_name_used_by_a_local_and_a_global_power_symbol_is_refused() {
    let text = file(&[place("power:GND", "#PWR01", 0.0, 0.0, 0, ""), place("power:GND2", "#PWR02", 10.16, 0.0, 0, "")].concat()).replace(
        "(symbol \"power:PWR_FLAG\"",
        r##"(symbol "power:GND2" (power local) (property "Reference" "#PWR") (property "Value" "GND")
            (symbol "GND2_1_1" (pin power_in line (at 0 0 270) (length 0) hide (name "GND") (number "1"))))
          (symbol "power:PWR_FLAG""##,
    );
    // Both power symbols name the net GND.
    let text = text.replace(r#"(property "Value" "GND2")"#, r#"(property "Value" "GND")"#);
    assert_eq!(text.matches(r#"(property "Value" "GND"))"#).count(), 2);
    let refused = import(&text, "Scopes");
    assert!(
        matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("`GND` is used by a local power symbol and a power symbol")),
        "{refused:?}"
    );
}

#[test]
fn a_field_value_changed_to_fit_is_reported() {
    let part = |value: &str| {
        let symbol = place("T:R", "R1", 0.0, 0.0, 0, "")
            .replace(r#"(property "Value" "v")"#, &format!(r#"(property "Value" "v") (property "Note" "{value}")"#));
        import(&file(&symbol), "Fields").unwrap()
    };
    let note = "field values shortened to 2,048 characters or stripped of control characters";
    let kept = |imported: &Imported| {
        imported.project.components().next().unwrap().metadata.fields.values().map(|f| f.value.chars().count()).collect::<Vec<_>>()
    };
    let fits = part(&"x".repeat(2048));
    assert_eq!(kept(&fits), [2048]);
    assert!(!fits.report.notes().any(|(what, _)| what == note));
    let long = part(&"x".repeat(2049));
    assert_eq!(kept(&long), [2048]);
    assert!(long.report.notes().any(|(what, n)| what == note && n == 1));
    // A line break inside a value is taken out, and reported too.
    let lines = part("a\\nb");
    assert_eq!(kept(&lines), [2]);
    assert!(lines.report.notes().any(|(what, n)| what == note && n == 1));
}

#[test]
fn a_wire_whose_point_list_holds_something_else_refuses_the_file() {
    let items = [place("T:R", "R1", 0.0, 0.0, 0, ""), "(wire (pts (xy 0 3.81) (via 0 6.35) (xy 0 8.89)))".into()].concat();
    let refused = import(&file(&items), "Points");
    assert!(matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("with a point that can't be read")), "{refused:?}");
}

#[test]
fn a_jumper_refusal_names_a_few_pins_of_a_few_groups_whatever_their_size() {
    let (text, _) = kicad10("jumper-control");
    let pins = (1..=5000).map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(" ");
    let groups = (0..6).map(|_| format!("({pins})")).collect::<Vec<_>>().join(" ");
    // Groups of one pin, repeated or not, join nothing and aren't named.
    let text = text.replace(
        "(duplicate_pin_numbers_are_jumpers no)",
        &format!("(duplicate_pin_numbers_are_jumpers no) (jumper_pin_groups (\"7\") (\"8\" \"8\") {groups})"),
    );
    let Err(CommandError::InvalidParams(message)) = import(&text, "Jumper") else { panic!("imported") };
    let group = "1+2+3+4+5+6+7+8+…";
    assert!(
        message.contains(&format!("J1 (`Fixture:InternalJumper`) joins pins {group}, {group}, {group}, {group}, … inside the part")),
        "{message}"
    );
    assert!(message.len() < 400, "{message}");
}

/// Whether everything drawn on the imported sheet lies on its paper.
fn on_paper(project: &Project) -> bool {
    let (Some(page), Some([min, max])) = (project.page(), project.drawing_bounds()) else { return false };
    let [low, high] = page.corners();
    low.x_nm <= min.x_nm && low.y_nm <= min.y_nm && max.x_nm <= high.x_nm && max.y_nm <= high.y_nm
}

#[test]
fn parts_keep_their_place_on_the_files_paper() {
    // KiCad measures from the paper's top-left corner: four parts near the corners of an A4
    // sheet and one at its centre.
    let corners = [("R1", 25.4, 25.4), ("R2", 271.78, 25.4), ("R3", 25.4, 184.15), ("R4", 271.78, 184.15), ("R5", 148.59, 105.41)];
    let items: String = corners.iter().map(|(r, x, y)| place("T:R", r, *x, *y, 0, "")).collect();
    let project = import(&file(&format!("(paper \"A4\") {items}")), "Corners").unwrap().project;
    let page = project.page().unwrap();
    assert_eq!((page.paper(), page.orientation(), page.at().x_nm, page.at().y_nm), (Paper::A4, Orientation::Landscape, 0, 0));
    assert!(on_paper(&project), "{:?} outside {:?}", project.drawing_bounds(), page.corners());
}

#[test]
fn the_files_paper_is_kept_or_replaced_and_reported() {
    let part = place("T:R", "R1", 50.8, 50.8, 0, "");
    for (paper, size, orientation) in [
        ("(paper \"A3\")", Paper::A3, Orientation::Landscape),
        ("(paper \"A3\" portrait)", Paper::A3, Orientation::Portrait),
        ("(paper \"A1\")", Paper::A1, Orientation::Landscape),
    ] {
        let imported = import(&file(&format!("{paper} {part}")), "Paper").unwrap();
        let page = imported.project.page().unwrap();
        assert_eq!((page.paper(), page.orientation(), page.at().x_nm, page.at().y_nm), (size, orientation, 0, 0), "{paper}");
        assert!(imported.report.notes().all(|(what, _)| !what.contains("paper")), "{paper}: {:?}", imported.report);
    }
    // Sizes the native sheet doesn't have, and A0, which reaches past the schematic's range from
    // the file's origin: the smallest paper around the drawing instead, reported.
    for paper in ["(paper \"USLetter\")", "(paper \"A5\")", "(paper \"User\" 100 50)", "(paper \"A0\")"] {
        let imported = import(&file(&format!("{paper} {part}")), "Paper").unwrap();
        let report: Vec<_> = imported.report.notes().collect();
        assert!(report.contains(&(PAPER_REPLACED, 1)), "{paper}: {report:?}");
        assert!(on_paper(&imported.project), "{paper}");
    }
}

#[test]
fn fallback_paper_holds_imported_text_notes() {
    // A note far right of the only part: the paper fitted around the drawing must reach it.
    let part = place("T:R", "R1", 50.8, 50.8, 0, "");
    let note = r#"(text "far note" (at 350 20 0) (effects (font (size 1.27 1.27))))"#;
    let imported = import(&file(&format!("(paper \"USLetter\") {part} {note}")), "Paper").unwrap();
    let [low, high] = imported.project.page().unwrap().corners();
    let at = imported.project.texts()[0].at;
    assert!(low.x_nm <= at.x_nm && at.x_nm <= high.x_nm && low.y_nm <= at.y_nm && at.y_nm <= high.y_nm, "{at:?} outside {low:?}..{high:?}");
    assert!(on_paper(&imported.project));
}

#[test]
fn fallback_paper_still_holds_small_drawings_near_the_range_edge() {
    use crate::schematic::Point;

    for (paper, at) in
        [("", Point { x_nm: -952_500_000, y_nm: 50_800_000 }), ("(paper \"USLetter\")", Point { x_nm: 50_800_000, y_nm: -952_500_000 })]
    {
        let part = place("T:R", "R1", at.x_nm as f64 / 1_000_000., at.y_nm as f64 / 1_000_000., 0, "");
        let imported = import(&file(&format!("{paper} {part}")), "Edge").unwrap();
        let page = imported.project.page().unwrap();
        assert_eq!(page.at().x_nm.min(page.at().y_nm), -MAX_CENTER_NM);
        assert_eq!(page.paper(), Paper::A4);
        assert_eq!(imported.project.symbols()[0].position, at);
        assert!(on_paper(&imported.project));
        let paper_reports: Vec<_> = imported.report.notes().filter(|(what, _)| what.contains("paper")).collect();
        if paper.is_empty() {
            assert!(paper_reports.is_empty(), "{paper_reports:?}");
        } else {
            assert_eq!(paper_reports, [(PAPER_REPLACED, 1)]);
        }
    }
}

#[test]
fn a_drawing_wider_than_every_paper_is_not_reported_as_held() {
    let items = format!("(paper \"USLetter\") {} {}", place("T:R", "R1", -762.0, 50.8, 0, ""), place("T:R", "R2", 762.0, 50.8, 0, ""));
    let imported = import(&file(&items), "Wide").unwrap();
    let report: Vec<_> = imported.report.notes().collect();
    assert!(!on_paper(&imported.project), "{:?}", imported.project.page());
    assert_eq!(report.iter().filter(|(what, _)| what.contains("paper")).collect::<Vec<_>>(), [&(PAPER_SHORT, 1)], "{report:?}");
}

#[test]
fn imported_field_visibility_and_text_geometry_survive_native_reopen() {
    let text = file(
        r##"(symbol (lib_id "power:GND") (at 40 45 0) (unit 1)
            (property "Reference" "#PWR09" (at 40 49 0) (hide yes))
            (property "Value" "GND" (at 41.2 48.3 0) (effects (font (size 0.9 0.9)))))
        (symbol (lib_id "T:R") (at 20 20 90) (mirror x) (unit 1)
            (property "Reference" "R1" (at 22 17 90) (effects (font (size 1 1)) (justify right)))
            (property "Value" "10k" (at 23 18 0) (effects (font (size 0.8 0.8)))))
        (symbol (lib_id "T:R") (at 60 20 270) (mirror x) (unit 1)
            (property "Reference" "R2" (at 62 17 0) (effects (font (size 1 1)) (justify left))))
        (label "SIGNAL" (at 15 15 180) (effects (font (size 0.75 0.75))))"##,
    );
    let result = import(&text, "Field appearance").unwrap();
    let saved = encode_documents(result.project).unwrap();
    let project = decode_documents(&saved).unwrap();
    let power = project.symbols().iter().find(|symbol| project.reference(symbol) == "#PWR09").unwrap();
    assert!(!power.field_layout["reference"].visible);
    assert!(power.field_layout["value"].visible);
    assert_eq!(power.field_layout["value"].height_nm, 900_000);
    let resistor = project.symbols().iter().find(|symbol| project.reference(symbol) == "R1").unwrap();
    for (field, expected) in [("reference", (22_000_000, 17_000_000)), ("value", (23_000_000, 18_000_000))] {
        let offset = resistor.field_layout[field].offset.unwrap();
        let (x, y) = crate::schematic::place(offset.x_nm, offset.y_nm, resistor.turns(), resistor.is_mirrored());
        assert_eq!((resistor.position.x_nm + x, resistor.position.y_nm + y), expected);
    }
    assert_eq!(resistor.field_layout["reference"].rotation, 0);
    assert_eq!(resistor.field_layout["reference"].align, crate::schematic::TextAlign::Start);
    assert_eq!(resistor.field_layout["value"].rotation, 90);
    let rotated = project.symbols().iter().find(|symbol| project.reference(symbol) == "R2").unwrap();
    assert_eq!(rotated.field_layout["reference"].rotation, 90);
    assert_eq!(rotated.field_layout["reference"].align, crate::schematic::TextAlign::Start);
    assert_eq!(project.net_labels()[0].text.as_ref().unwrap().height_nm, 750_000);
    assert_eq!(encode_documents(project).unwrap(), saved);
}

/// Each KiCad global label shape becomes the native shape and survives save and reopen; a
/// local label has none. An unknown shape is placed with the plain outline and reported.
#[test]
fn global_label_shapes_import_and_survive_reopen() {
    use crate::net_labels::Shape;
    let labels: String = ["input", "output", "bidirectional", "tri_state", "passive", "diamond"]
        .iter()
        .enumerate()
        .map(|(i, shape)| {
            let y = 20 + 5 * i;
            format!(r#"(global_label "G_{shape}" (shape {shape}) (at 20 {y} 0) (effects (font (size 1.27 1.27))))"#)
        })
        .chain([r#"(label "LOCAL" (at 20 60 0) (effects (font (size 1.27 1.27))))"#.to_owned()])
        .collect();
    let imported = import(&file(&labels), "Shapes").unwrap();
    let notes: Vec<_> = imported.report.notes().collect();
    assert!(notes.contains(&("global labels with an unknown shape placed with the plain outline", 1)), "{notes:?}");
    assert!(!notes.iter().any(|(note, _)| note.contains("global label shapes")), "{notes:?}");
    let saved = encode_documents(imported.project).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    let shapes: Vec<_> = reopened.net_labels().iter().map(|label| (label.name.as_str(), label.shape)).collect();
    assert_eq!(
        shapes,
        [
            ("G_input", Some(Shape::Input)),
            ("G_output", Some(Shape::Output)),
            ("G_bidirectional", Some(Shape::Bidirectional)),
            ("G_tri_state", Some(Shape::TriState)),
            ("G_passive", Some(Shape::Passive)),
            ("G_diamond", None),
            ("LOCAL", None),
        ]
    );
    assert_eq!(encode_documents(reopened).unwrap(), saved);
}

/// Buses, entries in either orientation and bus labels import (#43). An entry's bus end is the
/// end on a bus, its wire keeps its label's net, and the bus joins no net.
#[test]
fn buses_entries_and_bus_labels_import() {
    let items = [
        "(bus (pts (xy 0 -20) (xy 30 -20)))".to_owned(),
        r#"(label "D[0..1]" (at 0 -20 0))"#.into(),
        "(bus_entry (at 10 -20) (size 2.54 2.54))".into(),
        "(bus_entry (at 22.54 -22.54) (size -2.54 2.54))".into(),
        wire(&[(12.54, -17.46), (12.54, -10.0)]),
        r#"(label "D0" (at 12.54 -10 0))"#.into(),
        wire(&[(22.54, -22.54), (22.54, -30.0)]),
        r#"(label "D1" (at 22.54 -30 0))"#.into(),
    ]
    .concat();
    let imported = import(&file(&items), "Bus").unwrap();
    let project = &imported.project;
    let mm = |x: f64, y: f64| crate::schematic::Point { x_nm: (x * 1e6).round() as i64, y_nm: (y * 1e6).round() as i64 };
    assert_eq!(project.buses().len(), 1);
    assert_eq!(project.buses()[0].points, [mm(0.0, -20.0), mm(30.0, -20.0)]);
    let entries: Vec<_> = project.bus_entries().iter().map(|entry| (entry.at, entry.direction)).collect();
    assert_eq!(entries, [(mm(10.0, -20.0), crate::buses::Direction::DownRight), (mm(20.0, -20.0), crate::buses::Direction::UpRight)]);
    let label = project.net_labels().iter().find(|label| label.name == "D[0..1]").unwrap();
    assert_eq!(label.style, crate::net_labels::Style::Bus);
    let analysis = project.bus_analysis();
    assert_eq!(analysis.entries.iter().map(|entry| entry.member.clone()).collect::<Vec<_>>(), [Some("D0".into()), Some("D1".into())]);
    assert_eq!(project.check_buses(&mut Default::default()).total_findings, 0);
    let notes: Vec<_> = imported.report.notes().collect();
    assert!(!notes.iter().any(|(what, _)| *what == "wire ends that touch nothing"), "wires ending on entries touch them: {notes:?}");
    let saved = encode_documents(imported.project.clone()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
}

/// Bus forms with no exact native counterpart refuse the file, each with its own reason.
#[test]
fn unsupported_bus_forms_are_refused() {
    let refused = |items: &str| match import(&file(items), "x") {
        Err(CommandError::InvalidParams(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    let bus = "(bus (pts (xy 0 0) (xy 20 0)))";
    assert!(refused(&format!(r#"{bus}(label "DATA" (at 5 0 0))"#)).contains("isn't a vector bus name"));
    assert!(refused(&format!(r#"{bus}(global_label "D[0..1]" (at 5 0 0))"#)).contains("only local bus labels import"));
    assert!(refused(r#"(label "D[0..1]" (at 5 5 0))"#).contains("isn't on a bus"));
    assert!(refused(&format!("{bus}(bus_entry (at 5 0) (size 1.27 1.27))")).contains("isn't 2.54 mm"));
    assert!(refused("(bus (pts (xy 5 5) (xy 5 5)))").contains("has no length"));
    // A vector past the native member limit is still a bus name, not a scalar label.
    assert!(refused(r#"(label "D[0..127]" (at 5 5 0))"#).contains("isn't on a bus"));
    // Repeated points are dropped before the point limit and the geometry searches, so a
    // label on a bus written with many duplicate points still lands on it.
    let repeated: String = (0..=crate::buses::MAX_POINTS).map(|_| "(xy 0 0) ").collect();
    let label = r#"(label "D[0..1]" (at 5 0 0))"#;
    assert!(import(&file(&format!("(bus (pts {repeated}(xy 20 0))){label}")), "x").is_ok());
    // Past the entry limit only the limit is reported; no entry is examined.
    let entries: String = (0..=crate::buses::MAX_ENTRIES).map(|i| format!("(bus_entry (at {i} 50) (size 1.27 1.27))")).collect();
    let message = refused(&format!("{bus}{entries}"));
    assert!(message.contains("bus entries; a sheet holds at most") && !message.contains("isn't 2.54 mm"), "{message}");
}

/// Sheet pins and hierarchical labels carry a bus when they have a vector or brace group name,
/// or when they sit on a bus; each is refused, and a scalar pin away from buses is not.
#[test]
fn bus_sheet_pins_and_interface_labels_are_refused() {
    let at = |x: i64, y: i64| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 };
    let reasons = |pins: &[(&str, Point)], labels: &[(&str, Point)]| {
        let mut schematic = pcbcraft_kicad::schematic::read_schematic(&file("(bus (pts (xy 0 0) (xy 20 0)))")).unwrap();
        let own = |list: &[(&str, Point)]| list.iter().map(|(name, at)| (name.to_string(), *at)).collect::<Vec<_>>();
        let mut refusals = Refusals::default();
        let _ = buses::plan(&mut schematic, &own(labels), &own(pins), &mut refusals);
        refusals.check().err().map(|error| error.to_string()).unwrap_or_default()
    };
    assert!(reasons(&[("{SDA SCL}", at(50, 50))], &[]).contains("sheet pin `{SDA SCL}` carries a bus"));
    assert!(reasons(&[("I2C{SDA SCL}", at(50, 50))], &[]).contains("carries a bus"));
    assert!(reasons(&[("DATA", at(5, 0))], &[]).contains("sheet pin `DATA` carries a bus"));
    assert_eq!(reasons(&[("DATA", at(50, 50))], &[]), "");
    assert!(reasons(&[], &[("{SDA SCL}", at(50, 50))]).contains("hierarchical label `{SDA SCL}` carries a bus"));
    assert!(reasons(&[], &[("D[0..127]", at(50, 50))]).contains("hierarchical label `D[0..127]` carries a bus"));
}

/// Imports that worked before #1029 still give the same bytes. Each committed fixture, each
/// committed board with the divider, and a small hierarchy are imported and packed, and the
/// SHA-256 of each result ("refused" for a refusal) is compared with `fixture_digests.txt`,
/// recorded from the code before #1029, except `notes-kicad10.kicad_sch`, recorded after #897
/// kept imported notes' line breaks, and the two `divider.kicad_sch+…kicad_pcb` lines,
/// recorded after #1110 derived board IDs from narrower seeds. After
/// blessing on pre-#1029 code, restore those lines from Git (or bless again on current code
/// and keep only those lines). Run with `PCBCRAFT_BLESS_IMPORT_DIGESTS=1` to rewrite
/// that record instead; do so only on the code whose output is the reference.
#[test]
fn existing_fixtures_import_byte_identical() {
    use sha2::{Digest, Sha256};
    let fixture = |name: &str| std::fs::read_to_string(format!("{}/../kicad/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let digest = |result: Result<Imported, CommandError>| match result {
        Ok(imported) => format!("{:x}", Sha256::digest(crate::persistence::encode_packed(imported.project).unwrap())),
        Err(_) => "refused".to_owned(),
    };
    let mut found = Vec::new();
    for name in [
        "divider.kicad_sch",
        "divider-kicad10.kicad_sch",
        "exclusions-kicad10.kicad_sch",
        "jumper-control.kicad_sch",
        "jumper-kicad10.kicad_sch",
        "notes-kicad10.kicad_sch",
        "text-box-corners-kicad8.kicad_sch",
    ] {
        found.push(format!("{name} {}", digest(import(&fixture(name), "Fixture"))));
    }
    for name in ["board-text.kicad_pcb", "zone-keepout.kicad_pcb"] {
        let paired = import(&fixture("divider.kicad_sch"), "Fixture").and_then(|schematic| board::import(schematic, &fixture(name)));
        found.push(format!("divider.kicad_sch+{name} {}", digest(paired)));
    }
    // Two sheet symbols showing one child, so every sheet of a hierarchy goes through import.
    let root = r#"(kicad_sch (uuid "50000000-0000-4000-8000-000000000000")
        (sheet (uuid "50000000-0000-4000-8000-000000000001") (at 10 20) (size 25 25)
          (property "Sheetname" "First") (property "Sheetfile" "child.kicad_sch"))
        (sheet (uuid "50000000-0000-4000-8000-000000000002") (at 50 20) (size 25 25)
          (property "Sheetname" "Second") (property "Sheetfile" "child.kicad_sch")))"#;
    let child = r#"(kicad_sch (wire (pts (xy 20 30) (xy 40 30)))
        (label "Signal" (at 20 30 0) (effects (font (size 1.27 1.27))))
        (text "Note" (at 20 40 0) (effects (font (size 1.27 1.27)))))"#;
    let occurrences = hierarchy::load("root.kicad_sch", |file, _| Ok((if file == "root.kicad_sch" { root } else { child }).to_owned()));
    found.push(format!("hierarchy {}", digest(occurrences.and_then(|occurrences| hierarchy::import(&occurrences, "Fixture")))));
    let found = found.join("\n") + "\n";
    let record = concat!(env!("CARGO_MANIFEST_DIR"), "/src/kicad_import/fixture_digests.txt");
    if std::env::var_os("PCBCRAFT_BLESS_IMPORT_DIGESTS").is_some() {
        std::fs::write(record, &found).unwrap();
        return;
    }
    let recorded = std::fs::read_to_string(record).unwrap_or_default();
    // `notes-kicad10.kicad_sch` was re-recorded when imported notes kept their line breaks
    // (#897), and the paired board lines when board IDs got stable seeds (#1110), and the
    // `zone-keepout.kicad_pcb` pair when a zone's minimum width was imported (#855), so code
    // before #1029 no longer reproduces those digests.
    assert_eq!(
        recorded, found,
        "record the reference with PCBCRAFT_BLESS_IMPORT_DIGESTS=1 on the code before #1029, \
         except notes-kicad10.kicad_sch, which is recorded on the code after #897's multi-line notes, \
         and the paired board lines, recorded on the code after #1110's stable board IDs \
         (zone-keepout.kicad_pcb after #855's imported minimum width)"
    );
}

/// Each sheet of a hierarchy is checked even after one is refused, so one refusal names every
/// sheet's reasons, each led by its file and instance path (#1029).
#[test]
fn every_refused_sheet_of_a_hierarchy_is_named_in_one_refusal() {
    const ROOT: &str = "60000000-0000-4000-8000-000000000000";
    const A: &str = "60000000-0000-4000-8000-000000000001";
    const B: &str = "60000000-0000-4000-8000-000000000002";
    let block = |id: &str, x: u32, file: &str| {
        format!(r#"(sheet (uuid "{id}") (at {x} 20) (size 25 25) (property "Sheetname" "{file}") (property "Sheetfile" "{file}.kicad_sch"))"#)
    };
    let root = format!(r#"(kicad_sch (uuid "{ROOT}") {} {})"#, block(A, 10, "bus"), block(B, 50, "diagonal"));
    let occurrences = hierarchy::load("root.kicad_sch", |file, _| match file {
        "root.kicad_sch" => Ok(root.clone()),
        "bus.kicad_sch" => Ok("(kicad_sch (bus (pts (xy 0 20) (xy 5 25))))".to_owned()),
        "diagonal.kicad_sch" => Ok(format!("(kicad_sch {})", wire(&[(0.0, 0.0), (2.54, 2.54)]))),
        _ => Err("missing sheet".into()),
    })
    .unwrap();
    let message = match hierarchy::import(&occurrences, "Two sheets") {
        Err(CommandError::InvalidParams(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    assert!(message.starts_with(SCHEMATIC_REFUSED), "{message}");
    assert!(
        message.contains(&format!("\n- bus.kicad_sch (/{ROOT}/{A}): a bus from (0.00 mm, 20.00 mm) to (5.00 mm, 25.00 mm) is diagonal")),
        "{message}"
    );
    assert!(
        message.contains(&format!("\n- diagonal.kicad_sch (/{ROOT}/{B}): a wire from (0.00 mm, 0.00 mm) to (2.54 mm, 2.54 mm) is diagonal")),
        "{message}"
    );
}

/// Content the reader lost in one sheet doesn't hide another sheet's reasons: one refusal names
/// both, each by its file and instance path (#1029).
#[test]
fn lost_content_and_other_sheet_reasons_are_named_together() {
    const ROOT: &str = "61000000-0000-4000-8000-000000000000";
    const A: &str = "61000000-0000-4000-8000-000000000001";
    const B: &str = "61000000-0000-4000-8000-000000000002";
    let block = |id: &str, x: u32, file: &str| {
        format!(r#"(sheet (uuid "{id}") (at {x} 20) (size 25 25) (property "Sheetname" "{file}") (property "Sheetfile" "{file}.kicad_sch"))"#)
    };
    let root = format!(r#"(kicad_sch (uuid "{ROOT}") {} {})"#, block(A, 10, "lost"), block(B, 50, "bus"));
    let occurrences = hierarchy::load("root.kicad_sch", |file, _| match file {
        "root.kicad_sch" => Ok(root.clone()),
        "lost.kicad_sch" => Ok("(kicad_sch (wire (pts (xy 0 20))))".to_owned()),
        "bus.kicad_sch" => Ok("(kicad_sch (bus (pts (xy 0 20) (xy 5 25))))".to_owned()),
        _ => Err("missing sheet".into()),
    })
    .unwrap();
    let message = match hierarchy::import(&occurrences, "Lost and bus") {
        Err(CommandError::InvalidParams(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    assert!(message.contains(&format!("\n- lost.kicad_sch (/{ROOT}/{A}): wire without two points")), "{message}");
    assert!(
        message.contains(&format!("\n- bus.kicad_sch (/{ROOT}/{B}): a bus from (0.00 mm, 20.00 mm) to (5.00 mm, 25.00 mm) is diagonal")),
        "{message}"
    );
}

/// Scalar formatting and variable delimiters must not be mistaken for group buses.
#[test]
fn scalar_text_expressions_are_not_bus_groups() {
    for name in ["~{RESET}", "~{SPI_SS}", "V_{out}", "V^{2}", "~{V_{out}}", "~{A{B}}"] {
        let imported = import(&file(&format!("(label \"{name}\" (at 0 0 0))")), "Expressions").unwrap();
        assert_eq!(imported.project.net_labels()[0].name, name);
        let docs = encode_documents(imported.project.clone()).unwrap();
        assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
    }
}

/// Project variables use native commands before matching scalar names and keep unsupported entries visible in the report.
#[test]
fn imported_project_text_variables_drive_scalar_names_and_roundtrip() {
    let settings = json!({"text_variables":{"SIGNAL":"~{RESET}","bad name":"value","NotText":42}});
    let imported = import_with_settings(&file("(label \"${SIGNAL}\" (at 0 0 0))"), "Expressions", Some(&settings)).unwrap();
    assert_eq!(imported.project.resolved_net_name("${SIGNAL}"), "~{RESET}");
    assert_eq!(imported.project.net_labels()[0].name, "${SIGNAL}");
    assert!(imported.report.notes().any(|(note, _)| note.contains("bad name")));
    assert!(imported.report.notes().any(|(note, _)| note.contains("NotText")));
    let docs = encode_documents(imported.project.clone()).unwrap();
    let reopened = decode_documents(&docs).unwrap();
    assert_eq!(reopened.resolved_net_name("${SIGNAL}"), "~{RESET}");
    assert_eq!(encode_documents(reopened).unwrap(), docs);
}

/// Board text uses the same project aliases before and after a native save.
#[test]
fn standard_project_aliases_resolve_after_import_and_reopen() {
    let settings = json!({"text_variables":{"REVISION":"v0.2","COMPANY":"Workshop"}});
    let imported = import_with_settings(&file("(label \"Signal\" (at 0 0 0))"), "Expressions", Some(&settings)).unwrap();
    let docs = encode_documents(imported.project.clone()).unwrap();
    let reopened = decode_documents(&docs).unwrap();
    for project in [&imported.project, &reopened] {
        let result = project.resolve_text(None, "${COMPANY} ${REVISION} @project.Revision");
        assert_eq!(result.text, "Workshop v0.2 v0.2");
        assert!(result.unknown.is_empty());
    }
}

/// Case-sensitive source variables must not overwrite each other through native case folding.
#[test]
fn project_variable_case_collisions_are_refused_without_publishing_partial_settings() {
    for variables in [json!({"SIGNAL":"A","signal":"B"}), json!({"revision":"C"}), json!({"Revision":"A","REVISION":"B"}), json!({"DATE":"today"})] {
        let mut imported = import(&file("(label \"Signal\" (at 0 0 0))"), "Expressions").unwrap();
        let before = encode_documents(imported.project.clone()).unwrap();
        let error = super::project_settings::apply(&mut imported, &json!({"text_variables":variables})).unwrap_err();
        assert!(error.to_string().contains("case"), "{error}");
        assert_eq!(encode_documents(imported.project).unwrap(), before);
    }
}

/// Without source metadata, system aliases and unresolved variables must not adopt native defaults.
#[test]
fn electrical_variables_require_supported_source_context() {
    for name in ["${TITLE}", "${SIGNAL}", "${R1:VALUE}", "${NET_NAME}", "${bad${SIGNAL}}"] {
        let error = import(&file(&format!("(label \"{name}\" (at 0 0 0))")), "Expressions").unwrap_err();
        assert!(error.to_string().contains("electrical text expression"), "{error}");
        assert!(!error.to_string().contains("bus name"), "{error}");
    }
}

/// Native @ references, source case differences, cycles and local fields cannot alter imported net identity.
#[test]
fn electrical_variables_refuse_ambiguous_or_different_expansion() {
    let source = file("(label \"${SIGNAL}\" (at 0 0 0))");
    for variables in [
        json!({"SIGNAL":"@project.Company"}),
        json!({"SIGNAL":"@@"}),
        json!({"signal":"other"}),
        json!({"SIGNAL":"${SIGNAL}"}),
        json!({"SIGNAL":"D[0..1]"}),
        json!({"SIGNAL":"${TITLE}","TITLE":"other"}),
    ] {
        let error = import_with_settings(&source, "Expressions", Some(&json!({"text_variables":variables}))).unwrap_err();
        assert!(error.to_string().contains("electrical text expression"), "{error}");
    }
    let settings = json!({"text_variables":{"SIGNAL":"${BASE}_OUT","BASE":"RESET"}});
    let imported = import_with_settings(&source, "Expressions", Some(&settings)).unwrap();
    assert_eq!(imported.project.resolved_net_name("${SIGNAL}"), "RESET_OUT");
    let field_source = file("(label \"${SIGNAL}\" (at 0 0 0) (property \"SIGNAL\" \"other\"))");
    let error = import_with_settings(&field_source, "Expressions", Some(&settings)).unwrap_err();
    assert!(error.to_string().contains("label-field context"), "{error}");
}

/// Hierarchical sources need their own sheet-field context even when project values exist.
#[test]
fn electrical_variables_refuse_unmodeled_sheet_context() {
    let source = pcbcraft_kicad::read_schematic(&file("(label \"${SIGNAL}\" (at 0 0 0))")).unwrap();
    let settings = json!({"text_variables":{"SIGNAL":"RESET"}});
    let error = super::text_variables::validate_source(&source, Some(&settings), false).unwrap_err();
    assert!(error.to_string().contains("sheet or label-field context"), "{error}");
}

/// Expanded names must pass the same mixed-marker guard as authored literal names.
#[test]
fn electrical_variables_check_the_finished_name_and_marker_kind() {
    let settings = json!({"text_variables":{"SIGNAL":"RESET","SUFFIX":"","SPACE":" "}});
    let source = file("(label \"A${SPACE}B${SUFFIX}\" (at 0 0 0))");
    let imported = import_with_settings(&source, "Expressions", Some(&settings)).unwrap();
    assert_eq!(imported.project.resolved_net_name("A${SPACE}B${SUFFIX}"), "A B");
    let mixed = file("(label \"${SIGNAL}\" (at 0 0 0)) (global_label \"RESET\" (at 10 0 0) (shape input))");
    let error = import_with_settings(&mixed, "Expressions", Some(&settings)).unwrap_err();
    assert!(error.to_string().contains("different kinds of electrical marker"), "{error}");
}

/// A file import marks the project as replaced also when it gives the document the session
/// opened, so a host that saves in place asks for Save As. Undo gives the opened project back
/// with its save location, and Redo marks the replacement again.
#[test]
fn a_file_import_over_the_opened_project_is_a_replacement() {
    let imported = import(DIVIDER, "Divider").unwrap();
    let mut session = Session::default();
    session.open_snapshot(Arc::clone(&imported.project));
    session.apply("project.rename", &json!({"name": "Edited"})).unwrap();
    assert!(!session.project_was_replaced());

    session.adopt_kicad_import(&imported).unwrap();
    assert!(session.snapshot().unwrap().same_document(&imported.project));
    assert!(session.project_was_replaced(), "the import replaced the opened project");
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(session.snapshot().unwrap().name, "Edited");
    assert!(!session.project_was_replaced());
    session.apply("edit.redo", &json!({})).unwrap();
    assert!(session.project_was_replaced());
}

/// A file with a two-pin part `L:Mcu`, whose pin 1 `I` (input) has `alternates` and is drawn with
/// `pin`, placed as U1 with `choices` for its pins.
fn mcu(alternates: &str, pin: &str, choices: &str) -> String {
    format!(
        r#"(kicad_sch (version 20250114) (uuid "aaaaaaaa-0000-4000-8000-000000000000")
        (lib_symbols (symbol "L:Mcu" (property "Reference" "U") (property "Value" "Mcu")
          (symbol "Mcu_1_1" (pin input line (at -5.08 0 0) {pin} (name "I") (number "1") {alternates})
                            (pin input line (at -5.08 -2.54 0) (length 2.54) (name "J") (number "2")))))
        (symbol (lib_id "L:Mcu") (at 50.8 50.8 0) (unit 1) (property "Reference" "U1") (property "Value" "Mcu") {choices}))"#
    )
}

/// The effective name and type of `part`'s pin `number`.
fn function(project: &Project, reference: &str, number: &str) -> (String, crate::schematic::ElectricalType) {
    let part = project.components().find(|part| part.reference() == reference).unwrap();
    let pin = &part.definition.pins()[part.definition.pin_index(number).unwrap()];
    let (name, kind) = project.effective_pin(part, pin);
    (name.unwrap().to_owned(), kind)
}

/// A pin's alternate functions and the one its part chooses import, and survive saving (#1921).
#[test]
fn alternate_pin_functions_and_the_chosen_one_import() {
    use crate::schematic::ElectricalType::{Bidirectional, Input, Output};
    let declared = r#"(alternate "ALT_1" output line) (alternate "ALT_2" bidirectional line)"#;
    let lead = "(length 2.54)";
    let text = mcu(declared, lead, r#"(pin "1" (uuid "aaaaaaaa-0000-4000-8000-000000000001") (alternate "ALT_1")) (pin "2")"#);
    let imported = import(&text, "Mcu").unwrap();
    assert_eq!(imported.report.notes().count(), 0, "{:?}", imported.report);
    let part = imported.project.components().next().unwrap();
    let alternates: Vec<_> = part.definition.pins()[0].alternates.iter().map(|a| (a.name.as_str(), a.electrical_type)).collect();
    assert_eq!(alternates, [("ALT_1", Output), ("ALT_2", Bidirectional)]);
    let reopened = decode_documents(&encode_documents(imported.project.clone()).unwrap()).unwrap();
    for project in [&imported.project, &reopened] {
        assert_eq!(function(project, "U1", "1"), ("ALT_1".into(), Output));
        assert_eq!(function(project, "U1", "2"), ("J".into(), Input));
    }
    // A pin without a name of its own draws the chosen one.
    let unnamed = import(&text.replace(r#"(name "I")"#, r#"(name "~")"#), "Mcu").unwrap();
    assert_eq!(function(&unnamed.project, "U1", "1"), ("ALT_1".into(), Output));
    let pin = &unnamed.project.symbols()[0].unit_definition().pins()[0];
    assert!(pin.name.is_none() && pin.appearance.as_ref().unwrap().show_name);
    // A no-connect mark on the pin belongs to the chosen function's type, so the check accepts it.
    let marked = import(&format!("{} (no_connect (at 45.72 50.8)))", text.strip_suffix(')').unwrap()), "Mcu").unwrap();
    let markers = marked.project.check_no_connects(0).markers;
    assert_eq!(markers.iter().map(|marker| (marker.electrical_type, marker.issues.len())).collect::<Vec<_>>(), [(Output, 0)]);
    // KiCad keeps the pin's own function for a choice its symbol doesn't declare, or one that
    // repeats the pin's own name.
    for (declared, choice) in [(declared, "NOPE"), (r#"(alternate "I" output line)"#, "I")] {
        let imported = import(&mcu(declared, lead, &format!(r#"(pin "1" (alternate "{choice}"))"#)), "Mcu").unwrap();
        assert_eq!(function(&imported.project, "U1", "1"), ("I".into(), Input), "{choice}");
        assert_eq!(imported.report.notes().count(), 0, "{:?}", imported.report);
    }
}

/// A function the native symbol can't hold keeps the pin's own one, and the report names a chosen
/// one: past the native limit, on a pin drawn without a lead, or with a name that repeats another
/// once shortened.
#[test]
fn alternate_pin_functions_left_out_are_reported() {
    let many: String = (1..=17).map(|n| format!(r#"(alternate "F{n}" output line)"#)).collect();
    let long = "N".repeat(32);
    let clash = format!(r#"(alternate "{long}A" output line) (alternate "{long}B" bidirectional line)"#);
    let lead = "(length 2.54)";
    for (declared, pin, chosen, note) in [
        (many.as_str(), lead, "F17", "alternate pin functions past the first 16 of a pin left out"),
        (r#"(alternate "ALT_1" output line)"#, "(length 2.54) (hide yes)", "ALT_1", "alternate functions of pins drawn without a lead left out"),
        (
            clash.as_str(),
            lead,
            &format!("{long}B"),
            "alternate pin functions whose name is blank or, trimmed to 32 characters, repeats another left out",
        ),
    ] {
        let imported = import(&mcu(declared, pin, &format!(r#"(pin "1" (alternate "{chosen}"))"#)), "Mcu").unwrap();
        assert_eq!(function(&imported.project, "U1", "1").0, "I", "{chosen}");
        let notes: Vec<_> = imported.report.notes().map(|(note, count)| (note.to_owned(), count)).collect();
        assert!(notes.contains(&(note.to_owned(), 1)), "{chosen}: {notes:?}");
        assert!(
            notes.iter().any(|(note, _)| note.starts_with("alternate function `") && note.ends_with("chosen for U1 pin 1 left out")),
            "{notes:?}"
        );
    }
}

/// A project holds 4,096 choices: the part that would pass it keeps its pins' own functions, and the
/// report names it.
#[test]
fn a_part_past_the_projects_chosen_functions_is_named() {
    let pins: String = (0..1024)
        .map(|n| {
            let (x, y) = (f64::from(n % 32) * 2.54, f64::from(n / 32) * -2.54);
            format!(r#"(pin passive line (at {x} {y} 0) (length 1.27) (name "P") (number "{}") (alternate "ALT" output line))"#, n + 1)
        })
        .collect();
    let choices: String = (1..=1024).map(|n| format!(r#"(pin "{n}" (alternate "ALT"))"#)).collect();
    let parts: String = (1..=5)
        .map(|n| {
            format!(r#"(symbol (lib_id "L:Big") (at {} 101.6 0) (unit 1) (property "Reference" "U{n}") (property "Value" "Big") {choices})"#, n * 127)
        })
        .collect();
    let text = format!(
        r#"(kicad_sch (version 20250114) (uuid "aaaaaaaa-0000-4000-8000-000000000000")
        (lib_symbols (symbol "L:Big" (property "Reference" "U") (symbol "Big_1_1" {pins}))) {parts})"#
    );
    let imported = import(&text, "Big").unwrap();
    assert_eq!(function(&imported.project, "U4", "1024").0, "ALT");
    assert_eq!(function(&imported.project, "U5", "1").0, "P");
    let notes: Vec<_> = imported.report.notes().collect();
    assert_eq!(notes, [("alternate functions chosen for pins of U5 left out, past a project's 4,096", 1024)]);
}

/// KiCad joins a hidden pin set to a power input function to a net by name, so the file refuses.
#[test]
fn a_hidden_pin_set_to_a_power_input_refuses_the_file() {
    let declared = r#"(alternate "VDDX" power_in line)"#;
    let choice = r#"(pin "1" (alternate "VDDX"))"#;
    let refused = import(&mcu(declared, "(length 2.54) (hide yes)", choice), "Mcu");
    assert!(
        matches!(&refused, Err(CommandError::InvalidParams(m)) if m.contains("U1 sets hidden pin 1 to the power input function `VDDX`")),
        "{refused:?}"
    );
    assert!(import(&mcu(declared, "(length 2.54) (hide yes)", ""), "Mcu").is_ok(), "the function isn't chosen");
    assert!(import(&mcu(declared, "(length 2.54)", choice), "Mcu").is_ok(), "the pin is visible");
}

/// Each unit's own pin takes the function its placed unit chooses. A pin every unit draws has one
/// function in PCBCraft, so units that choose differently keep the first and say so.
#[test]
fn units_choose_their_own_pins_functions() {
    use crate::schematic::ElectricalType::{Bidirectional, Input, Output};
    let pin = |y: f64, name: &str, number: u32| {
        format!(
            r#"(pin input line (at -5.08 {y} 0) (length 2.54) (name "{name}") (number "{number}") (alternate "ALT_1" output line) (alternate "ALT_2" bidirectional line))"#
        )
    };
    let unit = |unit: u32, x: f64, choices: &str| {
        format!(r#"(symbol (lib_id "L:Two") (at {x} 50.8 0) (unit {unit}) (property "Reference" "U1") (property "Value" "Two") {choices})"#)
    };
    let text = format!(
        r#"(kicad_sch (version 20250114) (uuid "aaaaaaaa-0000-4000-8000-000000000000")
        (lib_symbols (symbol "L:Two" (property "Reference" "U") (property "Value" "Two")
          (symbol "Two_0_1" {}) (symbol "Two_1_1" {}) (symbol "Two_2_1" {}))) {} {})"#,
        pin(5.08, "C", 9),
        pin(0.0, "I", 1),
        pin(0.0, "J", 2),
        // Unit 1 also lists a choice for pin 2, which only unit 2 draws: KiCad ignores it.
        unit(1, 50.8, r#"(pin "9" (alternate "ALT_1")) (pin "2" (alternate "ALT_1"))"#),
        unit(2, 101.6, r#"(pin "9" (alternate "ALT_2")) (pin "1" (alternate "ALT_1")) (pin "2" (alternate "ALT_2"))"#),
    );
    let imported = import(&text, "Two").unwrap();
    let project = &imported.project;
    assert_eq!(function(project, "U1", "1"), ("I".into(), Input));
    assert_eq!(function(project, "U1", "2"), ("ALT_2".into(), Bidirectional));
    assert_eq!(function(project, "U1", "9"), ("ALT_1".into(), Output));
    let notes: Vec<_> = imported.report.notes().map(|(note, _)| note.to_owned()).collect();
    assert_eq!(notes, ["function of U1 pin 9 that differs between its units taken from the first"]);
}

/// A placed unit chooses only among the functions its own drawing of a pin declares, by name and
/// type, though the terminal holds every unit's.
#[test]
fn a_unit_chooses_among_the_functions_its_own_pin_declares() {
    use crate::schematic::ElectricalType::{Input, Output};
    let pin = |alternate: &str| format!(r#"(pin input line (at -5.08 0 0) (length 2.54) (name "I") (number "1") {alternate})"#);
    let text = |first: &str, second: &str, unit: u32| {
        format!(
            r#"(kicad_sch (version 20250114) (uuid "aaaaaaaa-0000-4000-8000-000000000000")
            (lib_symbols (symbol "L:Two" (property "Reference" "U") (property "Value" "Two")
              (symbol "Two_1_1" {}) (symbol "Two_2_1" {})))
            (symbol (lib_id "L:Two") (at 50.8 50.8 0) (unit {unit}) (property "Reference" "U1") (property "Value" "Two") (pin "1" (alternate "ALT"))))"#,
            pin(first),
            pin(second)
        )
    };
    let (output, passive) = (r#"(alternate "ALT" output line)"#, r#"(alternate "ALT" passive line)"#);
    for (first, second, unit, expected, left_out) in [
        (output, "", 1, ("ALT", Output), false),
        // Unit 2 doesn't declare it, so KiCad keeps the pin's own function.
        (output, "", 2, ("I", Input), false),
        // The terminal holds unit 1's; unit 2's has another type.
        (output, passive, 1, ("ALT", Output), false),
        (output, passive, 2, ("I", Input), true),
        ("", output, 2, ("ALT", Output), false),
    ] {
        let imported = import(&text(first, second, unit), "Two").unwrap();
        let (name, kind) = function(&imported.project, "U1", "1");
        assert_eq!((name.as_str(), kind), expected, "{first} / {second}, unit {unit}");
        let reported = imported.report.notes().any(|(note, _)| note == "alternate function `ALT` chosen for U1 pin 1 left out");
        assert_eq!(reported, left_out, "{:?}", imported.report);
    }
}
