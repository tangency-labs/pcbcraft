use super::*;

fn at(x: i64, y: i64) -> Point {
    Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 }
}

/// Build an asymmetric board and a six-copy recipe with one quarter turn.
fn fixture() -> (Session, Value) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let board = s.project().unwrap().board_target().unwrap();
    let layers = s.project().unwrap().board_view(board).unwrap().layers();
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let silk = layers.iter().find(|l| l.purpose == LayerPurpose::Silkscreen && l.side == Some(Side::Front)).unwrap().id;
    let selected: Vec<_> = layers.iter().filter(|l| supports_gerber_layer(l)).map(|l| l.id).collect();
    for (layer, closed, points) in [(outline, true, vec![at(0, 0), at(10, 0), at(10, 5), at(0, 5)]), (silk, false, vec![at(2, 1), at(3, 1)])] {
        s.apply(crate::ADD_DRAWING, &json!({"layer":layer,"closed":closed,"points":points,"stroke_nm":100_000,"expected_revision":s.revision()}))
            .unwrap();
    }
    add_via(&mut s, at(2, 1));
    let config = json!({"board":board.board,"name":"Panel","file_stem":"panel","units":"mm","drill":true,"gerber_layers":selected,
        "origin":{"kind":"board_zero"},"panel":{"rows":2,"columns":3,"spacing_nm":1_000_000,"rotations":[0,90]}});
    (s, config)
}

