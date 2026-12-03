use super::*;
use pcbcraft_kicad::Point as KPoint;

fn text(words: &str, x: i64, y: i64, degrees: i32, justify: Justify, vjustify: VJustify) -> Text {
    Text { text: words.into(), at: KPoint { x_nm: x, y_nm: y }, rotation_mdeg: degrees * 1000, size_nm: 2_000_000, justify, vjustify, hidden: false }
}

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Each note's text, anchor, turn and alignment.
fn laid_out(notes: &[Note]) -> Vec<(&str, Point, u16, TextAlign)> {
    notes.iter().map(|n| (n.text.as_str(), n.at, n.rotation, n.align)).collect()
}

#[test]
fn a_multi_line_text_becomes_one_note_per_line_at_kicads_line_pitch() {
    let mut report = Report::default();
    let notes = notes(&[text("a\nb\nc", 50_000_000, 50_000_000, 0, Justify::Left, VJustify::Bottom)], &[], &mut report);
    // Bottom justified: the last line's foot sits on the anchor, the others 3.22 mm apart above.
    assert_eq!(
        laid_out(&notes),
        [
            ("a", p(50_000_000, 42_560_000), 0, TextAlign::Start),
            ("b", p(50_000_000, 45_780_000), 0, TextAlign::Start),
            ("c", p(50_000_000, 49_000_000), 0, TextAlign::Start),
        ]
    );
    assert_eq!(notes[0].height_nm, 2_000_000);
    assert_eq!(report.notes().collect::<Vec<_>>(), [("multi-line sheet texts imported as one text note per line", 1)]);
}

#[test]
fn top_and_centre_justification_apply_to_the_whole_block() {
    let mut report = Report::default();
    let top = notes(&[text("a\nb", 0, 0, 0, Justify::Right, VJustify::Top)], &[], &mut report);
    assert_eq!(laid_out(&top), [("a", p(0, 1_000_000), 0, TextAlign::End), ("b", p(0, 4_220_000), 0, TextAlign::End)]);
    let centre = notes(&[text("a\nb", 0, 0, 0, Justify::Center, VJustify::Center)], &[], &mut report);
    assert_eq!(laid_out(&centre), [("a", p(0, -1_610_000), 0, TextAlign::Middle), ("b", p(0, 1_610_000), 0, TextAlign::Middle)]);
}

#[test]
fn a_blank_line_keeps_its_space_but_places_nothing() {
    let notes = notes(&[text("a\n\nc", 0, 0, 0, Justify::Left, VJustify::Top)], &[], &mut Report::default());
    assert_eq!(laid_out(&notes), [("a", p(0, 1_000_000), 0, TextAlign::Start), ("c", p(0, 7_440_000), 0, TextAlign::Start)]);
}

#[test]
fn turned_text_moves_across_its_own_lines() {
    let mut report = Report::default();
    // A quarter turn reads bottom to top; "down" across the text is +x.
    let up = notes(&[text("a\nb", 10_000_000, 10_000_000, 90, Justify::Left, VJustify::Bottom)], &[], &mut report);
    assert_eq!(laid_out(&up), [("a", p(5_780_000, 10_000_000), 90, TextAlign::Start), ("b", p(9_000_000, 10_000_000), 90, TextAlign::Start)]);
    // A half turn is drawn upright with both justifications swapped, as KiCad draws it.
    let half = notes(&[text("a", 0, 0, 180, Justify::Left, VJustify::Bottom)], &[], &mut report);
    assert_eq!(laid_out(&half), [("a", p(0, 1_000_000), 0, TextAlign::End)]);
    let three = notes(&[text("a", 0, 0, 270, Justify::Right, VJustify::Top)], &[], &mut report);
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
    let notes = notes(&[hidden, slanted, huge], &[], &mut report);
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
    let long = format!("{} {}", "x".repeat(100), "y".repeat(100));
    let notes = notes(&[text(&long, 0, 0, 0, Justify::Left, VJustify::Top)], &[], &mut Report::default());
    let lines: Vec<_> = notes.iter().map(|n| n.text.len()).collect();
    assert_eq!(lines, [100, 100]);
    let word = "z".repeat(300);
    let notes = super::notes(&[text(&word, 0, 0, 0, Justify::Left, VJustify::Top)], &[], &mut Report::default());
    assert_eq!(notes.iter().map(|n| n.text.len()).collect::<Vec<_>>(), [128, 128, 44]);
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
        // A quarter-turned box reads bottom to top from its lower left corner.
        text_box("d", 90, (10_000_000, 20_000_000), Justify::Left, VJustify::Top),
    ];
    let notes = notes(&[], &boxes, &mut report);
    assert_eq!(
        laid_out(&notes),
        [
            ("a", p(101_000_000, 103_000_000), 0, TextAlign::Start),
            ("b", p(117_000_000, 105_000_000), 0, TextAlign::End),
            ("c", p(109_000_000, 104_000_000), 0, TextAlign::Middle),
            ("d", p(103_000_000, 119_000_000), 90, TextAlign::Start),
        ]
    );
    assert_eq!(report.notes().collect::<Vec<_>>(), [("text boxes imported as text notes without their border", 4)]);
}

#[test]
fn a_text_box_wraps_its_text_to_its_width() {
    let words = "one two three four five six seven eight nine ten";
    let narrow = [text_box(words, 0, (25_000_000, 40_000_000), Justify::Left, VJustify::Top)];
    let notes = notes(&[], &narrow, &mut Report::default());
    assert!(notes.len() > 1, "{notes:?}");
    assert_eq!(notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join(" "), words);
    assert!(notes.iter().all(|n| width(&n.text, n.height_nm) <= 21_000_000), "{notes:?}");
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
            ("VOUT = 3.3 V x R2 / (R1 + R2) = 1.65 V", 0),
            ("I = 3.3 V / 20 kOhm = 165 uA", 0),
            ("DIVIDER", 0),
            ("R2 sets the gain", 90),
            ("Fit R1 and R2 at 0.1 %", 0),
            ("for a 0.2 % VOUT error", 0),
        ]
    );
    let mut report: Vec<_> = imported.report.notes().collect();
    report.sort();
    assert_eq!(
        report,
        [
            ("global label shapes left out", 1),
            ("multi-line sheet texts imported as one text note per line", 1),
            ("sheet drawings left out", 4),
            ("text boxes imported as text notes without their border", 1),
        ]
    );
    let saved = encode_documents(imported.project).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
}
