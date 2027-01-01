use super::*;

/// The reader's refusal of `text`: its error, or else each record it refused, one per line.
fn refusal(text: &str) -> String {
    match read_board(text) {
        Err(error) => error.to_string(),
        Ok(board) => board.refused.join("\n"),
    }
}

/// Records the reader refuses don't stop it: every one is named, each by its own record, and
/// the records after them are still read (#1029).
#[test]
fn refused_records_are_all_named_and_reading_goes_on() {
    let board = read_board(
        r#"(kicad_pcb (version 20260206)
        (footprint "Own:Pin" (property "Reference" "J1") (layer "F.Cu") (at 0 0)
          (pad "1" thru_hole circle (at 0 0) (size 1 1) (layers "*.Cu")))
        (footprint "Own:Pin" (property "Reference" "J2") (layer "F.Cu") (at 5 0)
          (pad "1" smd circle (at 0 0) (size 1 1) (layers "F.Cu")))
        (via blind (at 3 4) (layers "F.Cu" "In1.Cu") (size 0.6) (drill 0.3))
        (segment (start 1 2) (end 3 4) (width 0.2) (layer "F.Cu"))
        (gr_text "Legend" (at 3 4) (layer "Edge.Cuts"))
        (gr_line (start 0 0) (end 10 0) (layer "Edge.Cuts")))"#,
    )
    .unwrap();
    assert_eq!(board.refused.len(), 3, "{:?}", board.refused);
    assert!(board.refused[0].contains("footprint J1, pad \"1\"") && board.refused[0].contains("drill"), "{:?}", board.refused);
    assert!(board.refused[1].contains("routing record 1") && board.refused[1].contains("blind"), "{:?}", board.refused);
    assert!(board.refused[2].contains("Edge.Cuts record 1") && board.refused[2].contains("unsupported outline geometry"), "{:?}", board.refused);
    assert_eq!(board.footprints.iter().map(|footprint| footprint.reference.as_str()).collect::<Vec<_>>(), ["J2"]);
    assert!(matches!(board.routes[..], [Route { index: 2, .. }]), "{:?}", board.routes);
    assert_eq!(board.edges.len(), 1);
}

/// A footprint record holding only drawings and text that can't be read is passed on as left
/// out, with its reference when it has one, for the importer to decide; one with copper is
/// refused (#1029).
#[test]
fn an_unreadable_drawings_only_footprint_is_left_out_for_the_importer() {
    let logo = r#"(footprint "Own:Logo" (layer "F.Cu") (at 1 2) (property "Reference" "")
          (fp_poly (pts (xy 0 0) (xy 1 0) (xy 0 1)) (stroke (width 0) (type solid)) (fill solid) (layer "F.SilkS")))"#;
    let board = read_board(&format!("(kicad_pcb (version 20260206) {logo})")).unwrap();
    assert!(board.refused.is_empty() && board.footprints.is_empty(), "{:?}", board.refused);
    assert_eq!(
        board.left_out_footprints,
        [LeftOutFootprint { record: 1, reference: None, board_only: false, reason: "footprint 1 has a missing or invalid reference".into() }]
    );
    // Without a position, a named one keeps its reference so the importer can find its owner.
    let named = logo.replace("(at 1 2) (property \"Reference\" \"\")", "(property \"Reference\" \"U1\")");
    let board = read_board(&format!("(kicad_pcb (version 20260206) {named})")).unwrap();
    assert_eq!(board.left_out_footprints.len(), 1, "{:?}", board.refused);
    assert_eq!(board.left_out_footprints[0].reference.as_deref(), Some("U1"));
    let copper = logo.replace("F.SilkS", "F.Cu");
    assert!(refusal(&format!("(kicad_pcb (version 20260206) {copper})")).contains("footprint 1 has a missing or invalid reference"));
}

/// Every bad pad of one footprint is named, not only the first, and the footprint stays out
/// (#1029).
#[test]
fn every_bad_pad_of_a_footprint_is_named() {
    let board = read_board(
        r#"(kicad_pcb (version 20260206)
        (footprint "Own:Pins" (property "Reference" "J1") (layer "F.Cu") (at 0 0)
          (pad "1" thru_hole circle (at 0 0) (size 1 1) (layers "*.Cu"))
          (pad "2" smd circle (at 2 0) (size 1 1) (layers "F.Cu"))
          (pad "3" thru_hole circle (at 4 0) (size 1 1) (layers "*.Cu"))))"#,
    )
    .unwrap();
    assert!(board.footprints.is_empty());
    assert_eq!(board.refused.len(), 2, "{:?}", board.refused);
    assert!(board.refused[0].contains("footprint J1, pad \"1\"") && board.refused[0].contains("drill"), "{:?}", board.refused);
    assert!(board.refused[1].contains("footprint J1, pad \"3\"") && board.refused[1].contains("drill"), "{:?}", board.refused);
}

/// Two bad pads with the same number are named apart, each by its record (#1029).
#[test]
fn bad_pads_with_the_same_number_are_named_apart() {
    let refused = refusal(
        r#"(kicad_pcb (version 20260206)
        (footprint "Own:Pins" (property "Reference" "J1") (layer "F.Cu") (at 0 0)
          (pad "1" thru_hole circle (at 0 0) (size 1 1) (layers "*.Cu"))
          (pad "1" thru_hole circle (at 2 0) (size 1 1) (layers "*.Cu"))))"#,
    );
    let lines: Vec<&str> = refused.lines().collect();
    assert_eq!(lines.len(), 2, "{refused}");
    assert!(lines[0].starts_with("footprint J1, pad \"1\" (record 1) has"), "{refused}");
    assert!(lines[1].starts_with("footprint J1, pad \"1\" (record 2) has"), "{refused}");
}