fn add_via(s: &mut Session, point: Point) {
    s.apply(crate::ADD_VIA, &json!({"at":point,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
}

/// Compare placed geometry and drill counts before and after adding a via.
#[test]
fn repeated_recipe_rebuilds_profile_drills_and_copper_after_an_edit() {
    let (mut s, config) = fixture();
    let recipe = "11111111-1111-4111-8111-111111111111";
    s.apply(crate::SET_OUTPUT_RECIPE, &json!({"recipe":recipe,"expected_revision":s.revision(),"content":config})).unwrap();
    let params = json!({"recipe":recipe});
    let report = s.execute(EXPORT_FABRICATION, &params).unwrap();
    let fab = &report["fabrication"];
    assert_eq!(fab["panel_findings"], json!(["Minimum copy gap: 1000000 nm."]));
    assert_eq!(fab["outline"]["width_nm"], 32_000_000);
    assert_eq!(fab["outline"]["height_nm"], 16_000_000);
    assert_eq!(fab["outline"]["contours"].as_array().unwrap().len(), 6);
    let first = [at(2, -1), at(15, -2), at(24, -1), at(2, -12), at(13, -12), at(24, -12)];
    let second = [at(3, -2), at(14, -3), at(25, -2), at(3, -13), at(14, -13), at(25, -13)];
    for edited in [false, true] {
        if edited {
            add_via(&mut s, at(3, 2));
        }
        let outputs = s.export_fabrication(&params).unwrap();
        let hits: Vec<_> = file(&outputs, "-PTH.drl").lines().filter(|l| l.starts_with('X')).map(xnc_nm).collect();
        for suffix in ["-PTH.drl", "-Top.gbr", "-Mask_Top.gbr", "-Silkscreen_Top.gbr", "-Outline.gbr"] {
            let text = file(&outputs, suffix);
            for i in 1..=6 {
                assert_eq!(text.matches(&format!("Panel copy {i} origin ")).count(), 1);
            }
            assert!(text.contains("Panel copy 2 origin X16000000 Y0 nm clockwise 90 deg"));
        }
        let single = s.export_fabrication(&json!({})).unwrap();
        assert!(!file(&single, "-PTH.drl").contains("Panel copy"));
        assert_eq!(hits.len(), 6 * file(&single, "-PTH.drl").lines().filter(|l| l.starts_with('X')).count());
        for point in first.into_iter().chain(second.into_iter().filter(|_| edited)) {
            assert!(hits.contains(&point), "{hits:?} missing {point:?}");
            assert!(file(&outputs, "-Top.gbr").contains(&format!("X{}Y{}D03*", point.x_nm, point.y_nm)));
        }
        assert!(file(&outputs, "-Silkscreen_Top.gbr").contains("X15000000Y-2000000D02*\nX15000000Y-3000000D01*"));
        assert_eq!(file(&outputs, "-Outline.gbr").matches("D02*").count(), 6);
    }
}

/// Assembly advertises the same closed configuration as fabrication, minus the panel field.
#[test]
fn only_fabrication_and_recipe_schemas_offer_panels() {
    let assembly = crate::command(crate::EXPORT_ASSEMBLY).unwrap().to_json();
    let fabrication = crate::command(crate::EXPORT_FABRICATION).unwrap().to_json();
    let recipe = crate::command(crate::SET_OUTPUT_RECIPE).unwrap().to_json();
    let mut config = fabrication["params"]["properties"]["configuration"]["oneOf"][1].clone();
    assert_eq!(config, recipe["params"]["properties"]["content"]["oneOf"][1]);
    assert_eq!(config["additionalProperties"], false);
    assert!(config["properties"].as_object_mut().unwrap().remove("panel").is_some());
    assert_eq!(config, assembly["params"]["properties"]["configuration"]["oneOf"][1]);
}

/// Both inline and saved panel configurations must refuse assembly export.
#[test]
fn shared_configuration_cannot_silently_export_single_board_placement_for_a_panel() {
    let (mut s, config) = fixture();
    let recipe = "11111111-1111-4111-8111-111111111111";
    s.apply(crate::SET_OUTPUT_RECIPE, &json!({"recipe":recipe,"expected_revision":s.revision(),"content":config})).unwrap();
    for params in [json!({"configuration":config}), json!({"recipe":recipe})] {
        let error = s.execute(crate::EXPORT_ASSEMBLY, &params).unwrap_err();
        assert!(error.to_string().contains("Clear the panel"), "{error}");
    }
}

#[test]
fn panel_preview_limits_messages_without_truncating_pair_diagnostics() {
    use crate::board::panel::{Panel, PanelPreview};
    let (s, _) = fixture();
    let project = s.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let mut panel = Panel { rows: 1, columns: 256, spacing_nm: -10_000_000, ..Default::default() };
    let mut preview = PanelPreview::default();
    let messages = preview.messages(s.revision(), board, &panel);
    assert_eq!(messages.len(), 10);
    assert_eq!(messages[8], "32632 more panel findings");
    assert_eq!(messages[9], "Minimum copy gap: 0 nm.");
    assert_eq!(panel.findings(board).unwrap().len(), 32641);
    panel.columns = 2;
    panel.spacing_nm = 1_000_000;
    assert_eq!(preview.messages(s.revision(), board, &panel), ["Minimum copy gap: 1000000 nm."]);
}

#[test]
fn rotated_circular_profile_uses_arc_extrema_for_spacing_and_output() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    s.apply(
        crate::ADD_DRAWING,
        &json!({
            "layer":layer,"closed":true,"points":[at(0,5),at(10,5)],"expected_revision":s.revision(),
            "arcs":[{"edge":0,"center":at(5,5),"direction":"clockwise"},{"edge":1,"center":at(5,5),"direction":"clockwise"}]
        }),
    )
    .unwrap();
    let params = json!({"configuration":{"board":view(&s).target.board,"name":"Round","file_stem":"round","units":"mm",
        "gerber_layers":[layer],"drill":true,"origin":{"kind":"board_zero"},
        "panel":{"rows":1,"columns":2,"spacing_nm":1_000_000,"rotations":[0,90]}}});
    let report = s.execute(EXPORT_FABRICATION, &params).unwrap();
    let outline = &report["fabrication"]["outline"];
    assert_eq!(outline["width_nm"], 21_000_000);
    assert_eq!(outline["height_nm"], 10_000_000);
    assert_eq!(outline["arcs"]["1"][0]["center"], json!(at(16, -5)));
    let outputs = s.export_fabrication(&params).unwrap();
    let profile = file(&outputs, "-Outline.gbr");
    assert_eq!(profile.matches("G02*").count(), 4);
    assert!(profile.contains("X16000000Y0D02*\nG02*\nX16000000Y-10000000I0J-5000000D01*"));
}

#[test]
fn routing_gap_allows_equality_and_reserves_clearance_to_rails() {
    let (s, mut config) = fixture();
    config["panel"] = json!({"rows":1,"columns":2,"spacing_nm":1_000_000,"min_gap_nm":1_000_000,"rails_nm":[1000000,1000000,1000000,1000000]});
    let outputs = s.export_fabrication(&json!({"configuration":config})).unwrap();
    assert!(file(&outputs, "-PTH.drl").contains("X4.000000Y-3.000000"));
    config["panel"]["spacing_nm"] = json!(999_999);
    let error = s.export_fabrication(&json!({"configuration":config})).unwrap_err().to_string();
    assert!(error.contains("Copies 1 and 2 are closer than the required 1000000 nm gap"), "{error}");
    assert!(error.contains("Minimum copy gap: 999999 nm"), "{error}");
    config["panel"]["min_gap_nm"] = json!(-1);
    assert!(s.export_fabrication(&json!({"configuration":config})).is_err());
}

#[test]
fn opposite_quarter_turns_preserve_drill_registration() {
    let (s, mut config) = fixture();
    config["panel"] = json!({"rows":1,"columns":2,"spacing_nm":1_000_000,"rotations":[180,270]});
    let outputs = s.export_fabrication(&json!({"configuration":config})).unwrap();
    let hits: Vec<_> = file(&outputs, "-PTH.drl").lines().filter(|l| l.starts_with('X')).map(xnc_nm).collect();
    assert_eq!(hits, [at(8, -4), at(12, -8)]);
    config["panel"]["rotations"] = json!([45]);
    assert!(s.export_fabrication(&json!({"configuration":config})).is_err());
}

#[test]
fn rail_checks_use_the_written_tool_diameter_but_not_for_fiducials() {
    let (s, mut config) = fixture();
    let project = s.project().unwrap();
    let board = project.board_target().unwrap();
    let preview = |config: &Value| {
        let panel: crate::board::panel::Panel = serde_json::from_value(config["panel"].clone()).unwrap();
        panel.findings(project.board_view(board).unwrap()).unwrap()
    };
    config["panel"] = json!({"rows":1,"columns":1,"spacing_nm":0,"rails_nm":[4_000_000,0,0,0],
        "fiducials":[[6_000_000,3_499_700,1_000_500]],"tooling_holes":[[2_000_000,3_499_700,1_000_500]]});
    // Both authored circles fit by 50 nm, but the rounded drill extends 200 nm past the rail.
    let finding = "Feature at 2000000, 3499700 nm is not wholly on a rail.";
    assert_eq!(preview(&config), [finding]);
    let error = s.export_fabrication(&json!({"configuration":config})).unwrap_err().to_string();
    assert!(error.contains(finding), "{error}");

    config["panel"]["tooling_holes"][0][1] = json!(3_499_500);
    assert!(preview(&config).is_empty());
    let outputs = s.export_fabrication(&json!({"configuration":config})).unwrap();
    let drill = file(&outputs, "-NPTH.drl");
    assert!(drill.contains("T1C1.001\n"), "{drill}");
    assert!(drill.contains("X2.000000Y-3.499500\n"), "{drill}");
}

/// Registration features belong to the panel; overlaps belong to individual pairs.
#[test]
fn registration_features_are_not_repeated_and_overlaps_are_pairwise() {
    let (s, mut config) = fixture();
    config["panel"] = json!({"rows":1,"columns":3,"spacing_nm":1_000_000,"rails_nm":[4_000_000,1_000_000,1_000_000,1_000_000],
        "fiducials":[[2_000_000,2_000_000,1_000_000]],"tooling_holes":[[6_000_000,2_000_000,2_000_000]]});
    let outputs = s.export_fabrication(&json!({"configuration":config})).unwrap();
    for suffix in ["-Top.gbr", "-Mask_Top.gbr"] {
        assert_eq!(file(&outputs, suffix).matches("X2000000Y-2000000D03*").count(), 1);
    }
    assert_eq!(file(&outputs, "-Outline.gbr").matches("D02*").count(), 7);
    assert_eq!(file(&outputs, "-NPTH.drl").lines().filter(|l| l.starts_with('X')).map(xnc_nm).collect::<Vec<_>>(), [at(6, -2)]);
    config["panel"]["spacing_nm"] = json!(-8_000_000);
    let error = s.export_fabrication(&json!({"configuration":config})).unwrap_err().to_string();
    for pair in ["1 and 2", "1 and 3", "2 and 3"] {
        assert_eq!(error.matches(pair).count(), 1, "{error}");
    }
    config["panel"]["spacing_nm"] = json!(-11_000_000);
    assert!(s.export_fabrication(&json!({"configuration":config})).unwrap_err().to_string().contains("overlaps a rail"));
}

/// Blind and buried via layer-pair drill files replicate across panel copies alongside through drills.
#[test]
fn blind_and_buried_via_span_files_replicate_across_panel_copies() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "expected_revision": s.revision()})).unwrap();
    let board = s.project().unwrap().board_target().unwrap();
    let layers = s.project().unwrap().board_view(board).unwrap().layers();
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    s.apply(
        crate::ADD_DRAWING,
        &json!({
            "layer": outline,
            "closed": true,
            "points": [at(0, 0), at(10, 0), at(10, 5), at(0, 5)],
            "stroke_nm": 100_000,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let stack = crate::board::track::copper_stack(s.project().unwrap());
    for (pt, span) in [(at(2, 1), None), (at(4, 1), Some([0, 1])), (at(6, 1), Some([1, 2]))] {
        let mut params = json!({"at": pt, "via_diameter_nm": 600_000, "via_drill_nm": 300_000, "expected_revision": s.revision()});
        if let Some([start, end]) = span {
            params["span"] = json!({"start": stack[start], "end": stack[end]});
        }
        s.apply(crate::ADD_VIA, &params).unwrap();
    }
    let config = json!({
        "board": board.board,
        "name": "SpanPanel",
        "file_stem": "span-panel",
        "units": "mm",
        "drill": true,
        "gerber_layers": [outline],
        "origin": {"kind": "board_zero"},
        "panel": {"rows": 1, "columns": 2, "spacing_nm": 1_000_000, "rotations": [0, 90]},
    });
    let params = json!({"configuration": config});
    let report = s.execute(EXPORT_FABRICATION, &params).unwrap();
    let census = &report["fabrication"]["drill_census"];
    assert_eq!(census["matched"], json!(true), "{census}");
    assert_eq!(census["board_plated_total"], json!(6));
    assert_eq!(census["file_plated_total"], json!(6));
    let outputs = s.export_fabrication(&params).unwrap();
    for (suffix, expected) in [
        ("-PTH.drl", [at(2, -1), at(15, -2)]),
        ("-PTH-L1-L2.drl", [at(4, -1), at(15, -4)]),
        ("-PTH-L2-L3.drl", [at(6, -1), at(15, -6)]),
    ] {
        let text = file(&outputs, suffix);
        assert!(text.contains("Panel copy 1 origin "), "{text}");
        assert!(text.contains("Panel copy 2 origin X16000000 Y0 nm clockwise 90 deg"), "{text}");
        let hits: Vec<_> = text.lines().filter(|l| l.starts_with('X')).map(xnc_nm).collect();
        assert_eq!(hits, expected, "{suffix}: {hits:?}");
    }
}
