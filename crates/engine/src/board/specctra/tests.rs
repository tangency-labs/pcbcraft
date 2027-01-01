//! Specctra DSN export of command-built boards, without fixture files.
use super::*;
use crate::{
    ADD_TRACKS, ASSIGN_FOOTPRINT, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM,
    board::{
        drc::tests::outline,
        geometry::Contour,
        padstack::LandGeometry,
        teardrop::{EDIT_TEARDROPS, Length, Parameters, Record},
        track::{SET_COPPER_LOCKED, tests::view},
        update::INITIALIZE_BASELINE,
    },
    nets::{Anchor, AnchorKind, ClassTarget},
};
use serde_json::json;

/// Apply one fixture edit through the ordinary revision-checked command path.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Two 0402 resistors placed on a two-layer board, their first terminals joined in net LINK,
/// with an accepted baseline and a closed outline from (-5, -5) mm to (25, 35) mm.
fn two_resistors() -> Session {
    resistors(false)
}

/// [`two_resistors`], with the second terminals joined in net SIG too when `second_net` is set.
fn resistors(second_net: bool) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..2 {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":index * 10_000_000,"y_nm":0}));
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    for (index, (_, component)) in symbols.iter().enumerate() {
        apply(
            &mut s,
            ASSIGN_FOOTPRINT,
            json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
        );
        apply(
            &mut s,
            PLACE_ASSIGNED_FOOTPRINT,
            json!({"component":format!("component-{component}"),"x_nm":index as i64 * 8_000_000,"y_nm":2_000_000}),
        );
    }
    apply(&mut s, CONNECT_PINS, json!({"from":{"symbol":symbols[0].0,"terminal":"1"},"to":{"symbol":symbols[1].0,"terminal":"1"}}));
    let project = s.project().unwrap();
    let at = project.terminal_position(project.symbols[0].terminals()[0]).unwrap();
    apply(&mut s, crate::net_labels::ADD, json!({"name":"LINK","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
    for index in 0..if second_net { 2 } else { 0 } {
        let project = s.project().unwrap();
        let at = project.terminal_position(project.symbols[index].terminals()[1]).unwrap();
        apply(&mut s, crate::net_labels::ADD, json!({"name":"SIG","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
    }
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut s, INITIALIZE_BASELINE, json!({}));
    outline(&mut s);
    s
}

/// Run the export through the shared command and return the reply's `specctra_dsn` object.
fn export(session: &mut Session) -> Value {
    session.execute(EXPORT_SPECCTRA_DSN, &json!({})).unwrap()["specctra_dsn"].clone()
}

/// The written file text.
fn text(report: &Value) -> String {
    report["files"][0]["contents"].as_str().unwrap().to_owned()
}

/// Placed footprint references in board order.
fn references(session: &Session) -> Vec<String> {
    view(session).footprints().map(|footprint| footprint.reference.to_string()).collect()
}

/// The two-footprint board gives every key section: header, layers in stack order, the outline
/// as a Y-up boundary, the default via and rules, one shared image placed twice, its rounded
/// pads as polygon padstacks, the LINK net, and an empty wiring section. An unlocked track is
/// reported rather than silently left out, and the command edits nothing.
#[test]
fn a_two_footprint_board_writes_every_key_section() {
    let mut s = two_resistors();
    let front = view(&s).setup().unwrap().layers().iter().find(|layer| layer.name == "Top").unwrap().id;
    apply(
        &mut s,
        ADD_TRACKS,
        json!({"layer":front,"width_nm":200_000,"points":[{"x_nm":0,"y_nm":20_000_000},{"x_nm":10_000_000,"y_nm":20_000_000}]}),
    );
    let revision = s.revision();
    let before = s.inspect();
    let report = export(&mut s);
    assert_eq!(s.revision(), revision, "the export edits nothing");
    assert_eq!(s.inspect(), before, "the export edits nothing");
    let dsn = text(&report);
    let rules = view(&s).effective_rules().values;
    let [r1, r2] = <[String; 2]>::try_from(references(&s)).unwrap();

    assert!(report["files"][0]["name"].as_str().unwrap().ends_with(".dsn"));
    assert_eq!(report["resolution"], json!({"unit":"um","steps_per_unit":10}));
    assert_eq!(report["counts"]["components"], 2);
    assert_eq!(report["counts"]["images"], 1, "two identical placements share one image");
    assert_eq!(report["counts"]["layers"], 2);
    assert!(dsn.starts_with("(pcb "), "{dsn}");
    assert!(dsn.contains("  (parser\n    (string_quote \")\n    (space_in_quoted_tokens on)\n"), "{dsn}");
    assert!(dsn.contains("  (resolution um 10)\n  (unit um)\n"), "{dsn}");
    assert!(dsn.contains("    (layer Top (type signal) (property (index 0)))\n    (layer Bottom (type signal) (property (index 1)))\n"), "{dsn}");
    assert!(dsn.contains("    (boundary (path pcb 0 -5000 5000 25000 5000 25000 -35000 -5000 -35000 -5000 5000))\n"), "{dsn}");
    let via = format!("Via_{}_{}", um(rules.preferred_via_diameter_nm), um(rules.preferred_via_drill_nm));
    assert!(dsn.contains(&format!("    (via {via})\n")), "{dsn}");
    assert!(dsn.contains(&format!("    (rule (width {}) (clearance {}))\n", um(rules.preferred_track_width_nm), um(rules.clearance_nm))), "{dsn}");
    assert!(
        dsn.contains(&format!("    (component resistor-0402\n      (place {r1} 0 -2000 front 0)\n      (place {r2} 8000 -2000 front 0)\n    )\n")),
        "{dsn}"
    );
    // 0402 lands are 0.6 mm squares with 0.15 mm corners, outlined with zero aperture.
    assert!(
        dsn.contains("    (image resistor-0402\n      (pin RoundRect_600x600 \"1\" -525 0)\n      (pin RoundRect_600x600 \"2\" 525 0)\n    )\n"),
        "{dsn}"
    );
    let padstack = dsn.split("    (padstack RoundRect_600x600\n").nth(1).expect("the pad padstack is written");
    let shape = padstack.lines().next().unwrap();
    assert!(shape.starts_with("      (shape (polygon Top 0 "), "{shape}");
    for corner in ["-300 212.1", "300 212.1", "300 -212.1", "-300 -212.1"] {
        assert!(shape.contains(corner), "{shape} lacks {corner}");
    }
    assert!(!padstack.split("    )\n").next().unwrap().contains("Bottom"), "front-side SMD pads are on front copper only");
    assert!(
        dsn.contains(&format!(
            "    (padstack {via}\n      (shape (circle Top {d}))\n      (shape (circle Bottom {d}))\n      (attach off)\n    )\n",
            d = um(rules.preferred_via_diameter_nm)
        )),
        "{dsn}"
    );
    assert!(dsn.contains(&format!("    (net LINK (pins {r1}-1 {r2}-1))\n")), "{dsn}");
    assert!(dsn.ends_with("  (wiring)\n)\n"), "{dsn}");
    let track = report["findings"].as_array().unwrap().iter().find(|finding| finding["kind"] == "track").expect("the track is reported");
    assert_eq!(track["count"], 1);
}

/// The outline of a rounded or stroked pad covers all of its copper, apart from coordinate
/// rounding, and passes a round corner by at most 8.5 % of the radius.
#[test]
fn rounded_and_stroked_pads_are_outlined_around_their_copper() {
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    let rounded = |width_nm, height_nm, corner_radius_nm, rotation| LandGeometry {
        width_nm,
        height_nm,
        rotation,
        shape: PadShape::RoundedRectangle,
        corner_radius_nm,
    };
    let stroked = |points: &[Point], rotation| LandGeometry {
        width_nm: 1_000_000,
        height_nm: 1_000_000,
        rotation,
        shape: PadShape::Polygon { points: points.into(), stroke_nm: 200_000 },
        corner_radius_nm: 0,
    };
    let pads = [
        rounded(900_000, 950_000, 225_000, 0),
        rounded(900_000, 950_000, 225_000, 30),
        // The ends are round. Turned, their corner points round to different nanometres.
        rounded(1_600_000, 300_000, 150_000, 6),
        stroked(&[at(-300_000, 200_000), at(0, -400_000), at(300_000, 200_000)], 0),
        stroked(&[at(300_000, 200_000), at(0, -400_000), at(-300_000, 200_000)], 17),
        // The tips turn by so nearly 180 degrees that the angle alone does not give the direction.
        stroked(&[at(99_999_999, 99_999_998), at(0, 0), at(-100_000_000, -99_999_999)], 0),
        stroked(&[at(-100_000_000, -99_999_999), at(0, 0), at(99_999_999, 99_999_998)], 0),
        // A turn can round a one nanometre edge the wrong way, so that the corners are not convex.
        stroked(&[at(-269_530, -51_005), at(-260_231, -131_512), at(-260_232, -131_512), at(224_145, -32_167)], 0),
    ];
    for pad in pads {
        let land = pad.place(at(0, 0), &|point| point);
        let written = land_shape(&land, at(0, 0), "Top").unwrap();
        let numbers = written.strip_prefix("(polygon Top 0 ").and_then(|rest| rest.strip_suffix(')')).expect(&written);
        let numbers: Vec<f64> = numbers.split(' ').map(|number| number.parse().unwrap()).collect();
        let vertices: Vec<_> = numbers.chunks(2).map(|xy| grid([xy[0] * 1_000., -xy[1] * 1_000.])).collect();
        let (core, radius) = land.rounded_core();
        for vertex in &vertices {
            let past = -land.contour().boundary_margin_nm(*vertex);
            assert!(past <= 0.085 * radius + 100., "{vertex:?} is {past} nm past the copper of {pad:?}");
        }
        let outline = Contour::polygon(vertices.into(), 0);
        for (corner, degree) in core.iter().flat_map(|corner| (0..360).map(move |degree| (corner, f64::from(degree)))) {
            let (sin, cos) = degree.to_radians().sin_cos();
            let copper = grid([corner.x_nm as f64 + radius * cos, corner.y_nm as f64 + radius * sin]);
            let covered = outline.boundary_margin_nm(copper);
            assert!(covered >= -100., "{copper:?} is {} nm outside {written} for {pad:?}", -covered);
        }
    }
}

/// Two corners a nanometre apart can meet when the pad turns, which leaves a stroked line.
#[test]
fn a_stroked_pad_whose_corners_meet_is_a_path() {
    let points = [(1, 0), (2, 0), (0, 1_000_000)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    let shape = PadShape::Polygon { points: points.into(), stroke_nm: 200_000 };
    let geometry = LandGeometry { width_nm: 1_200_000, height_nm: 1_200_000, rotation: 45, shape, corner_radius_nm: 0 };
    let origin = Point { x_nm: 0, y_nm: 0 };
    assert_eq!(land_shape(&geometry.place(origin, &|point| point), origin, "Top").unwrap(), "(path Top 200 0 0 707.1 -707.1)");
}

/// The same board gives the same bytes: twice in one session and again after reopening its
/// snapshot in a fresh session.
#[test]
fn the_same_board_gives_the_same_bytes() {
    let mut s = two_resistors();
    let first = export(&mut s);
    assert_eq!(export(&mut s), first);
    let mut reopened = Session::default();
    reopened.open_snapshot(s.snapshot().unwrap());
    assert_eq!(export(&mut reopened), first);
}

/// Coordinates are micrometres rounded half away from zero to 0.1 µm, with board Y (down)
/// negated: a placement below the origin has a negative Y, and a rotated footprint's pins keep
/// their board offset with Y negated.
#[test]
fn coordinates_flip_y_and_round_to_tenths_of_a_micrometre() {
    assert_eq!(um(0), "0");
    assert_eq!(um(49), "0");
    assert_eq!(um(-49), "0");
    assert_eq!(um(50), "0.1");
    assert_eq!(um(-50), "-0.1");
    assert_eq!(um(1_000), "1");
    assert_eq!(um(-1_250_050), "-1250.1");
    assert_eq!(um(123_456_789), "123456.8");
    assert_eq!(xy(Point { x_nm: 1_000_000, y_nm: 3_000_000 }, Point { x_nm: 0, y_nm: 0 }), "1000 -3000");

    let mut s = two_resistors();
    let footprint = view(&s).footprints().nth(1).unwrap().id;
    apply(&mut s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":12_345_650,"y_nm":5_000_000,"rotation":90,"side":"front"}));
    let before = s.snapshot().unwrap();
    let placed = before.boards().next().unwrap().footprints().nth(1).unwrap();
    let pad = placed.pads.iter().find(|pad| pad.number == "1").unwrap();
    let (dx, dy) = (pad.center.x_nm - placed.position.x_nm, pad.center.y_nm - placed.position.y_nm);
    assert_eq!(dx, 0, "a quarter turn puts the pads on the vertical axis");
    assert_ne!(dy, 0);
    let report = export(&mut s);
    let dsn = text(&report);
    assert!(dsn.contains(&format!("(place {} 12345.7 -5000 front 0)", placed.reference)), "{dsn}");
    assert!(dsn.contains(&format!(" \"1\" 0 {})\n", um(-dy))), "pin 1 keeps its board offset with Y negated: {dsn}");
    assert_eq!(report["counts"]["images"], 2, "the turned placement needs its own image");
}

/// Put the resistors' shared net in a new class named Power with these rules.
fn classify_link(s: &mut Session, rules: Value) {
    apply(s, crate::net_classes::CREATE, json!({"name":"Power","rules":rules}));
    let project = s.project().unwrap();
    let class = project.net_classes().definitions[0].id;
    let component = *project.components.keys().next().unwrap();
    let anchor = Anchor {
        kind: AnchorKind::Terminal,
        project: project.id,
        scope: project.net_scope(),
        occurrence: Uuid::nil(),
        object: component,
        terminal: "1".into(),
    };
    apply(s, crate::nets::SET_CLASSES, json!({"target":ClassTarget::Derived{anchor},"classes":[class]}));
}

/// Two vias of the same diameter with different drills stay two padstacks, so the class keeps its
/// own drill in the name although the written copper is the same.
#[test]
fn equal_diameters_with_different_drills_keep_separate_vias() {
    let mut s = two_resistors();
    let values = s.project().unwrap().boards().next().unwrap().effective_rules().values;
    let (diameter, drill) = (values.preferred_via_diameter_nm, values.preferred_via_drill_nm - 50_000);
    classify_link(
        &mut s,
        json!({"clearance_nm":500000,"min_track_width_nm":400000,"preferred_track_width_nm":500000,
        "min_via_diameter_nm":diameter,"preferred_via_diameter_nm":diameter,"preferred_via_drill_nm":drill,"min_annular_ring_nm":100000}),
    );
    let dsn = text(&export(&mut s));
    let names = [values.preferred_via_drill_nm, drill].map(|drill| format!("Via_{}_{}", um(diameter), um(drill)));
    assert!(dsn.contains(&format!("    (via {} {})\n", names[0], names[1])), "{dsn}");
    assert!(dsn.contains(&format!("(circuit (use_via {}))", names[1])), "{dsn}");
    for name in &names {
        assert_eq!(dsn.matches(&format!("    (padstack {name}\n      (shape (circle Top {}))\n", um(diameter))).count(), 1, "{dsn}");
    }
}

/// A net in a class with its own width, clearance and via is written in a `(class ...)` block
/// with those rules and a via padstack of the class's size, which the structure also lists.
#[test]
fn a_classed_net_gets_its_own_class_block_and_via() {
    let mut s = two_resistors();
    classify_link(
        &mut s,
        json!({"clearance_nm":500000,"min_track_width_nm":400000,"preferred_track_width_nm":500000,
        "min_via_diameter_nm":800000,"preferred_via_diameter_nm":900000,"preferred_via_drill_nm":400000,"min_annular_ring_nm":200000}),
    );

    let report = export(&mut s);
    let dsn = text(&report);
    assert!(dsn.contains("    (class Power LINK\n      (circuit (use_via Via_900_400))\n      (rule (width 500) (clearance 500))\n    )\n"), "{dsn}");
    assert!(
        dsn.contains("    (padstack Via_900_400\n      (shape (circle Top 900))\n      (shape (circle Bottom 900))\n      (attach off)\n    )\n"),
        "{dsn}"
    );
    let structure_vias = dsn.lines().find(|line| line.starts_with("    (via ")).unwrap();
    assert!(structure_vias.ends_with(" Via_900_400)"), "{structure_vias}");
    assert!(!dsn.contains("    (class default LINK"), "a classed net is not also in the default class: {dsn}");
}

/// Findings of one kind.
fn findings<'a>(report: &'a Value, kind: &str) -> Vec<&'a Value> {
    report["findings"].as_array().unwrap().iter().filter(|finding| finding["kind"] == kind).collect()
}

/// Two classes that write the same rules share one block named after both. A spacing rule that
/// differs between them is not written, so it does not split the block, and is reported with
/// its nets.
#[test]
fn classes_with_equal_written_rules_share_a_block() {
    let mut s = resistors(true);
    let edge = view(&s).effective_rules().values.edge_clearance_nm + 100_000;
    for (name, extra) in [("Alpha", None), ("Beta", Some(edge))] {
        let mut rules = json!({"preferred_track_width_nm":400_000,"clearance_nm":300_000});
        if let Some(edge) = extra {
            rules["edge_clearance_nm"] = json!(edge);
        }
        apply(&mut s, crate::net_classes::CREATE, json!({"name":name,"rules":rules}));
    }
    for (terminal, name) in [("1", "Alpha"), ("2", "Beta")] {
        let project = s.project().unwrap();
        let class = project.net_classes().definitions.iter().find(|class| class.name == name).unwrap().id;
        let anchor = Anchor {
            kind: AnchorKind::Terminal,
            project: project.id,
            scope: project.net_scope(),
            occurrence: Uuid::nil(),
            object: *project.components.keys().next().unwrap(),
            terminal: terminal.into(),
        };
        apply(&mut s, crate::nets::SET_CLASSES, json!({"target":ClassTarget::Derived{anchor},"classes":[class]}));
    }
    let report = export(&mut s);
    let dsn = text(&report);
    assert_eq!(report["counts"]["classes"], 1, "{dsn}");
    assert_eq!(dsn.matches("    (class ").count(), 1, "{dsn}");
    let block = dsn.lines().find(|line| line.starts_with("    (class ")).unwrap();
    assert!(block.starts_with("    (class Alpha+Beta ") && block.contains(" LINK") && block.contains(" SIG"), "{block}");
    let own: Vec<_> = findings(&report, "rule_left_out").into_iter().filter(|finding| finding.get("nets").is_some()).collect();
    assert_eq!(own.len(), 1);
    assert_eq!((&own[0]["rule"], &own[0]["value_nm"], &own[0]["nets"]), (&json!("edge_clearance_nm"), &json!(edge), &json!(["SIG"])));
}

/// Spacing rules the file has no place for are reported with their values, and change nothing
/// in the text.
#[test]
fn unwritten_spacing_rules_are_reported() {
    let mut s = two_resistors();
    let before = text(&export(&mut s));
    let board = s.project().unwrap().board_target().unwrap().board;
    let mut rules = view(&s).effective_rules().values;
    rules.edge_clearance_nm = 450_000;
    apply(
        &mut s,
        crate::board::rules::SET_RULES,
        json!({"board":board,"rules":rules,"hole_spacing":{"hole_to_hole_nm":250_000,"hole_to_copper_nm":200_000}}),
    );
    let report = export(&mut s);
    let reported: Vec<_> =
        findings(&report, "rule_left_out").into_iter().map(|finding| (finding["rule"].clone(), finding["value_nm"].clone())).collect();
    let expected = [("edge_clearance_nm", 450_000), ("hole_to_hole_nm", 250_000), ("hole_to_copper_nm", 200_000)];
    assert_eq!(reported, expected.map(|(rule, value)| (json!(rule), json!(value))));
    assert_eq!(text(&report), before);

    rules.edge_clearance_nm = 0;
    apply(&mut s, crate::board::rules::SET_RULES, json!({"board":board,"rules":rules}));
    assert!(findings(&export(&mut s), "rule_left_out").iter().all(|finding| finding["rule"] != "edge_clearance_nm"));
}

/// The copper bridge of a net tie belongs to no pad, so it is not in the padstacks and is
/// reported once for each placed footprint that has it.
#[test]
fn net_tie_copper_is_reported() {
    use crate::{
        board::{
            definition::USER_ARTWORK_FORMAT,
            pad_groups::Group,
            user_artwork::{Artwork, LayerRef, LocalSide},
        },
        library_graphics::{Fill, Geometry, Graphic},
    };
    use std::sync::Arc;
    let mut s = two_resistors();
    assert!(findings(&export(&mut s), "net_tie").is_empty());
    let mut project = s.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let key = board.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.to_owned();
    definition.net_ties = vec![Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::NetTie { id: "bridge".into() } },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: Point { x_nm: -500_000, y_nm: -100_000 }, max: Point { x_nm: 500_000, y_nm: 100_000 } },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    s.open_snapshot(project);
    let report = export(&mut s);
    let ties = findings(&report, "net_tie");
    assert_eq!(ties.len(), 1);
    assert_eq!(ties[0]["count"], 2, "both placements use the edited footprint");
}

/// Without a closed Board Outline there is no boundary to write, so the export is refused
/// and the project is unchanged.
#[test]
fn a_board_without_an_outline_is_refused() {
    let mut s = two_resistors();
    s.apply("edit.undo", &json!({})).unwrap();
    let revision = s.revision();
    let error = s.execute(EXPORT_SPECCTRA_DSN, &json!({})).unwrap_err();
    assert!(error.to_string().contains("closed Board Outline"), "{error}");
    assert_eq!(s.revision(), revision);
}

/// An outline with an arc edge is refused rather than written as a straight chord.
#[test]
fn a_curved_outline_is_refused() {
    let mut s = two_resistors();
    s.apply("edit.undo", &json!({})).unwrap();
    let board = s.project().unwrap().boards().next().unwrap();
    let layer = board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let p = |x_mm: i64, y_mm: i64| json!({"x_nm": x_mm * 1_000_000, "y_nm": y_mm * 1_000_000});
    let params = json!({"layer": layer, "points": [p(-5, -5), p(25, -5), p(25, 35), p(-5, 35)], "closed": true,
        "arcs": [{"edge": 1, "center": p(25, 15), "direction": "clockwise"}], "expected_revision": s.revision()});
    s.apply(crate::ADD_DRAWING, &params).unwrap();
    let error = s.execute(EXPORT_SPECCTRA_DSN, &json!({})).unwrap_err();
    assert!(error.to_string().contains("curved Board Outline"), "{error}");
}

/// Names become single tokens: bare when plain, quoted otherwise, never containing the string
/// quote, and unique within their namespace.
#[test]
fn names_are_quoted_and_unique() {
    assert_eq!(token("Top"), "Top");
    assert_eq!(token("F.Cu"), "F.Cu");
    assert_eq!(token("R1-2"), "R1-2");
    assert_eq!(token("1"), "\"1\"");
    assert_eq!(token("Inner 1"), "\"Inner 1\"");
    assert_eq!(token("+3V3"), "\"+3V3\"");
    assert_eq!(token(""), "\"\"");
    let mut names = Names::default();
    names.reserve(DEFAULT_CLASS);
    assert_eq!(names.allocate("default", "Class"), "default_2");
    assert_eq!(names.allocate("say \"hi\"", "Class"), "say 'hi'");
    assert_eq!(names.allocate("a\tb", "Class"), "a_b");
    assert_eq!(names.allocate("", "Class"), "Class");
    assert_eq!(names.allocate("Class", "Class"), "Class_2");
}

/// The `(wiring ...)` section's entries.
fn wiring(dsn: &str) -> Vec<&str> {
    dsn.split("  (wiring\n").nth(1).map_or_else(Vec::new, |section| section.lines().take_while(|line| *line != "  )").collect())
}

/// Route LINK from the first resistor's pad 1 to a via and back up to the second one's pad 1, and
/// add a loose track. Returns the board, the two LINK tracks, the via and the loose track.
fn routed_link(s: &mut Session) -> (Uuid, [Uuid; 2], Uuid, Uuid) {
    let board = view(s).target.board;
    let front = view(s).setup().unwrap().layers().iter().find(|layer| layer.name == "Top").unwrap().id;
    let pads: Vec<_> = view(s).footprints().map(|footprint| footprint.pads.iter().find(|pad| pad.number == "1").unwrap().center).collect();
    let (a, b) = (pads[0], pads[1]);
    let corner = Point { x_nm: a.x_nm, y_nm: a.y_nm + 6_000_000 };
    let mut route = |points: Vec<Point>| {
        let before: BTreeSet<_> = view(s).tracks().iter().map(|track| track.id).collect();
        apply(s, ADD_TRACKS, json!({"board":board,"layer":front,"width_nm":200_000,"points":points}));
        let added: Vec<_> = view(s).tracks().iter().map(|track| track.id).filter(|id| !before.contains(id)).collect();
        let [added] = added[..] else { panic!("one track") };
        added
    };
    let link = [route(vec![a, corner]), route(vec![corner, b])];
    let loose = route(vec![Point { x_nm: 0, y_nm: 20_000_000 }, Point { x_nm: 10_000_000, y_nm: 20_000_000 }]);
    apply(s, crate::ADD_VIA, json!({"board":board,"at":corner,"via_diameter_nm":700_000,"via_drill_nm":350_000}));
    (board, link, view(s).vias()[0].id, loose)
}

/// Locked tracks and vias on an exported net are fixed wiring with that net; the via gets a
/// padstack of its own size that the router is not offered for new vias. Unlocked copper stays
/// out, and a locked track on no net is reported.
#[test]
fn locked_copper_is_written_as_fixed_wiring() {
    let mut s = two_resistors();
    let (board, link, via, loose) = routed_link(&mut s);
    let unlocked = export(&mut s);
    assert!(text(&unlocked).ends_with("  (wiring)\n)\n"));
    assert_eq!((&findings(&unlocked, "track")[0]["count"], &findings(&unlocked, "via")[0]["count"]), (&json!(3), &json!(1)));
    assert!(findings(&unlocked, "locked_copper").is_empty());

    apply(&mut s, SET_COPPER_LOCKED, json!({"board":board,"tracks":[link[0], loose],"vias":[via],"locked":true}));
    let report = export(&mut s);
    let dsn = text(&report);
    let track = view(&s).tracks().iter().find(|track| track.id == link[0]).unwrap().clone();
    let origin = Point { x_nm: 0, y_nm: 0 };
    let at = xy(view(&s).vias()[0].at, origin);
    assert_eq!(
        wiring(&dsn),
        [
            format!("    (wire (path Top 200 {} {}) (net LINK) (type fix))", xy(track.start, origin), xy(track.end, origin)),
            format!("    (via Via_700_350 {at} (net LINK) (type fix))"),
        ],
        "{dsn}"
    );
    assert!(dsn.ends_with("(type fix))\n  )\n)\n"), "{dsn}");
    assert_eq!(dsn.matches("    (padstack Via_700_350\n      (shape (circle Top 700))\n      (shape (circle Bottom 700))\n").count(), 1, "{dsn}");
    let offered = dsn.lines().find(|line| line.starts_with("    (via Via_") && !line.contains("(net ")).unwrap();
    assert!(!offered.contains("Via_700_350"), "{offered}");
    assert_eq!((&report["counts"]["fixed_tracks"], &report["counts"]["fixed_vias"]), (&json!(1), &json!(1)));
    assert_eq!(findings(&report, "track")[0]["count"], 1, "the unlocked half of the route");
    assert!(findings(&report, "via").is_empty());
    assert_eq!(findings(&report, "locked_copper")[0]["count"], 1, "the loose track");

    let mut reopened = Session::default();
    reopened.open_snapshot(s.snapshot().unwrap());
    assert_eq!(export(&mut reopened), report);
}

/// A board with teardrops still exports. The nets of its locked copper cannot be resolved, so that
/// copper is reported.
#[test]
fn locked_copper_beside_teardrops_is_reported() {
    let mut s = two_resistors();
    let (board, link, via, _) = routed_link(&mut s);
    apply(&mut s, SET_COPPER_LOCKED, json!({"board":board,"tracks":[link[1]],"locked":true}));
    assert_eq!(export(&mut s)["counts"]["fixed_tracks"], 1);
    let parameters = Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 100, max_width_nm: None };
    let record = Record { id: Uuid::from_u128(201), via, track: link[0], parameters };
    s.execute(EDIT_TEARDROPS, &json!({"board":board,"expected_revision":s.revision(),"edits":{"add":[record],"remove":[]}})).unwrap();
    assert_eq!(view(&s).teardrops().len(), 1);
    let report = export(&mut s);
    assert!(text(&report).ends_with("  (wiring)\n)\n"));
    let locked = findings(&report, "locked_copper");
    assert_eq!((locked.len(), &locked[0]["count"]), (1, &json!(1)));
    assert!(locked[0]["message"].as_str().unwrap().contains("teardrop"), "{}", locked[0]);
}