/// Pad refusals name a long footprint reference and pad number by their first 64 characters,
/// so many bad pads under a huge reference can't multiply it in memory (#1029).
#[test]
fn pad_refusals_cap_long_references_and_numbers() {
    let (reference, number) = ("R".repeat(100_000), "9".repeat(1_000));
    let pad = format!(r#"(pad "{number}" thru_hole circle (at 0 0) (size 1 1) (layers "*.Cu"))"#);
    let refused = refusal(&format!(
        r#"(kicad_pcb (version 20260206) (footprint "Own:Pins" (property "Reference" "{reference}") (layer "F.Cu") (at 0 0) {}))"#,
        pad.repeat(200)
    ));
    let lines: Vec<&str> = refused.lines().collect();
    assert_eq!(lines.len(), 200);
    let (short_reference, short_number) = ("R".repeat(64), "9".repeat(64));
    for line in lines {
        assert!(line.starts_with(&format!("footprint {short_reference}, pad \"{short_number}\" (record ")), "{line}");
        assert!(line.len() < 256, "{} bytes", line.len());
    }
}

/// Two footprints whose references share their first 64 characters keep separate pad
/// refusals, told apart by their footprint record (#1029).
#[test]
fn pad_refusals_of_footprints_with_one_long_prefix_stay_apart() {
    let prefix = "U".repeat(64);
    let footprint = |suffix: &str| {
        format!(
            r#"(footprint "Own:Pin" (property "Reference" "{prefix}{suffix}") (layer "F.Cu") (at 0 0) (pad "1" thru_hole circle (at 0 0) (size 1 1) (layers "*.Cu")))"#
        )
    };
    let refused = refusal(&format!("(kicad_pcb (version 20260206) {} {})", footprint("A"), footprint("B")));
    let lines: Vec<&str> = refused.lines().collect();
    assert_eq!(lines.len(), 2, "{refused}");
    assert!(lines[0].ends_with("(footprint record 1)") && lines[1].ends_with("(footprint record 2)"), "{refused}");
}

/// The footprint, pad and Edge.Cuts limits count refused records too, so a file of refused
/// records still stops at them (#1029).
#[test]
fn refused_records_count_against_the_size_limits() {
    let too_large = |records: String| matches!(read_board(&format!("(kicad_pcb (version 20260206) {records})")), Err(Error::TooLarge(_)));
    let bad =
        r#"(footprint "Own:Pin" (property "Reference" "J1") (layer "F.Cu") (at 0 0) (pad "1" thru_hole circle (at 0 0) (size 1 1) (layers "*.Cu")))"#;
    assert!(!too_large(bad.repeat(MAX_FOOTPRINTS)));
    assert!(too_large(bad.repeat(MAX_FOOTPRINTS + 1)));
    let edge = r#"(gr_text "Legend" (at 3 4) (layer "Edge.Cuts"))"#;
    assert!(!too_large(edge.repeat(512)));
    assert!(too_large(edge.repeat(513)));
    // Each footprint is blocked by its first pad; the pads read after it still count.
    let good = r#"(pad "2" smd circle (at 0 0) (size 1 1) (layers "F.Cu"))"#;
    let pads = MAX_PADS / 16;
    let blocked = format!(
        r#"(footprint "Own:Pins" (property "Reference" "J1") (layer "F.Cu") (at 0 0) (pad "1" thru_hole circle (at 0 0) (size 1 1) (layers "*.Cu")) {})"#,
        good.repeat(pads - 1)
    );
    assert!(!too_large(blocked.repeat(16)));
    assert!(too_large(blocked.repeat(17)));
}

/// A footprint keeps whether its source record held only drawings, judged before an
/// unsupported drawing is left out: a dashed copper line still counts as copper (#1029).
#[test]
fn drawings_only_is_judged_from_the_source_record() {
    let footprint = |layer: &str| {
        let text = format!(
            r#"(kicad_pcb (version 20260206) (footprint "Own:Logo" (property "Reference" "G1") (layer "F.Cu") (at 0 0)
              (fp_line (start 0 0) (end 1 0) (stroke (width 0.1) (type dash)) (layer "{layer}"))))"#
        );
        let board = read_board(&text).unwrap();
        assert!(board.footprints[0].artwork.is_empty(), "the dashed line is left out");
        board.footprints[0].drawings_only
    };
    assert!(!footprint("F.Cu"));
    assert!(!footprint("F.Mask"));
    assert!(footprint("F.SilkS"));
}

/// A routing record the reader refuses is counted apart from the others, so the importer knows
/// the board has routing even when none is left to convert (#1029).
#[test]
fn refused_routing_records_are_counted() {
    let board = read_board(
        r#"(kicad_pcb (version 20260206)
        (segment (start 1 2) (end 3 4) (layer "F.Cu"))
        (gr_line (start 0 0) (end 10 0) (layer "Edge.Cuts")))"#,
    )
    .unwrap();
    assert!(board.routes.is_empty());
    assert_eq!((board.refused.len(), board.refused_routes), (1, 1), "{:?}", board.refused);
}

