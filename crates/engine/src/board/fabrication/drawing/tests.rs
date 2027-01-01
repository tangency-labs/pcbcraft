use super::*;
use crate::{
    ADD_VIA,
    board::{
        drc::tests::outline,
        track::tests::{routed_fixture, view},
    },
    schematic_pdf::tests::{kids, objects, text_runs},
};
use std::collections::BTreeSet;

/// Every text of one page of the document, with its position.
fn texts(bytes: &[u8], page: usize) -> Vec<(String, [f64; 6])> {
    let objects = objects(bytes);
    text_runs(&objects, kids(&objects)[page])
}

/// The table texts of the first page that stand on the same line as `label`, from left to right.
fn line(bytes: &[u8], label: &str) -> Vec<String> {
    let mut texts = texts(bytes, 0);
    texts.retain(|(_, at)| at[4] >= PAPER[0] - MARGIN - TABLE_WIDTH);
    let y = texts.iter().find(|(text, _)| text == label).unwrap_or_else(|| panic!("{label} in {texts:?}")).1[5];
    let mut line: Vec<_> = texts.into_iter().filter(|(_, at)| (at[5] - y).abs() < 0.01).collect();
    line.sort_by(|(_, a), (_, b)| a[4].total_cmp(&b[4]));
    line.into_iter().map(|(text, _)| text).collect()
}

/// The closed contours of the board's outline.
fn contours(s: &Session) -> Vec<Contour> {
    view(s).profile_drawings().unwrap().iter().filter(|drawing| drawing.closed).map(|drawing| Contour::new(drawing).unwrap()).collect()
}

/// The routed two-layer fixture with an outline and two sizes of vias.
fn fixture() -> Session {
    let mut s = routed_fixture();
    outline(&mut s);
    for (x, drill) in [(2_000_000, 300_000), (4_000_000, 300_000), (6_000_000, 400_000)] {
        let revision = s.revision();
        s.apply(ADD_VIA, &json!({"at":{"x_nm":x,"y_nm":30_000_000},"via_diameter_nm":800_000,"via_drill_nm":drill,"expected_revision":revision}))
            .unwrap();
    }
    s
}

/// Each tool's row carries the size and count its drill file holds, and the totals add them up.
#[test]
fn the_drill_table_counts_what_the_drill_files_hold() {
    let s = fixture();
    let drawing = view(&s).fabrication_drawing().unwrap();
    assert!(drawing.name.ends_with("-Fabrication_Drawing.pdf"), "{}", drawing.name);
    let files = view(&s).fabrication_outputs().unwrap();
    let mut total = 0;
    for (suffix, name, plating) in [("-PTH.drl", "PTH", "Plated"), ("-NPTH.drl", "NPTH", "Non-plated")] {
        let Some(file) = files.iter().find(|file| file.name.ends_with(suffix)) else { continue };
        let (header, body) = file.contents.split_once('%').unwrap();
        for tool in header.lines().filter_map(|line| line.strip_prefix('T')) {
            let (number, size) = tool.split_once('C').unwrap();
            let hits = body.lines().skip_while(|line| *line != format!("T{number}")).skip(1).take_while(|line| line.starts_with('X')).count();
            total += hits;
            assert_eq!(line(&drawing.bytes, &format!("{name} T{number}")), [&format!("{name} T{number}"), size, plating, &hits.to_string(), "0"]);
        }
    }
    assert!(total >= 3);
    assert_eq!(line(&drawing.bytes, "Total"), ["Total", &total.to_string(), "0"]);
}

/// A changed hole size moves its holes to another row.
#[test]
fn a_changed_hole_size_updates_the_drawing() {
    let mut s = fixture();
    let before = view(&s).fabrication_drawing().unwrap();
    let revision = s.revision();
    s.apply(
        ADD_VIA,
        &json!({"at":{"x_nm":8_000_000,"y_nm":30_000_000},"via_diameter_nm":900_000,"via_drill_nm":450_000,"expected_revision":revision}),
    )
    .unwrap();
    let after = view(&s).fabrication_drawing().unwrap();
    assert_ne!(before.bytes, after.bytes);
    assert!(texts(&after.bytes, 0).iter().any(|(text, _)| text == "0.450"));
    assert!(!texts(&before.bytes, 0).iter().any(|(text, _)| text == "0.450"));
}

