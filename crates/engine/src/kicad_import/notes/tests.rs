use super::*;
use pcbcraft_kicad::Point as KPoint;

fn text(words: &str, x: i64, y: i64, degrees: i32, justify: Justify, vjustify: VJustify) -> Text {
    Text { text: words.into(), at: KPoint { x_nm: x, y_nm: y }, rotation_mdeg: degrees * 1000, size_nm: 2_000_000, justify, vjustify, hidden: false }
}

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// The notes with a sheet's whole room for them.
fn all_notes(texts: &[Text], boxes: &[TextBox], report: &mut Report) -> Vec<Note> {
    notes(texts, boxes, crate::sheet_text::MAX_TEXTS, report)
}

/// Each note's text, anchor, turn and alignment.
fn laid_out(notes: &[Note]) -> Vec<(&str, Point, u16, TextAlign)> {
    notes.iter().map(|n| (n.text.as_str(), n.at, n.rotation, n.align)).collect()
}

/// Where each note draws each of its lines, in order.
fn drawn_lines(notes: &[Note]) -> Vec<(&str, Point)> {
    notes.iter().flat_map(|n| n.lines()).map(|(at, line)| (line, at)).collect()
}

/// A multi-line text is one native note whose lines land where KiCad draws them (#897).
#[test]
fn a_multi_line_text_becomes_one_note_at_kicads_line_pitch() {
    let mut report = Report::default();
    let notes = all_notes(&[text("a\nb\nc", 50_000_000, 50_000_000, 0, Justify::Left, VJustify::Bottom)], &[], &mut report);
    // Bottom justified: the last line's foot sits on the anchor, the others 3.22 mm apart above.
    assert_eq!(laid_out(&notes), [("a\nb\nc", p(50_000_000, 42_560_000), 0, TextAlign::Start)]);
    assert_eq!(drawn_lines(&notes), [("a", p(50_000_000, 42_560_000)), ("b", p(50_000_000, 45_780_000)), ("c", p(50_000_000, 49_000_000))]);
    assert_eq!(notes[0].height_nm, 2_000_000);
    assert_eq!(report.notes().count(), 0, "{report:?}");
}

#[test]
fn top_and_centre_justification_apply_to_the_whole_block() {
    let mut report = Report::default();
    let top = all_notes(&[text("a\nb", 0, 0, 0, Justify::Right, VJustify::Top)], &[], &mut report);
    assert_eq!(laid_out(&top), [("a\nb", p(0, 1_000_000), 0, TextAlign::End)]);
    assert_eq!(drawn_lines(&top), [("a", p(0, 1_000_000)), ("b", p(0, 4_220_000))]);
    let centre = all_notes(&[text("a\nb", 0, 0, 0, Justify::Center, VJustify::Center)], &[], &mut report);
    assert_eq!(drawn_lines(&centre), [("a", p(0, -1_610_000)), ("b", p(0, 1_610_000))]);
}

/// A blank line inside the text stays in the note and keeps its space; blank lines before or
/// after the text keep theirs too, but aren't part of the note.
#[test]
fn a_blank_line_keeps_its_space_but_places_nothing() {
    let notes = all_notes(&[text("a\n\nc", 0, 0, 0, Justify::Left, VJustify::Top)], &[], &mut Report::default());
    assert_eq!(laid_out(&notes), [("a\n\nc", p(0, 1_000_000), 0, TextAlign::Start)]);
    assert_eq!(drawn_lines(&notes), [("a", p(0, 1_000_000)), ("c", p(0, 7_440_000))]);
    let padded = all_notes(&[text("\na\n\n", 0, 0, 0, Justify::Left, VJustify::Top)], &[], &mut Report::default());
    assert_eq!(laid_out(&padded), [("a", p(0, 4_220_000), 0, TextAlign::Start)]);
    assert!(all_notes(&[text("\n \n", 0, 0, 0, Justify::Left, VJustify::Top)], &[], &mut Report::default()).is_empty());
}

#[test]
fn turned_text_moves_across_its_own_lines() {
    let mut report = Report::default();
    // A quarter turn reads bottom to top; "down" across the text is +x.
    let up = all_notes(&[text("a\nb", 10_000_000, 10_000_000, 90, Justify::Left, VJustify::Bottom)], &[], &mut report);
    assert_eq!(laid_out(&up), [("a\nb", p(5_780_000, 10_000_000), 90, TextAlign::Start)]);
    assert_eq!(drawn_lines(&up), [("a", p(5_780_000, 10_000_000)), ("b", p(9_000_000, 10_000_000))]);
    // A half turn is drawn upright with both justifications swapped, as KiCad draws it.
    let half = all_notes(&[text("a", 0, 0, 180, Justify::Left, VJustify::Bottom)], &[], &mut report);
    assert_eq!(laid_out(&half), [("a", p(0, 1_000_000), 0, TextAlign::End)]);
    let three = all_notes(&[text("a", 0, 0, 270, Justify::Right, VJustify::Top)], &[], &mut report);
    assert_eq!(laid_out(&three), [("a", p(-1_000_000, 0), 90, TextAlign::Start)]);
}