#[test]
fn retains_rotated_back_placement_distinct_shield_slots_and_unnumbered_lands() {
    let text = r#"(kicad_pcb (version 20260206)
        (footprint "Own:Right-angle"
          (layer "B.Cu") (at 12.5 30 -50)
          (property "Reference" "J1") (path "/a/b") (uuid "board-instance")
          (pad "S1" thru_hole oval (at -1 2 50) (size 1 2.4)
            (drill oval 0.6 1.7 (offset 0.05 0)) (layers "*.Cu" "*.Mask")
            (uuid "first") (net "GND"))
          (pad "S1" thru_hole oval (at 1 2 50) (size 1 1.9)
            (drill oval 0.6 1.4) (layers "*.Cu" "*.Mask") (uuid "second") (net "GND"))
          (pad "" smd roundrect (at 0 2) (size 0.5 0.4) (layers "B.Cu" "B.Paste" "B.Mask") (roundrect_rratio 0.25))
          (pad "" np_thru_hole circle (at 0 3) (size 1 1) (drill 1) (layers "*.Cu" "*.Mask")))
        (segment (start 0 0) (end 1 1) (width 0.25) (layer "F.Cu") (net 0)))"#;
    let parsed = read_board(text).unwrap();
    assert_eq!(parsed.version, 20260206);
    let [footprint] = parsed.footprints.as_slice() else { panic!("expected one footprint") };
    assert_eq!(footprint.reference, "J1");
    assert_eq!(footprint.layer, "B.Cu");
    assert_eq!(footprint.at, Pose { position: Point { x_nm: 12_500_000, y_nm: 30_000_000 }, angle_mdeg: 310_000 });
    assert_eq!(footprint.schematic_path.as_deref(), Some("/a/b"));
    let [first, second, land, hole] = footprint.pads.as_slice() else { panic!("expected four pad records") };
    assert_eq!([first.number.as_str(), second.number.as_str()], ["S1", "S1"]);
    assert_ne!(first.uuid, second.uuid);
    assert_eq!(first.net, Some(PadNet::Name("GND".into())));
    assert_eq!(first.drill, Some(Drill { oval: true, size_nm: [600_000, 1_700_000], offset: Point { x_nm: 50_000, y_nm: 0 } }));
    assert_eq!(second.drill.unwrap().size_nm, [600_000, 1_400_000]);
    assert_eq!(land.number, "");
    assert_eq!(land.roundrect_ratio, Some(0.25));
    assert!(land.drill.is_none());
    assert_eq!(hole.kind, PadKind::NonPlated);
    assert_eq!(hole.drill.unwrap().size_nm, [1_000_000; 2]);
}

#[test]
fn reads_net_tie_and_jumper_records_without_merging_their_pad_sets() {
    let source = r#"(kicad_pcb (version 20260206)
        (footprint "Synthetic:Two bridges" (layer "F.Cu") (at 10 10) (property "Reference" "NT1")
          (net_tie_pad_groups "01, 02" "A B, S2, S\\,3" "orphan")
          (jumper_pad_groups ("P1" "P2") ("3" "4" "5"))
          (duplicate_pad_numbers_are_jumpers yes)
          (fp_rect (start -0.75 -0.2) (end 0.75 0.2) (stroke (width 0) (type default)) (fill yes) (layer "F.Cu"))
          (pad "01" smd rect (at -1 0) (size 1 1) (layers "F.Cu") (net "Analog"))
          (pad "02" smd rect (at 1 0) (size 1 1) (layers "F.Cu") (net "Digital"))))"#;
    let board = read_board(source).unwrap();
    let footprint = &board.footprints[0];
    assert_eq!(footprint.net_tie_pad_groups, [vec!["01", "02"], vec!["A B", "S2", "S,3"]]);
    assert_eq!(footprint.jumper_pad_groups, [vec!["P1", "P2"], vec!["3", "4", "5"]]);
    assert!(footprint.duplicate_pad_numbers_are_jumpers);
    assert!(footprint.artwork.iter().any(|artwork| artwork.layer == "F.Cu" && artwork.filled && artwork.stroke_nm == 0));
    assert!(board.notes.iter().any(|(note, count)| note.contains("NT1") && note.contains("group 3") && count == 1));
}

#[test]
fn footprint_reference_image_preserves_its_inline_data_and_local_pose() {
    let source = r#"(kicad_pcb (version 20260206)
           (footprint "Synthetic:Reference image" (layer "F.Cu") (at 10 10) (property "Reference" "I1")
             (image (at 1 2) (scale 1.5) (layer "F.Fab") (data "iVBORw0K" "Ggo="))
             (image (at 1 2) (scale 1) (layer "F.Fab") (data "a=b!"))))"#;
    let parsed = read_board(source).unwrap();
    let [image] = parsed.footprints[0].images.as_slice() else { panic!("expected the valid encoded record") };
    assert_eq!(image.position, Point { x_nm: 1_000_000, y_nm: 2_000_000 });
    assert_eq!(image.rotation_mdeg, 0);
    assert_eq!(image.layer, "F.Fab");
    assert_eq!(image.scale_ppm, 1_500_000);
    assert_eq!(image.data_base64, "iVBORw0KGgo=");
    assert!(parsed.notes.iter().any(|(note, count)| note.contains("I1") && note.contains("image 2") && count == 1));
}