/// The stackup rows follow Board Setup, and what it leaves open says so.
#[test]
fn the_stackup_states_board_setup_and_marks_the_unknown() {
    let mut s = fixture();
    let open = view(&s).fabrication_drawing().unwrap();
    assert_eq!(line(&open.bytes, "Finished thickness"), ["Finished thickness", UNKNOWN]);
    assert_eq!(line(&open.bytes, "Copper layers"), ["Copper layers", "2"]);
    assert_eq!(line(&open.bytes, "Size"), ["Size", "30 × 40"]);

    let mut setup = serde_json::to_value(view(&s).setup().unwrap()).unwrap();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    setup["stackup"]["finished_thickness_tolerance_nm"] = json!(160_000);
    let strata = setup["stackup"]["strata"].as_array_mut().unwrap();
    strata[0]["thickness_nm"] = json!(35_000);
    strata[0]["thickness_basis"] = json!("minimum");
    strata[0]["base_copper"] = json!({"weight_milli_oz":500});
    strata[1]["material"] = json!("FR-4");
    strata[1]["thickness_nm"] = json!(1_500_000);
    strata[1]["thickness_tolerance_nm"] = json!(50_000);
    let revision = s.revision();
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":revision})).unwrap();
    let stated = view(&s).fabrication_drawing().unwrap();
    assert_eq!(line(&stated.bytes, "Finished thickness"), ["Finished thickness", "1.6 ±0.16"]);
    assert_eq!(line(&stated.bytes, "Dielectric"), ["Dielectric", "FR-4", "1.5", "±0.05"]);
    let board = view(&s);
    let names: Vec<_> =
        board.setup().unwrap().copper_stack().map(|copper| board.layers().into_iter().find(|layer| layer.id == copper.layer).unwrap().name).collect();
    assert_eq!(line(&stated.bytes, &names[0]), [names[0].as_str(), "Copper, foil 0.5 oz", "min. 0.035", UNKNOWN]);
    assert_eq!(line(&stated.bytes, &names[1])[1], "Copper");
}

/// For an aluminium and a copper base, the stackup table lists a `Thermal dielectric` row 0.1 mm
/// thick, then an `Aluminium base` or `Copper base` row 1.5 mm thick that names its material.
#[test]
fn metal_base_drawing_names_the_substrate_and_thermal_dielectric() {
    let s = fixture();
    for (metal, label) in [(BaseMetal::Aluminium, "Aluminium base"), (BaseMetal::Copper, "Copper base")] {
        let setup = view(&s).setup().unwrap().with_metal_base(metal).unwrap();
        let rows = stackup_table(Some(&setup)).rows;
        assert!(matches!(&rows[2][0], Cell::Text(text) if text == "Thermal dielectric"));
        assert!(matches!(&rows[2][2], Cell::Text(text) if text == "0.1"));
        assert!(matches!(&rows[3][0], Cell::Text(text) if text == label));
        assert!(matches!(&rows[3][1], Cell::Text(text) if text != UNKNOWN));
        assert!(matches!(&rows[3][2], Cell::Text(text) if text == "1.5"));
    }
}

/// A thickness without a tolerance says so, in the stackup and for the whole board. The solder mask has
/// no tolerance to state.
#[test]
fn a_missing_tolerance_is_marked() {
    assert_eq!(finished_thickness(Some(1_600_000), None), "1.6, tolerance not specified");
    assert_eq!(finished_thickness(None, Some(160_000)), UNKNOWN);
    let s = fixture();
    let rows = stackup_table(view(&s).setup()).rows;
    assert!(rows.len() > 3);
    for row in rows {
        assert!(matches!(&row[3], Cell::Text(text) if text == UNKNOWN));
    }
}

/// Plies are named with their count, and a construction without a material says so.
#[test]
fn plies_are_counted_and_unknown_materials_are_marked() {
    let s = fixture();
    let setup = view(&s).setup().unwrap();
    let ply = |style: &str| PrepregPly { glass_style: Some(style.into()), ..PrepregPly::new().unwrap() };
    let plies = Construction::Prepreg { plies: vec![ply("1080"), ply("1080"), ply("2116")] };
    assert_eq!(dielectric(setup, Some(&plies), None), "Prepreg: 2 × 1080 + 2116");
    let core = Construction::Core { material: None, glass_construction: None };
    assert_eq!(dielectric(setup, Some(&core), None), "Core: Not specified");
    assert_eq!(dielectric(setup, None, None), UNKNOWN);
}