#[test]
fn text_that_cannot_be_kept_is_reported() {
    let mut report = Report::default();
    let mut hidden = text("a", 0, 0, 0, Justify::Left, VJustify::Bottom);
    hidden.hidden = true;
    let slanted = text("b", 0, 0, 45, Justify::Left, VJustify::Bottom);
    let mut huge = text("c", 0, 0, 0, Justify::Left, VJustify::Center);
    huge.size_nm = 20_000_000;
    let notes = all_notes(&[hidden, slanted, huge], &[], &mut report);
    assert_eq!(laid_out(&notes), [("c", p(0, 0), 0, TextAlign::Start)]);
    assert_eq!(notes[0].height_nm, 10_000_000);
    let mut found: Vec<_> = report.notes().collect();
    found.sort();
    assert_eq!(
        found,
        [
            ("hidden sheet texts left out", 1),
            ("sheet texts outside 0.1–10 mm letter height resized", 1),
            ("sheet texts turned by other than a quarter turn left out", 1)
        ]
    );
}

#[test]
fn a_line_longer_than_a_note_wraps_at_spaces() {
    let lengths = |notes: &[Note]| drawn_lines(notes).iter().map(|(line, _)| line.len()).collect::<Vec<_>>();
    let long = format!("{} {}", "x".repeat(100), "y".repeat(100));
    let notes = all_notes(&[text(&long, 0, 0, 0, Justify::Left, VJustify::Top)], &[], &mut Report::default());
    assert_eq!((notes.len(), lengths(&notes)), (1, vec![100, 100]));
    let word = "z".repeat(300);
    let notes = all_notes(&[text(&word, 0, 0, 0, Justify::Left, VJustify::Top)], &[], &mut Report::default());
    assert_eq!((notes.len(), lengths(&notes)), (1, vec![128, 128, 44]));
}

fn text_box(words: &str, degrees: i32, size: (i64, i64), justify: Justify, vjustify: VJustify) -> TextBox {
    TextBox {
        text: text(words, 100_000_000, 100_000_000, degrees, justify, vjustify),
        size: KPoint { x_nm: size.0, y_nm: size.1 },
        margins_nm: [1_000_000, 2_000_000, 3_000_000, 4_000_000],
    }
}

#[test]
fn a_text_box_anchors_its_text_inside_its_margins() {
    let mut report = Report::default();
    let boxes = [
        text_box("a", 0, (20_000_000, 10_000_000), Justify::Left, VJustify::Top),
        text_box("b", 0, (20_000_000, 10_000_000), Justify::Right, VJustify::Bottom),
        text_box("c", 0, (20_000_000, 10_000_000), Justify::Center, VJustify::Center),
        // A quarter-turned box reads bottom to top from its lower left corner. Its margins stay
        // on the box's own sides, as KiCad 10.0.6 draws it: the bottom one before the text, the
        // left one above it.
        text_box("d", 90, (10_000_000, 20_000_000), Justify::Left, VJustify::Top),
        text_box("e", 90, (10_000_000, 20_000_000), Justify::Center, VJustify::Center),
        // A hidden box isn't imported, so it isn't counted as one.
        TextBox {
            text: Text { hidden: true, ..text("f", 0, 0, 0, Justify::Left, VJustify::Top) },
            ..text_box("f", 0, (1, 1), Justify::Left, VJustify::Top)
        },
    ];
    let notes = all_notes(&[], &boxes, &mut report);
    assert_eq!(
        laid_out(&notes),
        [
            ("a", p(101_000_000, 103_000_000), 0, TextAlign::Start),
            ("b", p(117_000_000, 105_000_000), 0, TextAlign::End),
            // Centred text sits on the box's centre, whatever the margins.
            ("c", p(110_000_000, 105_000_000), 0, TextAlign::Middle),
            ("d", p(102_000_000, 116_000_000), 90, TextAlign::Start),
            ("e", p(105_000_000, 110_000_000), 90, TextAlign::Middle),
        ]
    );
    let mut found: Vec<_> = report.notes().collect();
    found.sort();
    assert_eq!(found, [("hidden sheet texts left out", 1), ("text boxes imported as text notes without their border", 5)]);
}