#[test]
fn reads_legacy_reference_and_code_with_name() {
    let text = r#"(kicad_pcb (version 20221018)
      (footprint "Own:Marker" (layer "F.Cu") (at 1 2) (tstamp "old-id")
        (fp_text reference "TP1")
        (pad "01" smd circle (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask") (net 7 "7"))))"#;
    let board = read_board(text).unwrap();
    let footprint = &board.footprints[0];
    assert_eq!(footprint.reference, "TP1");
    assert_eq!(footprint.uuid.as_deref(), Some("old-id"));
    assert!(footprint.schematic_path.is_none());
    assert_eq!(footprint.pads[0].net, Some(PadNet::CodeAndName { code: 7, name: "7".into() }));
}

#[test]
fn refuses_missing_malformed_or_repeated_geometry_with_source_address() {
    for (pad, expected) in [
        ("(pad \"1\" thru_hole circle (at 0 0) (size 1 1) (layers \"*.Cu\"))", "drill"),
        ("(pad \"1\" thru_hole oval (at 0 0) (size 1 1) (layers \"*.Cu\") (drill oval 0.6))", "drill"),
        ("(pad \"1\" smd circle (at 0 0 NaN) (size 1 1) (layers \"F.Cu\"))", "position"),
        ("(pad \"1\" smd circle (at 0 0) (size 1 1) (size 2 2) (layers \"F.Cu\"))", "size"),
        ("(pad \"1\" smd circle (at 0 0) (size 1 1) (layers (unknown)))", "layers"),
    ] {
        let text = format!(r#"(kicad_pcb (version 1) (footprint "Own:Pin" (property "Reference" "J1") (layer "F.Cu") (at 0 0) {pad}))"#);
        let error = refusal(&text);
        assert!(error.contains("footprint J1, pad \"1\"") && error.contains(expected), "{error}");
    }
    assert_eq!(read_board("(kicad_sch (version 1))"), Err(Error::WrongFormat("a KiCad board")));
}

#[test]
fn retains_unlinked_footprints_even_with_placement_flags() {
    let source = r#"(kicad_pcb (version 20260206)
        (footprint (layer "F.Cu") (at 1 2) (property "Reference" "H1"))
        (footprint locked (layer "F.Cu") (at 3 4) (property "Reference" "H2"))
        (footprint "" (layer "B.Cu") (at 5 6) (property "Reference" "H3"))
        (footprint "locked" (layer "B.Cu") (at 7 8) (property "Reference" "H4")))"#;
    let board = read_board(source).unwrap();
    assert_eq!(board.footprints.iter().map(|fp| fp.library_id.as_deref()).collect::<Vec<_>>(), [None, None, None, Some("locked")]);
    assert_eq!(board.footprints[0].reference, "H1");
    assert_eq!(board.footprints[0].at.position, Point { x_nm: 1_000_000, y_nm: 2_000_000 });
}

/// Read manufacturing clearances while still reporting unrelated omitted artwork.
#[test]
fn reads_footprint_and_pad_clearances_and_retains_printed_reference() {
    let source = r#"(kicad_pcb (version 20260206)
        (setup (pad_to_mask_clearance 0) (pad_to_paste_clearance -0.05) (pad_to_paste_clearance_ratio -0.1))
        (footprint "Own:Marker" (layer "F.Cu") (at 1 2)
          (solder_mask_margin 0.2)
          (property "Reference" "TP1" (at 0 1 0) (layer "F.SilkS") (effects (font (size 1 1))))
          (property "Value" "marker")
          (pad "1" smd circle (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask")))
        (footprint "Own:Marker" (layer "F.Cu") (at 3 4)
          (property "Reference" "TP2")
          (pad "1" smd circle (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask") (solder_mask_margin 0.1))))"#;
    let board = read_board(source).unwrap();
    assert_eq!(board.footprints[0].reference, "TP1");
    assert_eq!(board.process_clearances, ProcessClearances { mask_nm: Some(0), paste_nm: Some(-50_000), paste_ratio: Some(-0.1) });
    assert_eq!(board.footprints[0].process_clearances.mask_nm, Some(200_000));
    assert_eq!(board.footprints[0].pads[0].process_clearances.mask_nm, None);
    assert_eq!(board.footprints[1].pads[0].process_clearances.mask_nm, Some(100_000));
    let reference = &board.footprints[0].fields[0];
    let Some(Artwork { layer, shape: ArtworkShape::Text(text), .. }) = &reference.artwork else {
        panic!("expected printed reference");
    };
    assert_eq!(layer, "F.SilkS");
    assert_eq!(text.at, Point { x_nm: 0, y_nm: 1_000_000 });
    assert!(reference.visible);
    assert!(board.notes.iter().next().is_none());
}

#[test]
fn reads_post_machining_and_reports_unrepresentable_artwork_independently() {
    for setting in ["(front_post_machining counterbore (size 1.4) (depth 0.3))", "(back_post_machining countersink (size 1.4) (angle 90))"] {
        let source = format!(
            r#"(kicad_pcb (version 20260206)
            (footprint "Own:Marker" (layer "F.Cu") (at 1 2) (property "Reference" "TP1")
              (fp_line (start 0 0) (end 0 1) (stroke (width 0.12) (type dash)) (layer "F.Fab"))
              (fp_line (start 0 0) (end 1 0) (stroke (width 0.12) (type solid)) (layer "F.Fab"))
              (pad "1" thru_hole circle (at 0 0) (size 1 1) (drill 0.5) (layers "*.Cu") {setting})))"#
        );
        let board = read_board(&source).unwrap();
        assert_eq!(board.footprints[0].artwork.len(), 1);
        assert_eq!(board.footprints[0].pads[0].drill.unwrap().size_nm, [500_000; 2]);
        assert_eq!(board.notes.iter().collect::<Vec<_>>(), [("footprint \"TP1\": artwork left out", 1)]);
    }
}

/// Empty properties, as KiCad writes for an unset datasheet or description, print nothing and
/// aren't reported as left-out artwork; a visible non-reference value on silkscreen still is.
#[test]
fn empty_footprint_properties_are_not_reported_as_left_out_artwork() {
    let source = r#"(kicad_pcb (version 20260206)
        (footprint "Own:Resistor" (layer "F.Cu") (at 1 2)
          (property "Reference" "R1" (at 0 -1 0) (layer "F.SilkS") (effects (font (size 1 1) (thickness 0.15))))
          (property "Datasheet" "" (at 0 0 90) (layer "F.Fab") (hide yes) (effects (font (size 1.27 1.27) (thickness 0.15))))
          (property "Description" " " (at 0 0 90) (layer "F.SilkS") (hide yes) (effects (font (size 1.27 1.27) (thickness 0.15))))
          (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask")))
        (footprint "Own:Resistor" (layer "F.Cu") (at 5 2)
          (property "Reference" "R2" (at 0 -1 0) (layer "F.SilkS") (effects (font (size 1 1) (thickness 0.15))))
          (property "Value" "10k" (at 0 1 0) (layer "F.SilkS") (effects (font (size 1 1) (thickness 0.15))))
          (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask"))))"#;
    let board = read_board(source).unwrap();
    assert!(board.footprints[0].artwork.is_empty());
    assert_eq!(board.notes.iter().collect::<Vec<_>>(), [("footprint \"R2\": artwork left out", 1)]);
}

/// Original two-layer example with a distinct back land, checked under KiCad's board upgrade.
#[test]
fn retains_opposite_face_padstack_and_rejects_an_unknown_override() {
    let source = r#"(kicad_pcb (version 20260206)
        (footprint "Original:Pad" (layer "F.Cu") (at 10 10) (property "Reference" "J1")
          (pad "1" thru_hole circle (at 0 0) (size 1.5 1.5) (drill 0.85) (layers "*.Cu" "*.Mask")
            (padstack (mode custom) (layer "B.Cu" (shape rect) (size 2.5 2.5))))))"#;
    let board = read_board(source).unwrap();
    let pad = &board.footprints[0].pads[0];
    assert_eq!(pad.shape, "circle");
    assert_eq!(pad.size_nm, [1_500_000; 2]);
    assert_eq!(pad.drill.unwrap().size_nm, [850_000; 2]);
    assert_eq!(
        pad.padstack,
        Some(PadStack {
            mode: "custom".into(),
            layers: vec![PadStackLand { layer: "B.Cu".into(), shape: "rect".into(), size_nm: [2_500_000; 2], roundrect_ratio: None }],
        })
    );
    let unknown = source.replace("(shape rect)", "(shape rect) (offset 0.1 0)");
    assert!(refusal(&unknown).contains("footprint J1, pad \"1\""));
}

#[test]
fn reports_castellation_while_retaining_pad_geometry() {
    let source = r#"(kicad_pcb (version 20260206)
        (footprint "Own:Module" (layer "F.Cu") (at 1 2) (property "Reference" "U1")
          (pad "1" thru_hole circle (at 0 0) (size 1 1) (drill 0.5) (layers "*.Cu") (property pad_prop_castellated))))"#;
    let board = read_board(source).unwrap();
    assert_eq!(board.footprints[0].pads[0].drill.unwrap().size_nm, [500_000; 2]);
    assert_eq!(board.notes.iter().collect::<Vec<_>>(), [("castellated pad designation left out", 1)]);
}

/// Retain both numeric and inline source net identities alongside copper geometry.
#[test]
fn reads_legacy_and_inline_route_nets() {
    let source = r#"(kicad_pcb (version 20260206)
        (net 7 "matched")
        (segment locked (start 1 2) (end 3 4) (width 0.2) (layer "F.Cu") (net 7) (tstamp E3D4C5B6))
        (arc (start 3 4) (mid 4 3) (end 5 4) (width 0.2) (layer "F.Cu") (net "7"))
        (via (at 5 4) (layers "F.Cu" "B.Cu") (size 0.6) (drill 0.3) (locked no) (net 7 "matched")))"#;
    let board = read_board(source).unwrap();
    assert_eq!(board.routes.len(), 3);
    assert_eq!(board.routes[0].uuid.as_deref(), Some("E3D4C5B6"));
    assert!(board.routes[0].locked);
    assert_eq!(board.routes[0].net, Some(PadNet::Code(7)));
    assert_eq!(board.routes[1].net, Some(PadNet::Name("7".into())));
    assert!(matches!(board.routes[1].geometry, RouteGeometry::Arc { mid: Point { x_nm: 4_000_000, y_nm: 3_000_000 }, .. }));
    assert!(!board.routes[2].locked);
    assert_eq!(board.routes[2].net, Some(PadNet::CodeAndName { code: 7, name: "matched".into() }));
    assert!(matches!(board.routes[2].geometry, RouteGeometry::Via { diameter_nm: 600_000, drill_nm: 300_000, .. }));
}

/// Incomplete or unsupported routing must retain its source address in the diagnostic.
#[test]
fn refuses_invalid_routing_at_its_record() {
    for field in ["backdrill", "tertiary_drill", "front_post_machining", "back_post_machining"] {
        let board = format!(
            r#"(kicad_pcb (version 20260206)
            (via (at 3 4) (layers "F.Cu" "B.Cu") (size 0.6) (drill 0.3) ({field})))"#
        );
        let error = refusal(&board);
        assert!(error.contains("routing record 1") && error.contains("post-machining"), "{error}");
    }
    for (record, cause) in [
        (r#"(segment (start 1 2) (end 3 4) (width 0.2) (width 0.3) (layer "F.Cu"))"#, "width"),
        (r#"(arc (start 1 2) (end 3 4) (width 0.2) (layer "F.Cu"))"#, "mid"),
        (r#"(via blind (at 3 4) (layers "F.Cu" "In1.Cu") (size 0.6) (drill 0.3))"#, "blind"),
        (r#"(via (at 3 4) (layers "F.Cu" "B.Cu") (size 0.6) (drill 0.3) (remove_unused_layers))"#, "per-layer"),
    ] {
        let error = refusal(&format!("(kicad_pcb (version 20260206) {record})"));
        assert!(error.contains("routing record 1") && error.contains(cause), "{error}");
    }
}

#[test]
fn omitted_silkscreen_styles_do_not_consume_supported_polygon_capacity() {
    let polygon = r#"(gr_poly (pts (xy 0 0) (xy 1 0) (xy 0 1))
        (stroke (width 0.1) (type solid)) (fill yes) (layer "F.SilkS"))"#;
    let full = polygon.repeat(512);
    let dashed = polygon.replace("type solid", "type dash");
    let board = read_board(&format!("(kicad_pcb (version 20260206) {full}{dashed})")).unwrap();
    assert_eq!(board.silk_polygons.len(), 512);
    assert!(board.notes.iter().any(|(note, count)| note.contains("unsupported source geometry or style") && count == 1));
    assert!(matches!(read_board(&format!("(kicad_pcb (version 20260206) {full}{polygon})")), Err(Error::TooLarge(_))));
}

/// Lines, arcs, rectangles and circles on the silkscreen keep their face, stroke and fill, and one
/// in an unsupported style is counted by kind (#2191).
#[test]
fn reads_board_silkscreen_shapes_and_counts_unsupported_ones() {
    let stroke = r#"(stroke (width 0.2) (type solid))"#;
    let source = format!(
        r#"(kicad_pcb (version 20260206)
        (gr_line (start 10 5) (end 10 7) {stroke} (layer "F.SilkS"))
        (gr_arc (start 0 0) (mid 1 -1) (end 2 0) {stroke} (layer "B.SilkS"))
        (gr_rect (start 0 0) (end 3 2) (stroke (width 0) (type solid)) (fill yes) (layer "F.SilkS"))
        (gr_circle (center 5 5) (end 6 5) (width 0.1) (layer "F.SilkS"))
        (gr_line (start 0 0) (end 1 0) (stroke (width 0.2) (type dash)) (layer "F.SilkS"))
        (gr_arc (start 0 0) (end 1 0) (angle 90) (width 0.1) (layer "F.SilkS"))
        (gr_rect (start 0 0) (end 3 2) (radius 0.5) {stroke} (layer "F.SilkS"))
        (gr_circle (center 5 5) (end 6 5) {stroke} (fill hatch) (layer "F.SilkS"))
        (gr_curve (pts (xy 0 0) (xy 1 1) (xy 2 1) (xy 3 0)) {stroke} (layer "F.SilkS"))
        (gr_line (start 0 0) (end 1 0) {stroke} (layer "Dwgs.User")))"#
    );
    let board = read_board(&source).unwrap();
    let shapes: Vec<_> = board.silk_shapes.iter().map(|shape| (shape.bottom, shape.filled, shape.stroke_nm)).collect();
    assert_eq!(shapes, [(false, false, Some(200_000)), (true, false, Some(200_000)), (false, true, None), (false, false, Some(100_000))]);
    assert!(matches!(
        board.silk_shapes.iter().map(|shape| &shape.edge).collect::<Vec<_>>()[..],
        [Edge::Line(..), Edge::Arc(..), Edge::Rectangle(..), Edge::Circle(..)]
    ));
    for kind in ["line", "arc", "rectangle", "circle"] {
        let note = format!("board silkscreen {kind} left out: unsupported source geometry or style");
        assert!(board.notes.iter().any(|(found, count)| found == note && count == 1), "{kind}");
    }
    assert!(board.notes.iter().any(|(note, count)| note == "other board silkscreen graphics left out" && count == 1));
}

/// Select board-level outline records and reject unsupported shapes even on otherwise valid boards.
#[test]
fn parses_edge_cuts_by_layer() {
    let board = r#"(kicad_pcb (version 20260206)
      (gr_line (start 0 0) (end 10 0) (layer "Edge.Cuts"))
      (gr_arc (start 10 0) (mid 11 1) (end 10 2) (layer "Edge.Cuts"))
      (gr_poly (pts (xy 0 0) (xy 3 2) (xy 1 5)) (layer "Edge.Cuts"))
      (gr_circle (center 2 2) (end 3 2) (layer "Edge.Cuts"))
      (gr_rect (start 2 2) (end 3 4) (layer "Edge.Cuts"))
      (gr_text "Legend" (at 3 4) (layer "F.SilkS")))"#;
    let parsed = read_board(board).unwrap();
    assert!(matches!(parsed.edges[..], [Edge::Line(..), Edge::Arc(..), Edge::Polygon(..), Edge::Circle(..), Edge::Rectangle(..)]));
    let wrong_shape = board.replace("F.SilkS", "Edge.Cuts");
    assert!(refusal(&wrong_shape).contains("unsupported outline geometry"));
    let footprint = r#"(kicad_pcb (version 20260206) (footprint "Original:Fixture"
      (layer "F.Cu") (at 2 2) (property "Reference" "J1")
      (fp_circle (center 0 0) (end 1 0) (layer "Edge.Cuts"))))"#;
    let local = read_board(footprint).unwrap();
    assert!(local.edges.is_empty());
    assert!(matches!(local.footprints[0].edges.as_slice(), [Edge::Circle(..)]));
    assert!(local.footprints[0].artwork.is_empty());
}

#[test]
fn preserves_markup_and_variables_in_silkscreen_text() {
    let source = r#"(kicad_pcb (version 20221018)
        (gr_text "~{RESET}" (at 5 5) (layer "F.SilkS") (effects (font (size 1 1))))
        (gr_text "x^{2}" (at 5 5) (layer "F.SilkS") (effects (font (size 1 1))))
        (gr_text "R_{1}" (at 5 5) (layer "F.SilkS") (effects (font (size 1 1))))
        (gr_text "${PROJECTNAME}" (at 5 5) (layer "F.SilkS") (effects (font (size 1 1)))))"#;
    let board = read_board(source).unwrap();
    assert_eq!(board.silk_text.iter().map(|text| text.content.as_str()).collect::<Vec<_>>(), ["~{RESET}", "x^{2}", "R_{1}", "${PROJECTNAME}"]);
    assert!(!board.notes.iter().any(|(note, _)| note.contains("markup") || note.contains("variable")));
}

#[test]
fn reads_custom_pad_ring_line_and_arc_without_collapsing_them_to_points() {
    let input = r#"(kicad_pcb (version 20260206)
        (footprint "Original:Compound" (layer "F.Cu") (at 0 0) (attr board_only) (property "Reference" "H1")
          (pad "1" smd custom (at 0 0) (size 0.5 0.5) (layers "F.Cu")
            (options (clearance outline) (anchor rect))
            (primitives
              (gr_circle (center 1 0) (end 2 0) (width 0.15) (fill no))
              (gr_line (start 0 0) (end 1 0) (width 0.2))
              (gr_arc (start 2 0) (mid 1 1) (end 0 0) (width 0.25))
              (gr_poly (pts (xy -1 -1) (xy 3 -1) (xy 3 2) (xy -1 2)) (width 0) (fill yes))))))"#;
    use super::custom::{Anchor, Clearance, Primitive, Shape};
    let board = super::read_board(input).unwrap();
    let custom = board.footprints[0].pads[0].custom.as_ref().unwrap();
    assert_eq!((custom.anchor, custom.clearance), (Anchor::Rectangle, Clearance::Outline));
    let [ring, line, arc, polygon] = custom.primitives.as_slice() else { panic!("missing compound primitives") };
    assert!(matches!(ring, Primitive { shape: Shape::Circle { .. }, stroke_nm: 150_000, filled: false }));
    assert!(matches!(line, Primitive { shape: Shape::Line { .. }, stroke_nm: 200_000, filled: false }));
    assert!(matches!(arc, Primitive { shape: Shape::Arc { .. }, stroke_nm: 250_000, filled: false }));
    assert!(matches!(polygon, Primitive { shape: Shape::Polygon(_), stroke_nm: 0, filled: true }));
    assert!(custom.polygon_land().is_none());
    assert!(custom.circle_land().is_none());
}

/// Filled silkscreen polygons, as image-converter logos draw them, keep their fill and zero
/// stroke and may exceed the 64-corner limit of other footprint polygons.
#[test]
fn reads_large_filled_footprint_silkscreen_polygons() {
    let corners = |count: usize| (0..count).map(|i| format!("(xy {i} {})", i % 2)).collect::<Vec<_>>().join(" ");
    let source = format!(
        r#"(kicad_pcb (version 20260206)
        (footprint "Logos:Logo" (layer "F.Cu") (at 1 2) (attr board_only) (property "Reference" "G1")
          (fp_poly (pts {}) (stroke (width 0) (type solid)) (fill solid) (layer "F.SilkS"))
          (fp_poly (pts {}) (stroke (width 0) (type solid)) (fill solid) (layer "B.SilkS"))
          (fp_poly (pts {}) (stroke (width 0) (type solid)) (fill solid) (layer "F.SilkS"))
          (fp_poly (pts {}) (stroke (width 0.1) (type solid)) (fill none) (layer "F.SilkS"))
          (fp_poly (pts {} (xy 0 0)) (stroke (width 0) (type solid)) (fill solid) (layer "F.SilkS"))))"#,
        corners(911),
        corners(2048),
        corners(2049),
        corners(65),
        corners(2048)
    );
    let board = read_board(&source).unwrap();
    let artwork = &board.footprints[0].artwork;
    let sizes: Vec<_> = artwork
        .iter()
        .map(|item| match &item.shape {
            ArtworkShape::Polygon(points) => (item.layer.as_str(), item.filled, item.stroke_nm, points.len()),
            other => panic!("expected a polygon, got {other:?}"),
        })
        .collect();
    // The last polygon repeats its first corner to close; only distinct corners count.
    assert_eq!(sizes, [("F.SilkS", true, 0, 911), ("B.SilkS", true, 0, 2048), ("F.SilkS", true, 0, 2048)]);
    assert_eq!(board.notes.iter().collect::<Vec<_>>(), [("footprint \"G1\": artwork left out", 2)]);
}

/// Pad openings drawn on the mask and paste layers keep plotted corner arcs; unfilled outlines
/// and other layers keep the 64-corner limit.
#[test]
fn reads_detailed_filled_process_polygons() {
    let corners = |count: usize| (0..count).map(|i| format!("(xy {i} {})", i % 2)).collect::<Vec<_>>().join(" ");
    let polygon = |count: usize, fill: &str, layer: &str| {
        format!(r#"(fp_poly (pts {}) (stroke (width 0.01) (type solid)) (fill {fill}) (layer "{layer}"))"#, corners(count))
    };
    let source = format!(
        r#"(kicad_pcb (version 20260206)
        (footprint "Original:Openings" (layer "F.Cu") (at 1 2) (attr board_only) (property "Reference" "U1") {} {} {} {} {}))"#,
        polygon(125, "yes", "F.Mask"),
        polygon(256, "yes", "B.Paste"),
        polygon(257, "yes", "F.Mask"),
        polygon(65, "no", "F.Mask"),
        polygon(65, "yes", "F.Cu"),
    );
    let board = read_board(&source).unwrap();
    let layers: Vec<_> = board.footprints[0].artwork.iter().map(|item| item.layer.as_str()).collect();
    assert_eq!(layers, ["F.Mask", "B.Paste"]);
    assert_eq!(board.notes.iter().collect::<Vec<_>>(), [("footprint \"U1\": artwork left out", 3)]);
}

#[test]
fn dielectric_sublayers_share_a_gap_but_validate_fields_separately() {
    let parse =
        |fields: &str| read_board(&format!(r#"(kicad_pcb (version 20260206) (setup (stackup (layer "dielectric 1" (type "prepreg") {fields}))))"#));
    let properties = r#"(material "Laminate") (epsilon_r 3.75) (loss_tangent 0.009)"#;
    let ply = format!("(thickness 0.125 locked) {properties}");
    let board = parse(&format!("{ply} addsublayer (thickness 0.0375) {properties}")).unwrap();
    assert_eq!(
        board.stackup.layers,
        [StackLayer::Dielectric {
            construction: Some("prepreg".into()),
            thickness_nm: Some(162_500),
            material: Some("Laminate".into()),
            dk_millionths: Some(3_750_000),
            df_millionths: Some(9_000),
        }]
    );
    for bad in [format!("{ply} {ply}"), format!("{ply} addsublayer {ply} (thickness 0.2)"), format!("{ply} addsublayer (thickness -1)")] {
        assert!(parse(&bad).unwrap_err().to_string().contains("invalid or repeated thickness"));
    }
    let varied = parse(&format!("{ply} addsublayer {}", ply.replace("0.009", "0.011"))).unwrap();
    assert!(
        matches!(&varied.stackup.layers[..], [StackLayer::Dielectric {material: Some(name), dk_millionths: Some(3_750_000), df_millionths: None, ..}] if name == "Laminate")
    );
    let mixed = parse(&format!("{ply} addsublayer (material Other) (thickness 0.1)")).unwrap();
    assert!(matches!(
        mixed.stackup.layers[..],
        [StackLayer::Dielectric { thickness_nm: Some(225_000), material: None, dk_millionths: None, df_millionths: None, .. }]
    ));
    let incomplete = parse(&format!("{ply} add_sublayer (material Other)")).unwrap();
    assert!(matches!(incomplete.stackup.layers[..], [StackLayer::Dielectric { thickness_nm: None, .. }]));
}

/// Unused copper removal is read with its pad, on when written without a value or with `yes`,
/// and leaves no general note.
#[test]
fn unused_copper_removal_is_read_with_its_pad() {
    for (settings, expected) in [
        ("", None),
        ("(remove_unused_layers no) (keep_end_layers no)", None),
        ("(remove_unused_layers yes) (keep_end_layers no)", Some((false, vec![]))),
        ("(remove_unused_layers) (keep_end_layers) (zone_layer_connections)", Some((true, vec![]))),
        ("(remove_unused_layer)", Some((false, vec![]))),
        (r#"(keep_end_layers yes) (zone_layer_connections "In1.Cu" "In2.Cu")"#, Some((true, vec!["In1.Cu", "In2.Cu"]))),
    ] {
        let board = read_board(&format!(
            r#"(kicad_pcb (version 20241229) (footprint "T:P" (layer "F.Cu") (at 0 0) (property "Reference" "J1")
                (pad "1" thru_hole circle (at 0 0) (size 2 2) (drill 1) (layers "*.Cu") {settings})))"#
        ))
        .unwrap();
        let expected = expected.map(|(keep_ends, layers)| UnusedLands { keep_ends, zone_layers: layers.into_iter().map(str::to_owned).collect() });
        assert_eq!(board.footprints[0].pads[0].unused_lands, expected, "{settings}");
        assert!(board.notes.iter().all(|(note, _)| !note.contains("manufacturing settings")), "{settings}");
    }
}