/// Every tool gets a sign of its own, also past the drawn combinations.
#[test]
fn every_tool_has_its_own_symbol() {
    let symbols: Vec<_> = (0..40).map(|index| Symbol::new(index, &format!("PTH T{}", index + 1))).collect();
    let distinct: BTreeSet<_> = symbols.iter().map(|symbol| format!("{symbol:?}")).collect();
    assert_eq!(distinct.len(), symbols.len());
    assert_eq!(symbols[39], Symbol::Named("PTH T40".into()));
}

/// The printed scale is one a ruler can be held against, and the board fits at it.
#[test]
fn scales_are_usual_ones_that_fit() {
    for (fit, label) in [(40., "10:1"), (2.9, "2:1"), (1.7, "1.5:1"), (1., "1:1"), (0.9, "1:1.5"), (0.6, "1:2"), (0.3, "1:4")] {
        let (factor, ratio) = usual_scale(fit);
        assert_eq!(ratio, label);
        assert!(factor <= fit);
    }
}

/// Rows that do not fit beside the board continue on another page under the headings.
#[test]
fn long_tables_continue_on_more_pages() {
    let row = |index: i64| Tool {
        symbol: Symbol::new(index as usize, "T"),
        name: format!("PTH T{index}"),
        size: "0.300".into(),
        kind: "Plated".into(),
        diameter_nm: 300_000,
        openings: vec![[Point { x_nm: 0, y_nm: 0 }, Point { x_nm: index % 2, y_nm: 0 }]],
    };
    let tools: Vec<_> = (0..120).map(row).collect();
    let s = fixture();
    let (pages, bytes) = view(&s).draw_fabrication("Long", &contours(&s), &tools).unwrap();
    assert!(pages > 1);
    let printed: Vec<_> = (0..pages).flat_map(|page| texts(&bytes, page)).collect();
    for index in 0..120 {
        assert_eq!(printed.iter().filter(|(text, _)| *text == format!("PTH T{index}")).count(), 1, "{index}");
    }
    assert!(printed.iter().any(|(text, _)| text == "Drill table (continued)"));
    assert!(printed.iter().all(|(_, at)| at[5] >= MARGIN - TEXT), "inside the page");
    assert_eq!(printed.iter().filter(|(text, _)| text == "60").count(), 2, "holes and slots are totalled apart");
}

/// The command returns the same bytes each time and after reopening, edits nothing, and is
/// refused without an outline.
#[test]
fn the_command_repeats_itself_and_needs_an_outline() {
    let mut s = fixture();
    let revision = s.revision();
    let reply = s.execute(EXPORT_FABRICATION_DRAWING, &json!({})).unwrap();
    assert_eq!((&reply["pages"], s.revision()), (&json!(1), revision));
    let bytes = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(s.snapshot().unwrap());
    assert_eq!(bytes, view(&reopened).fabrication_drawing().unwrap().bytes);

    let Err(CommandError::Unavailable(message)) = view(&routed_fixture()).fabrication_drawing() else { panic!("an unoutlined board is refused") };
    assert!(message.contains("Board Outline"), "{message}");
}

/// No heading is broken inside a word, and the words for unknown values and plating stay on one line.
#[test]
fn table_words_are_not_broken() {
    let mut page = Page::new(PAPER);
    for table in [drill_table(&[]), stackup_table(None)] {
        assert!((table.columns.iter().map(|(_, share, _)| share).sum::<f64>() - 1.).abs() < 1e-9, "{}", table.title);
        for (heading, share, _) in &table.columns {
            let width = share * TABLE_WIDTH - 2. * PADDING[0];
            let unknown = matches!(*heading, "Material" | "Thickness" | "Tolerance").then_some(UNKNOWN);
            let plating = (*heading == "Plating").then_some("Non-plated");
            let foil = (*heading == "Material").then_some("Copper, foil 0.5 oz");
            assert_eq!(wrap(&mut page, heading, width).unwrap().join(" "), *heading);
            for text in [unknown, plating, foil].into_iter().flatten() {
                assert_eq!(wrap(&mut page, text, width).unwrap(), [text], "{heading}");
            }
        }
    }
}