#[test]
fn a_text_box_wraps_its_text_to_its_width() {
    let words = "one two three four five six seven eight nine ten";
    let narrow = [text_box(words, 0, (25_000_000, 40_000_000), Justify::Left, VJustify::Top)];
    let notes = all_notes(&[], &narrow, &mut Report::default());
    let lines = drawn_lines(&notes);
    assert!(notes.len() == 1 && lines.len() > 1, "{notes:?}");
    assert_eq!(notes[0].text.replace('\n', " "), words);
    assert!(lines.iter().all(|(line, _)| width(line, notes[0].height_nm) <= 21_000_000), "{notes:?}");
}

const NOTES: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/notes-kicad10.kicad_sch"));

#[test]
fn the_notes_fixture_keeps_its_texts_and_text_box_and_reports_its_drawings() {
    use crate::persistence::{decode_documents, encode_documents};
    let imported = super::super::import(NOTES, "Notes").unwrap();
    let texts: Vec<_> = imported.project.texts().iter().map(|t| (t.text.as_str(), t.rotation)).collect();
    assert_eq!(
        texts,
        [
            ("VOUT = 3.3 V x R2 / (R1 + R2) = 1.65 V\nI = 3.3 V / 20 kOhm = 165 uA", 0),
            ("DIVIDER", 0),
            ("R2 sets the gain", 90),
            ("Fit R1 and R2 at 0.1 %\nfor a 0.2 % VOUT error", 0),
        ]
    );
    let mut report: Vec<_> = imported.report.notes().collect();
    report.sort();
    assert_eq!(report, [("sheet circles, arcs and curves left out", 2), ("text boxes imported as text notes without their border", 1)]);
    // The dashed rectangle and the two-point polyline become drawings; the circle and arc don't.
    let styles: Vec<_> = imported.project.graphics().iter().map(|g| g.style).collect();
    assert_eq!(styles, [crate::sheet_graphics::LineStyle::Dashed, crate::sheet_graphics::LineStyle::Solid]);
    let saved = encode_documents(imported.project).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    // Its multi-line notes beside drawings take the drawing format, which carries both.
    let sheet = saved.iter().find(|(path, _)| path.starts_with("sheets/")).map(|(_, bytes)| String::from_utf8(bytes.clone()).unwrap()).unwrap();
    assert!(sheet.contains("\"format\": \"pcbcraft-sheet/13\"") && sheet.contains(r"\n"), "{sheet}");
}

#[test]
fn a_quarter_turned_text_box_wraps_between_its_top_and_bottom_margins() {
    // 20 mm tall, 4 mm bottom and 2 mm top margin: 14 mm to wrap in.
    let words = "one two three four five six seven eight nine ten";
    let tall = [text_box(words, 90, (10_000_000, 20_000_000), Justify::Left, VJustify::Top)];
    let notes = all_notes(&[], &tall, &mut Report::default());
    assert!(drawn_lines(&notes).iter().all(|(line, _)| width(line, notes[0].height_nm) <= 14_000_000), "{notes:?}");
}

#[test]
fn a_line_that_fits_keeps_its_spaces() {
    let notes = all_notes(&[text("VIN    VOUT\n  indented ", 0, 0, 0, Justify::Left, VJustify::Top)], &[], &mut Report::default());
    assert_eq!(notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["VIN    VOUT\n  indented "]);
}

#[test]
fn only_placeable_notes_use_the_sheets_room_and_the_rest_are_counted() {
    let mut report = Report::default();
    // The first text lies past the schematic area; three placeable texts follow, room for two.
    let outside = text("far", 2_000_000_000, 0, 0, Justify::Left, VJustify::Top);
    let texts = ["a\nb\nc", "d", "e\nf"].map(|words| text(words, 0, 0, 0, Justify::Left, VJustify::Top));
    let all: Vec<Text> = std::iter::once(outside).chain(texts).collect();
    let notes = notes(&all, &[], 2, &mut report);
    assert_eq!(notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["a\nb\nc", "d"]);
    let mut found: Vec<_> = report.notes().collect();
    found.sort();
    assert_eq!(found, [("sheet text lines outside the schematic area left out", 1), ("sheet text lines past a sheet's 256 text notes left out", 2),]);
}

