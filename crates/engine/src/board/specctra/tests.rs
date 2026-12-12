//! Specctra DSN export of command-built boards, without fixture files.
use super::*;
use crate::{
    ADD_TRACKS, ASSIGN_FOOTPRINT, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM,
    board::{drc::tests::outline, track::tests::view, update::INITIALIZE_BASELINE},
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
/// pads as polygon padstacks, the LINK net, and an empty wiring section. An existing track is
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
    // 0402 lands are 0.6 mm squares with 0.15 mm corners: a 0.3 mm core with a 0.3 mm aperture.
    assert!(
        dsn.contains("    (image resistor-0402\n      (pin RoundRect_600x600 \"1\" -525 0)\n      (pin RoundRect_600x600 \"2\" 525 0)\n    )\n"),
        "{dsn}"
    );
    let padstack = dsn.split("    (padstack RoundRect_600x600\n").nth(1).expect("the pad padstack is written");
    let shape = padstack.lines().next().unwrap();
    assert!(shape.starts_with("      (shape (polygon Top 300 "), "{shape}");
    for corner in ["-150 150", "150 150", "150 -150", "-150 -150"] {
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

/// A net in a class with its own width, clearance and via is written in a `(class ...)` block
/// with those rules and a via padstack of the class's size, which the structure also lists.
#[test]
fn a_classed_net_gets_its_own_class_block_and_via() {
    let mut s = two_resistors();
    apply(
        &mut s,
        crate::net_classes::CREATE,
        json!({"name":"Power","rules":{"clearance_nm":500000,"min_track_width_nm":400000,"preferred_track_width_nm":500000,
        "min_via_diameter_nm":800000,"preferred_via_diameter_nm":900000,"preferred_via_drill_nm":400000,"min_annular_ring_nm":200000}}),
    );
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
    apply(&mut s, crate::nets::SET_CLASSES, json!({"target":ClassTarget::Derived{anchor},"classes":[class]}));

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