/// An arc edge of the Board Outline is drawn as the curve and the overall size reaches its
/// furthest point, not the chord between its ends.
#[test]
fn arc_edges_of_the_outline_are_followed_and_measured() {
    let mut s = routed_fixture();
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    // The right edge bulges 20 mm outward around (25, 15) mm.
    let points = [p(-5_000_000, -5_000_000), p(25_000_000, -5_000_000), p(25_000_000, 35_000_000), p(-5_000_000, 35_000_000)];
    let arcs = [json!({"edge":1,"center":p(25_000_000, 15_000_000),"direction":"clockwise"})];
    let revision = s.revision();
    s.apply(crate::ADD_DRAWING, &json!({"layer":layer,"points":points,"arcs":arcs,"closed":true,"expected_revision":revision})).unwrap();
    let outline = contours(&s);
    assert_eq!(outline.len(), 1);
    assert!(outline[0].path.len() > 4 + 10, "the arc is followed");
    assert!(outline[0].path.iter().all(|point| point.x_nm <= 45_000_000));
    assert!(outline[0].extremes.contains(&Point { x_nm: 45_000_000, y_nm: 15_000_000 }));
    let drawing = view(&s).fabrication_drawing().unwrap();
    assert_eq!(line(&drawing.bytes, "Size"), ["Size", "50 × 40"]);
}

/// A stackup row taller than a whole column continues in the next one instead of running off
/// the page, and every ply is printed.
#[test]
fn a_row_taller_than_a_column_continues() {
    let mut s = fixture();
    let mut setup = serde_json::to_value(view(&s).setup().unwrap()).unwrap();
    let ply = |index: usize| PrepregPly {
        glass_style: Some(format!("Style {index:02} with a long descriptive label for the ply")),
        ..PrepregPly::new().unwrap()
    };
    let plies = Construction::Prepreg { plies: (0..32).map(ply).collect() };
    setup["stackup"]["strata"][1]["construction"] = serde_json::to_value(plies).unwrap();
    let revision = s.revision();
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":revision})).unwrap();
    let drawing = view(&s).fabrication_drawing().unwrap();
    assert!(drawing.pages > 1);
    let printed: Vec<_> = (0..drawing.pages).flat_map(|page| texts(&drawing.bytes, page)).collect();
    assert!(printed.iter().all(|(_, at)| at[5] >= MARGIN - TEXT), "inside the page");
    assert!(printed.iter().any(|(text, _)| text == "Stackup, top to bottom (continued)"));
    let words: BTreeSet<_> = printed.iter().flat_map(|(text, _)| text.split_whitespace()).collect();
    for index in 0..32 {
        assert!(words.contains(format!("{index:02}").as_str()), "ply {index} is printed");
    }
}

/// Blind and buried vias are drawn and listed under the tools of their own drill files, named by
/// the copper layers they join.
#[test]
fn blind_and_buried_vias_have_rows_of_their_own() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "expected_revision": s.revision()})).unwrap();
    outline(&mut s);
    let stack = crate::board::track::copper_stack(s.project().unwrap());
    for (index, span) in [None, Some([0, 1]), Some([1, 2])].into_iter().enumerate() {
        let mut params = json!({"at": {"x_nm": 2_000_000 * index as i64, "y_nm": 0}, "expected_revision": s.revision()});
        if let Some([start, end]) = span {
            params["span"] = json!({"start": stack[start], "end": stack[end]});
        }
        s.apply(ADD_VIA, &params).unwrap();
    }
    let drawing = view(&s).fabrication_drawing().unwrap();
    let size = |row: &[String]| row[1].clone();
    let through = line(&drawing.bytes, "PTH T1");
    assert_eq!(through[2..], ["Plated", "1", "0"], "{through:?}");
    // The tool column wraps a layer-pair tool's name before its number, `T1`.
    for (name, kind) in [("PTH L1-L2", "Blind"), ("PTH L2-L3", "Buried")] {
        let row = line(&drawing.bytes, name);
        assert_eq!(row, [name.to_owned(), size(&through), kind.to_owned(), "1".to_owned(), "0".to_owned()]);
    }
    assert_eq!(line(&drawing.bytes, "Total"), ["Total", "3", "0"]);
}