/// A text with more lines than a note holds, or one whose later lines reach past the schematic
/// area, becomes one note per line at the same places, and only lines that don't fit are left out.
#[test]
fn a_text_that_one_note_cannot_hold_is_split_into_lines() {
    let mut report = Report::default();
    let many = (0..crate::sheet_text::MAX_LINES + 1).map(|i| format!("L{i}")).collect::<Vec<_>>().join("\n");
    let notes = all_notes(&[text(&many, 0, 0, 0, Justify::Left, VJustify::Top)], &[], &mut report);
    assert_eq!(notes.len(), crate::sheet_text::MAX_LINES + 1);
    assert_eq!((notes[0].at, notes[1].at), (p(0, 1_000_000), p(0, 1_000_000 + line_pitch_nm(2_000_000))));
    assert_eq!(report.notes().collect::<Vec<_>>(), [("multi-line sheet texts split into one text note per line", 1)]);

    let mut report = Report::default();
    // 10 mm letters near the bottom edge: the first line fits, the second reaches past it.
    let mut edge = text("kept\nlost", 0, 980_000_000, 0, Justify::Left, VJustify::Top);
    edge.size_nm = 10_000_000;
    let notes = all_notes(&[edge], &[], &mut report);
    assert_eq!(laid_out(&notes), [("kept", p(0, 985_000_000), 0, TextAlign::Start)]);
    let mut found: Vec<_> = report.notes().collect();
    found.sort();
    assert_eq!(found, [("multi-line sheet texts split into one text note per line", 1), ("sheet text lines outside the schematic area left out", 1)]);
}

#[test]
fn lines_past_the_room_are_counted_without_being_laid_out() {
    let mut report = Report::default();
    let many = "x\n".repeat(100_000);
    let texts = [
        text("a", 0, 0, 0, Justify::Left, VJustify::Top),
        text("b", 0, 0, 0, Justify::Left, VJustify::Top),
        text(&many, 0, 0, 0, Justify::Left, VJustify::Top),
    ];
    // The first two texts fill the room, so the third one is only counted.
    let notes = notes(&texts, &[], 2, &mut report);
    assert_eq!(notes.len(), 2);
    assert!(report.notes().any(|n| n == ("sheet text lines past a sheet's 256 text notes left out", 100_000)), "{report:?}");
}

#[test]
fn a_text_box_with_a_negative_size_is_laid_out_from_its_top_left_corner() {
    // KiCad 10.0.6 draws a box at (100, 100) sized (-20, -10) from (80, 90) to (100, 100), with
    // each margin on its own side.
    let mut report = Report::default();
    let flipped = |words: &str, justify, vjustify| TextBox {
        size: KPoint { x_nm: -20_000_000, y_nm: -10_000_000 },
        ..text_box(words, 0, (0, 0), justify, vjustify)
    };
    let boxes = [flipped("a", Justify::Left, VJustify::Top), flipped("b", Justify::Right, VJustify::Bottom)];
    let notes = notes(&[], &boxes, crate::sheet_text::MAX_TEXTS, &mut report);
    assert_eq!(laid_out(&notes), [("a", p(81_000_000, 93_000_000), 0, TextAlign::Start), ("b", p(97_000_000, 95_000_000), 0, TextAlign::End)]);
    let words = "one two three four five six seven eight nine ten";
    let wrapped = all_notes(&[], &[flipped(words, Justify::Left, VJustify::Top)], &mut Report::default());
    let lines = drawn_lines(&wrapped);
    assert!(lines.len() > 1 && lines.iter().all(|(line, _)| width(line, wrapped[0].height_nm) <= 16_000_000), "{wrapped:?}");
}

/// The legacy and upgraded forms import identically with either LF or Windows CRLF text.
#[test]
fn a_legacy_corner_text_box_imports_as_kicad_upgrades_it() {
    // Keep the hand-written legacy fixture in its corner form. The recorded black-box
    // KiCad 10.0.6 upgrade uses these `at` and `size` forms.
    let legacy =
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/text-box-corners-kicad8.kicad_sch")).replace("\r\n", "\n");
    let upgraded = legacy
        .replace("(start 20 20)\n\t\t(end 50 30)", "(at 20 20 0)\n\t\t(size 30 10)")
        .replace("(start 50 60)\n\t\t(end 20 50)", "(at 50 60 0)\n\t\t(size -30 -10)");
    assert_ne!(legacy, upgraded);
    let texts = |source: &str| super::super::import(source, "Corners").unwrap().project.texts().to_vec();
    let imported = texts(&legacy);
    assert_eq!(imported.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["Corners in order", "Corners reversed"]);
    for source in [&legacy, &upgraded] {
        assert_eq!(imported, texts(source));
        assert_eq!(imported, texts(&source.replace('\n', "\r\n")));
    }
}
