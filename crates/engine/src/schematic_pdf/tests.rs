use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::*;
use crate::{
    Session,
    persistence::{decode_documents, encode_documents, prepare_opened},
};

/// Build an ordinary document through the command catalog, with the selected sheet not first.
fn fixture() -> (Session, SheetTarget) {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let first = session.project().unwrap().sheet_target();
    apply(&mut session, crate::net_labels::ADD, json!({"sheet":first.id(),"name":"OTHER_SHEET_ONLY","style":"local","x_nm":0,"y_nm":0}));
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Synthetic Output"}));
    let target = session.project().unwrap().sheets().nth(1).unwrap().target;
    let id = target.id();
    apply(&mut session, crate::sheets::page::SET_PAGE, json!({"sheet":id,"paper":"a4","orientation":"landscape","at":{"x_nm":0,"y_nm":0}}));
    apply(&mut session, crate::parameters::SET, json!({"scope":"sheet","sheet":id,"name":"Title","value":"Révision (B)"}));
    for x in [20, 40, 60] {
        apply(&mut session, crate::PLACE_SYMBOL, json!({"sheet":id,"definition":"resistor","x_nm":x*GRID_NM,"y_nm":20*GRID_NM}));
    }
    // Use the same placement identities as the command contract, not guessed symbol ordinals.
    let view = session.project().unwrap().for_sheet(target).unwrap();
    let a = view.symbols()[0].id();
    let b = view.symbols()[1].id();
    apply(&mut session, crate::DRAW_WIRE, json!({"sheet":id,"from":{"symbol":a,"terminal":"2"},"to":{"symbol":b,"terminal":"1"},"bends":[]}));
    for (name, style, x) in [("CLOCK_IN", "local", 15), ("POWER_OUT", "global", 65)] {
        apply(&mut session, crate::net_labels::ADD, json!({"sheet":id,"name":name,"style":style,"x_nm":x*GRID_NM,"y_nm":20*GRID_NM}));
    }
    (session, target)
}

/// Keep fixture edits subject to ordinary revision checks.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Follow the trailer's xref offsets and validate that every stream's declared byte count ends
/// at its actual delimiter. Read the PDF rather than using any writer state as the oracle.
pub(crate) fn objects(bytes: &[u8]) -> Vec<&str> {
    let file = std::str::from_utf8(bytes).unwrap();
    let (xref, _) = file.rsplit_once("startxref\n").unwrap().1.split_once('\n').unwrap();
    let mut entries = file[xref.parse::<usize>().unwrap()..].lines();
    assert_eq!(entries.next(), Some("xref"));
    let count = entries.next().unwrap().strip_prefix("0 ").unwrap().parse::<usize>().unwrap();
    assert_eq!(entries.next(), Some("0000000000 65535 f "));
    (1..count)
        .map(|id| {
            let entry = entries.next().unwrap();
            assert_eq!(&entry[10..], " 00000 n ");
            let offset = entry[..10].parse::<usize>().unwrap();
            let object = file[offset..].strip_prefix(&format!("{id} 0 obj\n")).unwrap().split_once("\nendobj\n").unwrap().0;
            if let Some((header, content)) = object.split_once("\nstream\n") {
                let size = header.split_whitespace().nth(2).unwrap().parse::<usize>().unwrap();
                assert_eq!(&content[size..], "\nendstream");
            }
            object
        })
        .collect()
}

/// Extract shown strings using page font resources and their ToUnicode maps, not by looking
/// for metadata or expected string literals in the output. Each PDF text object starts a line.
fn extract(objects: &[&str], page: usize) -> String {
    runs(objects, page).into_iter().map(|(text, _)| text + "\n").collect()
}

/// Decode each PDF text object of the one-based page object with the translation of its
/// text matrix, in points.
fn runs(objects: &[&str], page: usize) -> Vec<(String, [f64; 2])> {
    text_runs(objects, page).into_iter().map(|(text, matrix)| (text, [matrix[4], matrix[5]])).collect()
}

/// Decode each PDF text object of the one-based page object with its full 6-number text
/// matrix (`a b c d e f Tm`).
pub(crate) fn text_runs(objects: &[&str], page: usize) -> Vec<(String, [f64; 6])> {
    let object = objects[page - 1];
    let contents = reference(object, "/Contents ").unwrap();
    let resources = object.split_once("/Font << ").unwrap().1.split_once(">>").unwrap().0;
    let resources: Vec<_> = resources.split_whitespace().collect();
    let mut encodings = BTreeMap::new();
    let (resources, remainder) = resources.as_chunks::<4>();
    assert!(remainder.is_empty());
    for resource in resources {
        let font = objects[resource[1].parse::<usize>().unwrap() - 1];
        let cmap_id = font.split_once("/ToUnicode ").unwrap().1.split_whitespace().next().unwrap().parse::<usize>().unwrap();
        let mut encoding = BTreeMap::new();
        let mut inside = false;
        for line in objects[cmap_id - 1].lines() {
            if line.ends_with(" beginbfchar") {
                inside = true;
            } else if line == "endbfchar" {
                inside = false;
            } else if inside {
                let (code, hex) = line.trim_start_matches('<').trim_end_matches('>').split_once("> <").unwrap();
                let (units, remainder) = hex.as_bytes().as_chunks::<4>();
                assert!(remainder.is_empty());
                let utf16: Vec<_> = units.iter().map(|unit| u16::from_str_radix(std::str::from_utf8(unit).unwrap(), 16).unwrap()).collect();
                encoding.insert(u8::from_str_radix(code, 16).unwrap(), String::from_utf16(&utf16).unwrap());
            }
        }
        encodings.insert(resource[0], encoding);
    }
    let mut runs = Vec::new();
    let mut text = String::new();
    let mut matrix = [f64::NAN; 6];
    for line in objects[contents - 1].lines() {
        if line == "ET" {
            runs.push((std::mem::take(&mut text), matrix));
        } else if let Some(tm) = line.strip_suffix(" Tm") {
            let parsed: Vec<f64> = tm.split_whitespace().map(|n| n.parse().unwrap()).collect();
            matrix = parsed.try_into().unwrap();
        } else if let Some((font, run)) = line.split_once(" Tf <") {
            let font = font.split_whitespace().next().unwrap();
            let run = run.strip_suffix("> Tj").unwrap();
            let (pairs, remainder) = run.as_bytes().as_chunks::<2>();
            assert!(remainder.is_empty());
            for code in pairs {
                let code = u8::from_str_radix(std::str::from_utf8(code).unwrap(), 16).unwrap();
                text.push_str(&encodings[font][&code]);
            }
        }
    }
    runs
}

/// One vector page uses the addressed sheet's paper and resolves its frame text. Reopening
/// the command-built project and passing a different active projection produce the same bytes.
#[test]
fn addressed_sheet_has_searchable_text_and_its_saved_media_box() {
    let (session, target) = fixture();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let project = prepare_opened(decode_documents(&before).unwrap()).unwrap();
    let bytes = export(&project, target).unwrap();
    assert_eq!(bytes, export(&project.for_sheet(target).unwrap(), target).unwrap());
    assert_eq!(encode_documents(project).unwrap(), before);
    let objects = objects(&bytes);
    assert!(objects[1].contains("/Count 1 /Kids [3 0 R]"));
    assert!(!objects.iter().any(|object| object.contains("/Subtype /Image")));
    let media = objects[2].split_once("/MediaBox [").unwrap().1.split_once(']').unwrap().0;
    let dims: Vec<f64> = media.split_whitespace().map(|n| n.parse().unwrap()).collect();
    assert_eq!(dims[..2], [0., 0.]);
    // A4 landscape is 297 × 210 mm (ISO 216), as declared by the shared sheet-paper model.
    assert!((dims[2] * 25.4 / 72. - 297.).abs() < 0.1);
    assert!((dims[3] * 25.4 / 72. - 210.).abs() < 0.1);
    assert!(objects[3].contains(" re W n\n"));
    assert!(objects[3].contains(" l\nS\n"));
    // The first frame segment starts at its 5 mm inset from the stored top-left,
    // not at the drawing origin. Read the emitted coordinates with an independent conversion.
    let (x, y) = objects[3].lines().find_map(|line| line.strip_suffix(" m")).unwrap().split_once(' ').unwrap();
    assert!((x.parse::<f64>().unwrap() * 25.4 / 72. - 5.).abs() < 0.1);
    assert!((y.parse::<f64>().unwrap() * 25.4 / 72. - 205.).abs() < 0.1);
    let text = extract(&objects, 3);
    for expected in ["R1", "R2", "R3", "CLOCK_IN", "POWER_OUT", "Révision (B)"] {
        assert!(text.lines().any(|line| line == expected), "missing {expected}: {text}");
    }
    assert!(!text.contains("OTHER_SHEET_ONLY"));
}

/// A quarter-turned two-pin part keeps automatic Reference and Value to the right of its body,
/// left-aligned above and below its centre line, as the canvas does. Centring them on the
/// symbol would put them on the vertical pin axis, where the connecting wires continue.
#[test]
fn quarter_turned_fields_sit_beside_the_body() {
    let (mut session, target) = fixture();
    let id = target.id();
    let (x, y) = (80 * GRID_NM, 40 * GRID_NM);
    apply(&mut session, crate::PLACE_SYMBOL, json!({"sheet":id,"definition":"resistor","x_nm":x,"y_nm":y,"rotation":90}));
    let view = session.project().unwrap().for_sheet(target).unwrap();
    let turned = view.symbols().iter().find(|s| s.turns() == 1).unwrap().id();
    apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"sheet":id,"symbol":turned,"reference":"R9","value":"4k7"}));
    let bytes = export(session.project().unwrap(), target).unwrap();
    let runs = runs(&objects(&bytes), 3);
    let find = |shown: &str| runs.iter().find(|(text, _)| text == shown).unwrap().1;
    let (reference, value) = (find("R9"), find("4k7"));
    // The A4 paper's top-left is the sheet origin. Upright Start-aligned text begins at its anchor.
    let axis = x as f64 * PT_PER_NM;
    let middle = (210_000_000 - y) as f64 * PT_PER_NM;
    let height = Layout::default().height_nm as f64 * PT_PER_NM;
    assert_eq!(reference[0], value[0]);
    assert!(reference[0] > axis + 0.4 * GRID_NM as f64 * PT_PER_NM, "{reference:?} on the pin axis {axis}");
    assert!(reference[1] > middle, "{reference:?} not above {middle}");
    assert!(value[1] + height < middle, "{value:?} not below {middle}");
    // Unturned parts keep their centred placement on the symbol's vertical axis.
    let unturned = find("R1");
    assert!(unturned[0] < 20. * GRID_NM as f64 * PT_PER_NM);
}

/// In Base a Do not populate part prints in a lighter grey, crossed out, with a `DNP` tag just
/// after its reference on the same line; fitted parts print as before, without a tag.
#[test]
fn do_not_populate_part_prints_dimmed_crossed_and_tagged() {
    let (mut session, target) = fixture();
    let fitted = export(session.project().unwrap(), target).unwrap();
    let fitted_objects = objects(&fitted);
    assert!(runs(&fitted_objects, 3).iter().all(|(text, _)| text != DNP_TAG), "a fitted part has no tag");
    assert!(!fitted_objects[3].contains("q\n0.50000 0.50000 0.50000 RG"), "nothing is dimmed");

    let view = session.project().unwrap().for_sheet(target).unwrap();
    let symbol = view.symbols()[0].clone();
    let part = view.component(&symbol).unwrap();
    let reference = part.reference().to_owned();
    let mut metadata = part.metadata.clone();
    metadata.attributes.do_not_populate = true;
    let params = json!({"sheet":target.id(),"symbol":symbol.id(),"reference":reference,"value":part.value(),"metadata":metadata});
    apply(&mut session, crate::SET_SYMBOL_FIELDS, params);

    let bytes = export(session.project().unwrap(), target).unwrap();
    let objects = objects(&bytes);
    let runs = runs(&objects, 3);
    let tags: Vec<_> = runs.iter().filter(|(text, _)| text == DNP_TAG).map(|(_, at)| *at).collect();
    assert_eq!(tags.len(), 1, "one tag for the one DNP part: {runs:?}");
    let shown = runs.iter().find(|(text, _)| *text == reference).unwrap().1;
    let height = Layout::default().height_nm as f64 * PT_PER_NM;
    assert!(tags[0][0] > shown[0], "the tag follows the reference: {:?} {shown:?}", tags[0]);
    assert!((tags[0][1] - shown[1]).abs() < height, "the tag shares the reference's line: {:?} {shown:?}", tags[0]);
    let content = objects[3];
    assert!(content.contains("q\n0.50000 0.50000 0.50000 RG\n0.50000 0.50000 0.50000 rg\n"), "the part is dimmed");
    let width = format!("{:.5} w", CROSS_NM as f64 * PT_PER_NM);
    assert_eq!(content.matches(&width).count(), 2, "two lines cross out the part");
    assert!(extract(&objects, 3).contains("Crossed-out parts are not fitted."));
}

/// A line-only body uses the centered two-grid canvas fallback, not the off-axis line bounds.
#[test]
fn zero_area_turned_body_uses_centered_field_fallback() {
    let (session, target) = fixture();
    let sheet = session.project().unwrap().for_sheet(target).unwrap();
    let mut symbol = sheet.symbols()[0].clone();
    symbol.rotation = 1;
    let horizontal = Shape::Line(Point { x_nm: -GRID_NM, y_nm: -3 * GRID_NM }, Point { x_nm: GRID_NM, y_nm: -3 * GRID_NM });
    let vertical = Shape::Line(Point { x_nm: 3 * GRID_NM, y_nm: -GRID_NM }, Point { x_nm: 3 * GRID_NM, y_nm: GRID_NM });
    let centered = [add(symbol.position, -GRID_NM, -GRID_NM), add(symbol.position, GRID_NM, GRID_NM)];
    assert_eq!(body_bounds(&symbol, &[horizontal]), centered);
    assert_eq!(body_bounds(&symbol, &[vertical]), centered);
    // The extent itself keeps the whole stroke, for callers that need the drawn ink.
    let [low, high] = body_extent(&symbol, &[Shape::Line(Point { x_nm: -4 * GRID_NM, y_nm: 0 }, Point { x_nm: 4 * GRID_NM, y_nm: 0 })]).unwrap();
    assert_eq!((high.x_nm - low.x_nm) + (high.y_nm - low.y_nm), 8 * GRID_NM);
    assert_eq!(body_extent(&symbol, &[]), None);
}

/// Legacy offsets are accepted but placement uses the rotated default spot.
#[test]
fn legacy_net_name_offset_is_ignored() {
    let (mut session, target) = fixture();
    let (x, y) = (80 * GRID_NM, 40 * GRID_NM);
    let text = Layout { offset: Some(Point { x_nm: GRID_NM, y_nm: 0 }), align: TextAlign::Start, ..Layout::default() };
    apply(
        &mut session,
        crate::net_labels::ADD,
        json!({"sheet":target.id(),"name":"TURNED_NET","style":"local","x_nm":x,"y_nm":y,"rotation":90,"text":text}),
    );
    let bytes = export(session.project().unwrap(), target).unwrap();
    let runs = runs(&objects(&bytes), 3);
    let (_, [tx, ty]) = runs.iter().find(|(name, _)| name == "TURNED_NET").unwrap();
    let contact_x = x as f64 * PT_PER_NM;
    let contact_y = (210_000_000 - y) as f64 * PT_PER_NM;
    let contact_x = contact_x - text.height_nm as f64 * PT_PER_NM;
    let rise = ((LABEL_NM / 3) as f64 - text.height_nm as f64 / 2.) * PT_PER_NM;
    assert!((tx - contact_x).abs() < 0.00001 && (ty - contact_y - rise).abs() < 0.00001, "unexpected text position: {tx}, {ty}");
}

/// Input and output names sit on opposite sides of open markers whose tips stay on the contacts.
#[test]
fn hierarchy_labels_point_to_their_contacts() {
    let (mut session, target) = fixture();
    let (x, y) = (80 * GRID_NM, 40 * GRID_NM);
    let labels = [("INPUT_PORT", "input", y, -1.), ("OUTPUT_PORT", "output", y + 4 * GRID_NM, 1.), ("LEFT_OUTPUT", "output", y + 8 * GRID_NM, -1.)];
    for (name, direction, y, _) in labels {
        apply(&mut session, crate::hierarchy::ADD_LABEL, json!({"sheet":target.id(),"name":name,"direction":direction,"x_nm":x,"y_nm":y}));
    }
    let mut project = session.project().unwrap().for_sheet(target).unwrap();
    std::sync::Arc::make_mut(&mut project.sheet_mut().labels)[2].orientation = Some(crate::schematic::PinOrientation::Left);
    let bytes = export(&project, target).unwrap();
    let objects = objects(&bytes);
    let runs = runs(&objects, 3);
    let contact_x = x as f64 * PT_PER_NM;
    let grid = GRID_NM as f64 * PT_PER_NM;
    for (name, _, y, side) in labels {
        let contact_y = (210_000_000 - y) as f64 * PT_PER_NM;
        let back = contact_x + side * grid / 2.;
        let top = contact_y + grid / 4.;
        let bottom = contact_y - grid / 4.;
        let marker = format!("{back:.5} {top:.5} m\n{contact_x:.5} {contact_y:.5} l\n{back:.5} {bottom:.5} l\nS\n");
        assert!(objects[3].contains(&marker), "{name} marker does not meet the contact");
        let (_, [tx, ty]) = runs.iter().find(|(text, _)| text == name).unwrap();
        assert!((tx - back) * side > 0., "{name} is on the wrong side of its marker");
        assert!((ty + grid / 2. - contact_y).abs() < 0.00001, "{name} is not centered at its contact height");
    }
}

/// Look up the Type 3 glyph stream emitted for `target` via `/ToUnicode` and `/CharProcs`.
fn glyph_program<'a>(objects: &[&'a str], target: char) -> &'a str {
    let want = target.to_string();
    let resources = objects[2].split_once("/Font << ").unwrap().1.split_once(">>").unwrap().0;
    let resources: Vec<_> = resources.split_whitespace().collect();
    let (resources, remainder) = resources.as_chunks::<4>();
    assert!(remainder.is_empty());
    for resource in resources {
        let font = objects[resource[1].parse::<usize>().unwrap() - 1];
        let cmap_id = font.split_once("/ToUnicode ").unwrap().1.split_whitespace().next().unwrap().parse::<usize>().unwrap();
        let mut inside = false;
        for line in objects[cmap_id - 1].lines() {
            if line.ends_with(" beginbfchar") {
                inside = true;
            } else if line == "endbfchar" {
                inside = false;
            } else if inside {
                let (code, hex) = line.trim_start_matches('<').trim_end_matches('>').split_once("> <").unwrap();
                let (units, remainder) = hex.as_bytes().as_chunks::<4>();
                assert!(remainder.is_empty());
                let utf16: Vec<_> = units.iter().map(|unit| u16::from_str_radix(std::str::from_utf8(unit).unwrap(), 16).unwrap()).collect();
                if String::from_utf16(&utf16).unwrap() == want {
                    let code = u8::from_str_radix(code, 16).unwrap();
                    let procs = font.split_once("/CharProcs << ").unwrap().1.split_once(">>").unwrap().0;
                    let proc_id = procs.split_once(&format!(" /g{code} ")).unwrap().1.split_whitespace().next().unwrap().parse::<usize>().unwrap();
                    return objects[proc_id - 1].split_once("\nstream\n").unwrap().1.split_once("\nendstream").unwrap().0;
                }
            }
        }
    }
    panic!("missing glyph for {target:?}");
}

/// Resistor values with `Ω` (and `Ω`) draw a visible ohm glyph rather than falling back to `?`,
/// while still extracting as the original Unicode through `/ToUnicode`. Common EE unit symbols
/// (`µ`, `μ`, `°`, `±`) likewise emit real glyphs instead of `?`.
#[test]
fn ohm_and_common_unit_symbols_draw_real_glyphs() {
    let (mut session, target) = fixture();
    let id = target.id();
    let view = session.project().unwrap().for_sheet(target).unwrap();
    let r1 = view.symbols()[0].id();
    let r2 = view.symbols()[1].id();
    let r3 = view.symbols()[2].id();
    apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"sheet":id,"symbol":r1,"reference":"R1","value":"10 kΩ"}));
    apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"sheet":id,"symbol":r2,"reference":"R2","value":"10 k\u{2126} 10 µF 10 μF"}));
    apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"sheet":id,"symbol":r3,"reference":"R3","value":"±5% 25°C ?"}));
    let bytes = export(session.project().unwrap(), target).unwrap();
    let objects = objects(&bytes);
    let text = extract(&objects, 3);
    for expected in ["10 kΩ", "10 k\u{2126} 10 µF 10 μF", "±5% 25°C ?"] {
        assert!(text.lines().any(|line| line == expected), "missing {expected}: {text}");
    }
    let question = glyph_program(&objects, '?');
    let omega = glyph_program(&objects, 'Ω');
    let ohm_sign = glyph_program(&objects, '\u{2126}');
    assert_ne!(omega, question, "Ω fell back to '?'");
    assert_eq!(ohm_sign, omega, "U+2126 should draw the same ohm glyph as U+03A9");
    let points: Vec<[f64; 2]> = omega
        .lines()
        .filter_map(|line| line.strip_suffix(" m").or_else(|| line.strip_suffix(" l")))
        .map(|coords| {
            let (x, y) = coords.split_once(' ').unwrap();
            [x.parse().unwrap(), y.parse().unwrap()]
        })
        .collect();
    assert!(points.len() >= 10, "ohm glyph should have a smooth arch: {points:?}");
    let first = points[0];
    let second = points[1];
    let before_last = points[points.len() - 2];
    let last = points[points.len() - 1];
    // Left and right feet sit on the baseline; the arch peaks symmetrically at full cap height.
    assert!(first[1].abs() < 0.1 && second[1].abs() < 0.1 && second[0] > first[0]);
    assert!(before_last[1].abs() < 0.1 && last[1].abs() < 0.1 && last[0] > before_last[0]);
    let apex = points.iter().copied().max_by(|a, b| a[1].total_cmp(&b[1])).unwrap();
    assert!((apex[1] - 930.).abs() < 1., "unexpected ohm arch height: {apex:?}");
    assert!((apex[0] - (first[0] + last[0]) / 2.).abs() < 1., "ohm arch is not centered: {apex:?}");
    for symbol in ['µ', 'μ', '°', '±'] {
        assert_ne!(glyph_program(&objects, symbol), question, "{symbol:?} fell back to '?'");
    }
    assert_eq!(glyph_program(&objects, 'μ'), glyph_program(&objects, 'µ'));
}

/// An independent viewer's text extractor can read the exact same command-built fixture.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "requires Poppler pdftotext on PATH"]
fn poppler_extracts_addressed_sheet_text() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    let (session, target) = fixture();
    let bytes = export(session.project().unwrap(), target).unwrap();
    let mut poppler = Command::new("pdftotext")
        .args(["-enc", "UTF-8", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = poppler.stdin.take().unwrap().write_all(&bytes);
    let output = poppler.wait_with_output().unwrap();
    input.unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout).unwrap();
    for expected in ["R1", "R2", "R3", "CLOCK_IN", "POWER_OUT", "Révision (B)"] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
    assert!(!text.contains("OTHER_SHEET_ONLY"));
}

/// The same request refuses an unknown address and a legacy sheet without adopted paper.
#[test]
fn refuses_foreign_address_and_missing_paper() {
    let (session, target) = fixture();
    let mut project = session.project().unwrap().for_sheet(target).unwrap();
    let foreign = SheetTarget { sheet: uuid::Uuid::nil(), ..target };
    assert_eq!(export(&project, foreign), Err(PdfError::UnknownSheet));
    assert!(export(&project, target).is_ok());
    project.sheet_mut().page = None;
    assert_eq!(export(&project, target), Err(PdfError::MissingPaper));
}

/// A run crossing a Type 3 code boundary still preserves UTF-16 surrogate pairs and the
/// original characters, even when the regular face uses a visible fallback glyph.
#[test]
fn unicode_runs_cross_font_dictionaries_without_losing_text() {
    let text: String = ('\u{100}'..='\u{200}').chain(['\u{1F680}', '\u{100}']).collect();
    let mut page = pdf::Page::new([1000., 600.]);
    page.text([10., 50.], 4., 0., TextAlign::Start, &text).unwrap();
    let bytes = page.finish().unwrap();
    let objects = objects(&bytes);
    assert!(objects[2].contains("/F1 "));
    assert_eq!(extract(&objects, 3).trim_end(), text);
}

/// Read the one-based indirect reference named by a dictionary key.
pub(crate) fn reference(object: &str, key: &str) -> Option<usize> {
    let (_, value) = object.split_once(key)?;
    let (id, _) = value.split_once(" 0 R")?;
    Some(id.parse().unwrap())
}

/// Exercise the actual command and persistence paths with three levels and nonalphabetical
/// slot/root order. The repeated definition is added separately at the occurrence boundary.
fn hierarchy_fixture() -> (std::sync::Arc<Project>, SheetTarget, SheetTarget, SheetTarget) {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let root = session.project().unwrap().sheet_target();
    apply(&mut session, crate::sheets::RENAME_SHEET, json!({"sheet":root.id(),"name":"Main"}));
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Flat"}));
    let add_child = |session: &mut Session, parent: SheetTarget, name, x| {
        apply(session, crate::hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":name,"x_nm":x,"y_nm":20*GRID_NM}));
        session.project().unwrap().sheets().last().unwrap().target
    };
    let left = add_child(&mut session, root, "Z Branch", 60 * GRID_NM);
    let right = add_child(&mut session, root, "A Branch", 20 * GRID_NM);
    let shared = add_child(&mut session, left, "Shared (µ) 🚀", 20 * GRID_NM);
    apply(&mut session, crate::sheets::page::SET_PAGE, json!({"sheet":shared.id(),"paper":"a3","orientation":"portrait","at":{"x_nm":0,"y_nm":0}}));
    apply(&mut session, crate::net_labels::ADD, json!({"sheet":shared.id(),"name":"SHARED_INK","style":"local","x_nm":20*GRID_NM,"y_nm":20*GRID_NM}));
    let original = session.snapshot().unwrap();
    let stored = encode_documents(original.clone()).unwrap();
    let reopened = prepare_opened(decode_documents(&stored).unwrap()).unwrap();
    assert_eq!(export_project(&original).unwrap(), export_project(&reopened).unwrap());
    (reopened, root, right, shared)
}

/// Follow the page tree's actual references and verify their page-tree parent and distinctness.
pub(crate) fn kids(objects: &[&str]) -> Vec<usize> {
    let tree = reference(objects[0], "/Pages ").unwrap();
    let node = objects[tree - 1];
    let refs = node.split_once("/Kids [").unwrap().1.split_once(']').unwrap().0;
    let words: Vec<_> = refs.split_whitespace().collect();
    assert_eq!(words.len() % 3, 0);
    assert!(node.contains(&format!("/Count {} /Kids", words.len() / 3)));
    words
        .as_chunks::<3>()
        .0
        .iter()
        .map(|r| {
            assert_eq!(r[1..], ["0", "R"]);
            let id: usize = r[0].parse().unwrap();
            let page = objects[id - 1];
            assert!(page.starts_with("<< /Type /Page "));
            assert_eq!(reference(page, "/Parent "), Some(tree));
            id
        })
        .collect()
}

struct Outline<'a>(&'a str, &'a [Outline<'a>]);

/// Walk the emitted tree via First/Next, checking reverse links, parent links, last child,
/// open-descendant counts, UTF-16 titles and destinations against the expected occurrence tree.
fn check_outline(objects: &[&str], parent: usize, pages: &[usize], cursor: &mut usize, expected: &[Outline<'_>]) {
    let object = objects[parent - 1];
    let mut next = reference(object, "/First ");
    let mut prev = None;
    let start = *cursor;
    for Outline(title, children) in expected {
        let id = next.unwrap();
        let item = objects[id - 1];
        let hex = item.split_once("/Title <FEFF").unwrap().1.split_once('>').unwrap().0;
        assert_eq!(hex.len() % 4, 0);
        let utf16: Vec<_> =
            hex.as_bytes().as_chunks::<4>().0.iter().map(|hex| u16::from_str_radix(std::str::from_utf8(hex).unwrap(), 16).unwrap()).collect();
        assert_eq!(String::from_utf16(&utf16).unwrap(), *title);
        assert_eq!(reference(item, "/Parent "), Some(parent));
        assert_eq!(reference(item, "/Prev "), prev);
        assert!(item.contains(&format!("/Dest [{} 0 R /Fit]", pages[*cursor])));
        *cursor += 1;
        check_outline(objects, id, pages, cursor, children);
        next = reference(item, "/Next ");
        prev = Some(id);
    }
    assert_eq!(next, None);
    assert_eq!(reference(object, "/Last "), prev);
    let count = object.split_once("/Count ").map(|(_, s)| s.split_whitespace().next().unwrap().parse::<usize>().unwrap());
    assert_eq!(count, (start != *cursor).then_some(*cursor - start));
}

/// Export the supported single-use project and follow its real bookmarks and pages.
#[test]
fn project_pages_follow_saved_roots_and_hierarchy() {
    let (project, _, right, _) = hierarchy_fixture();
    let before = encode_documents(project.clone()).unwrap();
    let bytes = export_project(&project).unwrap();
    assert_eq!(bytes, export_project(&project.for_sheet(right).unwrap()).unwrap());
    assert_eq!(encode_documents(project).unwrap(), before);
    let objects = objects(&bytes);
    let pages = kids(&objects);
    assert_eq!(pages.len(), 5);
    let root = reference(objects[0], "/Outlines ").unwrap();
    check_outline(
        &objects,
        root,
        &pages,
        &mut 0,
        &[Outline("Main", &[Outline("Z Branch", &[Outline("Shared (µ) 🚀", &[])]), Outline("A Branch", &[])]), Outline("Flat", &[])],
    );
    assert!(extract(&objects, pages[2]).lines().any(|line| line == "SHARED_INK"));
}

/// Opposite definition and placement orders must not split frame numbers from PDF destinations.
#[test]
fn reverse_sibling_placement_numbers_pdf_pages_and_bookmarks_together() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let main = session.project().unwrap().sheet_target();
    apply(&mut session, crate::sheets::RENAME_SHEET, json!({"sheet":main.id(),"name":"Main"}));
    let [a, b] = ["A", "B"].map(|name| {
        apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":name}));
        session.project().unwrap().sheets().last().unwrap().target
    });
    for (child, x) in [(b, 20 * GRID_NM), (a, 60 * GRID_NM)] {
        apply(&mut session, crate::hierarchy::PLACE_SHEET, json!({"sheet":main.id(),"child":child.id(),"x_nm":x,"y_nm":20*GRID_NM}));
    }
    // A nested, mixed-case reference uses the same occurrence context as the Default Page field.
    apply(&mut session, crate::parameters::SET, json!({"scope":"sheet","sheet":b.id(),"name":"Title","value":"Index @instance.pAgE"}));
    let project = session.project().unwrap();
    assert_eq!(project.page_order(), [main, a, b]);
    let bytes = export_project(project).unwrap();
    let pdf = objects(&bytes);
    let pages = kids(&pdf);
    assert_eq!(pages.len(), 3);
    check_outline(&pdf, reference(pdf[0], "/Outlines ").unwrap(), &pages, &mut 0, &[Outline("Main", &[Outline("B", &[]), Outline("A", &[])])]);
    for (page, expected) in pages.iter().zip(["1 of 3", "2 of 3", "3 of 3"]) {
        let text = extract(&pdf, *page);
        assert!(text.lines().any(|line| line == expected), "missing {expected}: {text}");
    }
    assert!(extract(&pdf, pages[1]).lines().any(|line| line == "Index 2"));

    let bytes = export(project, b).unwrap();
    let pdf = objects(&bytes);
    let pages = kids(&pdf);
    assert_eq!(pages.len(), 1);
    let text = extract(&pdf, pages[0]);
    assert!(text.lines().any(|line| line == "3 of 3"));
    assert!(text.lines().any(|line| line == "Index 3"));
}

/// The page content outside text objects, independent of that page's font codes.
pub(crate) fn vector_ink<'a>(objects: &[&'a str], page: usize) -> Vec<&'a str> {
    let id = reference(objects[page - 1], "/Contents ").unwrap();
    let (_, stream) = objects[id - 1].split_once("\nstream\n").unwrap();
    let mut sections = stream.split("BT\n");
    std::iter::once(sections.next().unwrap()).chain(sections.map(|text| text.split_once("ET\n").unwrap().1)).collect()
}

/// The exporter accepts distinct occurrence IDs of the same definition without folding them.
/// Until native repeated-instance authoring exists, only the extra occurrence is synthetic.
#[test]
fn repeated_definition_has_two_destinations_and_reproducible_bytes() {
    let (project, _, right, shared) = hierarchy_fixture();
    let mut records = project.occurrence_instances().sheet_occurrences;
    let shared_occurrence = records.iter().find(|r| r.definition == shared.id()).unwrap();
    let parent = records.iter().find(|r| r.definition == right.id()).unwrap().id;
    let id = (1..).map(uuid::Uuid::from_u128).find(|id| records.iter().all(|r| r.id != *id)).unwrap();
    records.push(crate::instances::SheetOccurrence { id, parent: Some(parent), parent_slot: Some(1), ..shared_occurrence.clone() });
    let bytes = export_occurrences(&project, &records, PrintStyle::Monochrome.into()).unwrap();
    records.reverse();
    assert_eq!(bytes, export_occurrences(&project, &records, PrintStyle::Monochrome.into()).unwrap());
    let objects = objects(&bytes);
    let pages = kids(&objects);
    assert_eq!(pages.len(), 6);
    assert_eq!(pages.iter().copied().collect::<std::collections::BTreeSet<_>>().len(), 6);
    let root = reference(objects[0], "/Outlines ").unwrap();
    check_outline(
        &objects,
        root,
        &pages,
        &mut 0,
        &[
            Outline("Main", &[Outline("Z Branch", &[Outline("Shared (µ) 🚀", &[])]), Outline("A Branch", &[Outline("Shared (µ) 🚀", &[])])]),
            Outline("Flat", &[]),
        ],
    );
    let first = extract(&objects, pages[2]);
    let second = extract(&objects, pages[4]);
    assert!(first.lines().any(|line| line == "SHARED_INK"));
    assert!(first.lines().any(|line| line == "3 of 6"));
    assert!(second.lines().any(|line| line == "5 of 6"));
    assert!(first.lines().filter(|line| *line != "3 of 6").eq(second.lines().filter(|line| *line != "5 of 6")));
    assert_eq!(vector_ink(&objects, pages[2]), vector_ink(&objects, pages[4]));
    for page in [pages[2], pages[4]] {
        let media = objects[page - 1].split_once("/MediaBox [0 0 ").unwrap().1.split_once(']').unwrap().0;
        let (width, height) = media.split_once(' ').unwrap();
        assert!((width.parse::<f64>().unwrap() * 25.4 / 72. - 297.).abs() < 0.1);
        assert!((height.parse::<f64>().unwrap() * 25.4 / 72. - 420.).abs() < 0.1);
    }
}

/// Reject an unreachable parent cycle and do not emit partial bytes for missing paper.
#[test]
fn hierarchy_export_refuses_an_incomplete_document() {
    let (project, root, _, shared) = hierarchy_fixture();
    let mut records = project.occurrence_instances().sheet_occurrences;
    let leaf = records.iter().find(|r| r.definition == shared.id()).unwrap().id;
    let root = records.iter_mut().find(|r| r.definition == root.id()).unwrap();
    root.parent = Some(leaf);
    root.parent_slot = Some(1);
    assert_eq!(export_occurrences(&project, &records, PrintStyle::Monochrome.into()), Err(PdfError::InvalidHierarchy));
    let mut active = project.for_sheet(shared).unwrap();
    active.sheet_mut().page = None;
    assert_eq!(export_project(&active), Err(PdfError::MissingPaper));
}

/// Selecting an alternate pin function replaces the primary pin label in exported schematic PDFs.
#[test]
fn selected_alternate_pin_function_appears_in_exported_pdf() {
    use crate::{
        authoring::{Action, Item, Kind, Primitive},
        library,
        schematic::{AlternatePinFunction, ElectricalType},
    };

    let item = Item::new(Kind::Symbol).unwrap();
    let mut pin = item.objects[&1].clone();
    let Primitive::Pin { name, electrical_type, alternates, .. } = &mut pin else { panic!("expected starter pin") };
    *name = Some("GPIO".into());
    *electrical_type = ElectricalType::Bidirectional;
    *alternates = vec![AlternatePinFunction { name: "ADC_IN".into(), electrical_type: ElectricalType::Input }];
    let mut editor = crate::authoring::Session::new(item, false).unwrap();
    editor.execute(0, Action::Replace { object: 1, primitive: pin }).unwrap();
    let manifest = crate::authoring::publishing::new_library("synthetic", "Synthetic", "MIT OR Apache-2.0").unwrap();
    let published = crate::authoring::publishing::prepare_copy(editor.snapshot(), &manifest).unwrap();
    let published_item = published.item();

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let target = session.project().unwrap().sheet_target();
    apply(&mut session, crate::sheets::page::SET_PAGE, json!({"sheet":target.id(),"paper":"a4","orientation":"landscape","at":{"x_nm":0,"y_nm":0}}));
    let mut documents = published.documents().clone();
    documents.insert("library.json".into(), manifest);
    session.execute("library.load_source", &json!({"source":"mcu","documents":documents})).unwrap();
    let definition = session.libraries.symbol(&published_item.library, &published_item.id, published_item.revision).unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut session,
        crate::PLACE_SYMBOL,
        json!({
            "library": published_item.library,
            "definition": published_item.id,
            "definition_revision": published_item.revision,
            "definition_digest": digest,
            "x_nm": 20 * GRID_NM,
            "y_nm": 20 * GRID_NM,
        }),
    );

    let before_bytes = export(session.project().unwrap(), target).unwrap();
    let before_text = extract(&objects(&before_bytes), 3);
    assert!(before_text.contains("GPIO"), "missing primary pin label before override: {before_text}");
    assert!(!before_text.contains("ADC_IN"), "unexpected alternate pin label before override: {before_text}");

    let part = session.project().unwrap().symbols()[0].component_id();
    session
        .execute(
            crate::pin_functions::SET,
            &json!({"target":{"part":part,"terminal":"1"},"function":"ADC_IN","expected_revision":session.revision()}),
        )
        .unwrap();

    let after_bytes = export(session.project().unwrap(), target).unwrap();
    let after_text = extract(&objects(&after_bytes), 3);
    assert!(after_text.contains("ADC_IN"), "missing selected alternate pin label in PDF: {after_text}");
    assert!(!after_text.contains("GPIO"), "overridden primary pin label remained in PDF: {after_text}");
}

/// Capitals and descenders share a baseline that clears the deepest glyph in the face.
#[test]
fn bottom_label_clears_printed_descenders() {
    let (mut session, target) = fixture();
    let y = 40 * GRID_NM;
    let text = Layout { vertical_align: Some(crate::schematic::fields::VerticalAlign::Bottom), align: TextAlign::Start, ..Layout::default() };
    for (name, x) in [("g", 80), ("G", 90), ("Ģ", 100)] {
        apply(&mut session, crate::net_labels::ADD, json!({"sheet":target.id(),"name":name,"style":"local","x_nm":x*GRID_NM,"y_nm":y,"text":text}));
    }
    let bytes = export(session.project().unwrap(), target).unwrap();
    let runs = text_runs(&objects(&bytes), 3);
    let baseline = |name: &str| runs.iter().find(|(s, _)| s == name).unwrap().1[5];
    let anchor_y = pt(210_000_000 - y);
    assert_eq!(baseline("g"), baseline("G"));
    assert_eq!(baseline("Ģ"), baseline("G"));
    // The bundled face descends 240 units per 680 cap units. The PDF uses
    // a 930-unit centreline scale and a 35-unit stroke radius in a 1000-unit em.
    let descent = (240.0_f64 / 680.0 * 930.0 + 35.0).ceil() / 1000.;
    assert!((baseline("G") - anchor_y - pt(GRID_NM) * (descent + 0.1)).abs() < 1e-4);
    apply(&mut session, crate::net_labels::SET_CLEARANCE, json!({"percent":20}));
    let wider = export(session.project().unwrap(), target).unwrap();
    let shifted = text_runs(&objects(&wider), 3);
    let position = |list: &[(String, [f64; 6])]| list.iter().find(|(name, _)| name == "G").unwrap().1;
    for axis in [4, 5] {
        assert!((position(&shifted)[axis] - position(&runs)[axis] - pt(GRID_NM) / 10.).abs() < 1e-4);
    }
}

/// A local net label with a saved 180-degree Start-aligned text appearance preserves that exact
/// rotation and anchor in the PDF content stream instead of flipping upright to 0 degrees and End.
#[test]
fn saved_net_label_text_keeps_180_rotation_and_start_alignment() {
    let (mut session, target) = fixture();
    let (x, y) = (80 * GRID_NM, 40 * GRID_NM);
    let offset = Point { x_nm: 2 * GRID_NM, y_nm: -GRID_NM };
    let text = Layout { offset: Some(offset), rotation: 180, align: TextAlign::Start, ..Layout::default() };
    apply(
        &mut session,
        crate::net_labels::ADD,
        json!({"sheet":target.id(),"name":"INVERTED_NET","style":"local","x_nm":x,"y_nm":y,"rotation":0,"text":text}),
    );
    let bytes = export(session.project().unwrap(), target).unwrap();
    let runs = text_runs(&objects(&bytes), 3);
    let (_, [a, b, c, d, tx, ty]) = *runs.iter().find(|(name, _)| name == "INVERTED_NET").unwrap();
    assert!(
        (a + 1.).abs() < 1e-5 && b.abs() < 1e-5 && c.abs() < 1e-5 && (d + 1.).abs() < 1e-5,
        "expected 180-degree text matrix (-1 0 0 -1), got [{a}, {b}, {c}, {d}]"
    );
    let anchor_x = (x + LABEL_NM / 3) as f64 * PT_PER_NM;
    let anchor_y = (210_000_000 - (y - text.height_nm)) as f64 * PT_PER_NM;
    let expected_ty = anchor_y + text.height_nm as f64 * PT_PER_NM / 2.;
    assert!(
        (tx - anchor_x).abs() < 1e-4 && (ty - expected_ty).abs() < 1e-4,
        "expected Start-aligned anchor ({anchor_x}, {expected_ty}), got ({tx}, {ty})"
    );
    apply(
        &mut session,
        crate::net_labels::ADD,
        json!({"sheet":target.id(),"name":"~{RESET}","style":"local","x_nm":x,"y_nm":y + 4*GRID_NM,"rotation":0,"text":text}),
    );
    let bytes = export(session.project().unwrap(), target).unwrap();
    let runs = text_runs(&objects(&bytes), 3);
    let (_, [a, b, c, d, tx, _]) = *runs.iter().find(|(name, _)| name == "RESET").unwrap();
    assert!((a + 1.).abs() < 1e-5 && b.abs() < 1e-5 && c.abs() < 1e-5 && (d + 1.).abs() < 1e-5);
    assert!((tx - anchor_x).abs() < 1e-4);
    let pdf_objects = objects(&bytes);
    let formatted_y = anchor_y - (4 * GRID_NM) as f64 * PT_PER_NM;
    let text_height = text.height_nm as f64 * PT_PER_NM;
    let visible: Vec<_> = vector_ink(&pdf_objects, 3)
        .iter()
        .flat_map(|ink| ink.lines())
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let x: f64 = parts.next()?.parse().ok()?;
            let y: f64 = parts.next()?.parse().ok()?;
            matches!(parts.next()?, "m" | "l").then_some((x, y))
        })
        .filter(|(x, y)| {
            *x >= anchor_x - 12. * text_height
                && *x <= anchor_x + text_height
                && *y < formatted_y - 0.45 * text_height
                && *y > formatted_y - 1.0 * text_height
        })
        .collect();
    assert!(visible.iter().any(|(x, _)| *x < anchor_x - text_height), "missing flipped overbar ink: {visible:?}");
}

/// Build a net that spans three pages, alongside a disconnected local label with the same
/// spelling and a global label with no other destination. A differently named port joins the
/// spanning net by contact, not by its label text.
fn navigation_fixture() -> (Session, SheetTarget) {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let main = session.project().unwrap().sheet_target();
    apply(&mut session, crate::hierarchy::CREATE_CHILD, json!({"sheet":main.id(),"name":"Child","x_nm":60*GRID_NM,"y_nm":30*GRID_NM}));
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Local Only"}));
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Other Global"}));
    let sheets: Vec<_> = session.project().unwrap().sheets().map(|info| info.target).collect();
    for (index, sheet) in sheets.iter().enumerate() {
        let style = if index == 2 { "local" } else { "global" };
        apply(&mut session, crate::net_labels::ADD, json!({"sheet":sheet.id(),"name":"BUS","style":style,"x_nm":20*GRID_NM,"y_nm":20*GRID_NM}));
    }
    apply(
        &mut session,
        crate::hierarchy::ADD_LABEL,
        json!({"sheet":sheets[1].id(),"name":"PORT_DATA","direction":"input","x_nm":20*GRID_NM,"y_nm":20*GRID_NM}),
    );
    apply(&mut session, crate::net_labels::ADD, json!({"sheet":main.id(),"name":"NO_PEER","style":"global","x_nm":30*GRID_NM,"y_nm":30*GRID_NM}));
    (session, main)
}

/// Follow a page's annotation references and parse only document-local links with positive area.
fn annotations(objects: &[&str], page: usize) -> Vec<(usize, [f64; 4])> {
    let Some((_, tail)) = objects[page - 1].split_once("/Annots [") else { return Vec::new() };
    let words: Vec<_> = tail.split_once(']').unwrap().0.split_whitespace().collect();
    let (refs, remainder) = words.as_chunks::<3>();
    assert!(remainder.is_empty());
    refs.iter()
        .map(|r| {
            assert_eq!(r[1..], ["0", "R"]);
            let id: usize = r[0].parse().unwrap();
            let annotation = objects[id - 1];
            assert!(annotation.starts_with("<< /Type /Annot /Subtype /Link "));
            let dest = reference(annotation, "/Dest [").unwrap();
            assert!(annotation.contains(&format!("/Dest [{dest} 0 R /Fit]")));
            let rect = annotation.split_once("/Rect [").unwrap().1.split_once(']').unwrap().0;
            let bounds: Vec<f64> = rect.split_whitespace().map(|value| value.parse().unwrap()).collect();
            let [l, b, r, t] = <[f64; 4]>::try_from(bounds).unwrap();
            assert!(l >= 0. && b >= 0. && r > l && t > b);
            (dest, [l, b, r, t])
        })
        .collect()
}

/// Check the real page destinations, clipping space, wrap and absence of false matches.
#[test]
fn connects_sheet_symbols_and_cycles_net_pages_without_name_matching() {
    let (session, root) = navigation_fixture();
    let project = session.project().unwrap().for_sheet(root).unwrap();
    let bytes = export_project(&project).unwrap();
    assert_eq!(bytes, export_project(&project).unwrap());
    let objects = objects(&bytes);
    let pages = kids(&objects);
    assert_eq!(pages.len(), 4);
    let destinations = |page| annotations(&objects, page).into_iter().map(|(dest, _)| dest).collect::<Vec<_>>();
    assert_eq!(destinations(pages[0]), [pages[1], pages[1]]); // BUS and sheet symbol; NO_PEER has no link.
    assert_eq!(destinations(pages[1]), [pages[3], pages[3]]); // BUS and PORT_DATA skip the equal-looking local label.
    assert!(destinations(pages[2]).is_empty());
    assert_eq!(destinations(pages[3]), [pages[0]]); // Wrap.
    let main = project.page().unwrap();
    let [top_left, bottom_right] = main.corners();
    let block = &project.sheet_symbols()[0];
    let size = project.sheet_symbol_size(block);
    let [l, b, r, t] = annotations(&objects, pages[0])[1].1;
    let mm = |v: f64| v * 25.4 / 72.;
    let coordinate_nm = |n: i64| n as f64 / 1_000_000.;
    assert!((mm(l) - coordinate_nm(block.at.x_nm - top_left.x_nm)).abs() < 0.001);
    assert!((mm(r) - mm(l) - coordinate_nm(size.x_nm)).abs() < 0.001);
    assert!((mm(t) - coordinate_nm(bottom_right.y_nm - block.at.y_nm)).abs() < 0.001);
    assert!((mm(t) - mm(b) - coordinate_nm(size.y_nm)).abs() < 0.001);
    let single = export(&project, root).unwrap();
    assert!(annotations(&self::objects(&single), 3).is_empty());
}

/// Page references print beside labels once the project shows them, each place linking to its page.
#[test]
fn page_references_print_and_link_to_their_pages() {
    let (mut session, root) = navigation_fixture();
    apply(&mut session, crate::page_references::SET, json!({"show":true}));
    let bytes = export_project(session.project().unwrap()).unwrap();
    let objects = objects(&bytes);
    let pages = kids(&objects);
    let project = session.project().unwrap();
    let main = project.for_sheet(root).unwrap();
    let shown = project.page_references();
    let shown = shown.at(WireEndpoint::NetLabel(main.net_labels()[0].id), 5).unwrap();
    assert_eq!(shown.places.iter().map(|place| place.page).collect::<Vec<_>>(), [2, 4]);
    let runs = runs(&objects, pages[0]);
    let (_, [x, _]) = runs.iter().find(|(text, _)| *text == shown.text()).unwrap();
    // The net link of BUS, its two places, the sheet symbol and the place of its pin.
    let links = annotations(&objects, pages[0]);
    assert_eq!(links.iter().map(|(page, _)| *page).collect::<Vec<_>>(), [pages[1], pages[1], pages[3], pages[1], pages[1]]);
    assert!(links[0].1[2] <= *x && links[1].1[0] > *x && links[1].1[2] < links[2].1[0], "{links:?} {x}");
    let single = export(project, root).unwrap();
    assert!(self::runs(&self::objects(&single), 3).iter().any(|(text, _)| *text == shown.text()));
}

/// A project PDF may order sheets differently from the Browser. Its references then name and link
/// to its own pages, while a single sheet and the editor keep the Browser's numbers.
#[test]
fn page_references_number_the_exported_pages() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let main = session.project().unwrap().sheet_target();
    let [a, b] = ["A", "B"].map(|name| {
        apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":name}));
        session.project().unwrap().sheets().last().unwrap().target
    });
    for (child, x) in [(b, 20 * GRID_NM), (a, 60 * GRID_NM)] {
        apply(&mut session, crate::hierarchy::PLACE_SHEET, json!({"sheet":main.id(),"child":child.id(),"x_nm":x,"y_nm":20*GRID_NM}));
    }
    for (sheet, name) in [(main, "TO_B"), (b, "TO_B"), (main, "BOTH"), (b, "BOTH"), (a, "BOTH")] {
        let y = if name == "BOTH" { 40 } else { 50 } * GRID_NM;
        apply(&mut session, crate::net_labels::ADD, json!({"sheet":sheet.id(),"name":name,"style":"global","x_nm":40 * GRID_NM,"y_nm":y}));
    }
    apply(&mut session, crate::page_references::SET, json!({"show":true}));
    let project = session.project().unwrap();
    assert_eq!(project.page_order(), [main, a, b]);
    let texts = |bytes: &[u8], page: usize| {
        let objects = objects(bytes);
        let pages = kids(&objects);
        let mut found: Vec<_> = runs(&objects, pages[page]).into_iter().map(|(text, _)| text).filter(|text| text.starts_with('[')).collect();
        found.sort();
        found
    };
    let page = |text: &str| text[1..].split(&['/', ']']).next().unwrap().to_owned();
    let exported = export_project(project).unwrap();
    let on_main = texts(&exported, 0);
    assert_eq!(on_main.len(), 2, "{on_main:?}");
    assert!(on_main.iter().all(|text| page(text) == "2"), "B is page 2 of the PDF: {on_main:?}");
    let on_main = texts(&export(project, main).unwrap(), 0);
    assert_eq!(on_main.iter().map(|text| page(text)).collect::<BTreeSet<_>>(), BTreeSet::from(["2".to_owned(), "3".to_owned()]), "{on_main:?}");
    // The links of TO_B's place and of BOTH's first place go where the number says.
    let objects = objects(&exported);
    let pages = kids(&objects);
    let links = annotations(&objects, pages[0]);
    assert!(links.iter().filter(|(page, _)| *page == pages[1]).count() >= 3 && links.iter().any(|(page, _)| *page == pages[2]), "{links:?}");
}

/// A partly visible annotation is clipped to the media box; a wholly invisible one is omitted.
#[test]
fn link_rectangles_are_clipped_to_paper() {
    let mut page = pdf::Page::new([80., 60.]);
    page.link([30., 90.], [-10., 20.], 1);
    page.link([-20., 5.], [-10., 20.], 1);
    let mut document = pdf::Document::new();
    document.add_page(page);
    document.add_page(pdf::Page::new([80., 60.]));
    let bytes = document.finish(&[]).unwrap();
    let objects = objects(&bytes);
    let pages = kids(&objects);
    assert_eq!(annotations(&objects, pages[0]), [(pages[1], [0., 20., 30., 60.])]);
}
/// A bus label exports the canvas glyph: a heavy stub from its anchor and a width slash across
/// it, with the name as searchable text. An ordinary local label draws neither stroke.
#[test]
fn bus_labels_export_their_stub_and_width_slash() {
    let (mut session, target) = fixture();
    let (x, y) = (80 * GRID_NM, 40 * GRID_NM);
    apply(&mut session, crate::net_labels::ADD, json!({"sheet":target.id(),"name":"D[0..7]","style":"bus","x_nm":x,"y_nm":y}));
    let bytes = export(session.project().unwrap(), target).unwrap();
    let objects = objects(&bytes);
    assert!(runs(&objects, 3).iter().any(|(text, _)| text == "D[0..7]"));
    let page = |dx: i64, dy: i64| ((x + dx) as f64 * PT_PER_NM, (210_000_000 - (y + dy)) as f64 * PT_PER_NM);
    let stroke = |width: i64, a: (f64, f64), b: (f64, f64)| {
        format!("{:.5} w\n{:.5} {:.5} m\n{:.5} {:.5} l\nS\n", width as f64 * PT_PER_NM, a.0, a.1, b.0, b.1)
    };
    let unit = GRID_NM / 10;
    let stub = stroke(3 * STROKE_NM, page(0, 0), page(20 * unit, 0));
    let slash = stroke(STROKE_NM, page(7 * unit, 4 * unit), page(13 * unit, -4 * unit));
    assert!(objects[3].contains(&stub), "the bus stub starts at the anchor");
    assert!(objects[3].contains(&slash), "the width slash crosses the stub");

    let (session, target) = fixture();
    let bytes = export(session.project().unwrap(), target).unwrap();
    let heavy = format!("{:.5} w\n", (3 * STROKE_NM) as f64 * PT_PER_NM);
    assert!(!self::objects(&bytes)[3].contains(&heavy), "ordinary labels draw no bus stub");
}

/// Free sheet text is drawn on its own page at its saved anchor, height and quarter turn, and
/// stays off the pages of other sheets.
#[test]
fn sheet_text_is_drawn_at_its_anchor_height_and_rotation() {
    let (mut session, target) = fixture();
    let id = target.id();
    apply(&mut session, "schematic.place_text", json!({"sheet":id,"text":"Fit before power-up","x_nm":30*GRID_NM,"y_nm":40*GRID_NM}));
    apply(
        &mut session,
        "schematic.place_text",
        json!({"sheet":id,"text":"Turned note","x_nm":80*GRID_NM,"y_nm":40*GRID_NM,"rotation":90,"height_nm":2_540_000}),
    );
    let project = prepare_opened(decode_documents(&encode_documents(session.snapshot().unwrap()).unwrap()).unwrap()).unwrap();
    let bytes = export(&project, target).unwrap();
    let objects = objects(&bytes);
    let runs = text_runs(&objects, 3);
    let (_, flat) = runs.iter().find(|(text, _)| text == "Fit before power-up").expect("upright note is drawn");
    let (_, turned) = runs.iter().find(|(text, _)| text == "Turned note").expect("turned note is drawn");
    let mm = |pt: f64| pt * 25.4 / 72.;
    // Upright: an unrotated matrix; X starts at the anchor.
    assert!((flat[0] - 1.).abs() < 1e-6 && flat[1].abs() < 1e-6, "{flat:?}");
    assert!((mm(flat[4]) - 30. * 1.27).abs() < 0.1, "{flat:?}");
    // A quarter turn counterclockwise on the sheet.
    assert!(turned[0].abs() < 1e-6 && (turned[1] - 1.).abs() < 1e-6, "{turned:?}");
    // Font sizes in points: the 1.27 mm default and the 2.54 mm turned note.
    let content = objects.iter().find(|object| object.contains("Tf")).unwrap();
    for size in [1.27, 2.54] {
        assert!(content.contains(&format!(" {:.5} Tf", size * 72. / 25.4)), "missing {size} mm text: {content}");
    }
    let first = session.project().unwrap().sheets().next().unwrap().target;
    let other = objects_text(&export(&project, first).unwrap());
    assert!(!other.contains("Fit before power-up"));
}

/// Standalone drawings are drawn on their sheet's page with their own width, also below the
/// minimum print stroke: a solid line as one path from end to end, a dashed rectangle as one
/// round-capped path per dash.
#[test]
fn sheet_drawings_are_drawn_with_their_width_and_pattern() {
    let (mut session, target) = fixture();
    let id = target.id();
    let point = |x: i64, y: i64| json!({"x_nm":x * GRID_NM,"y_nm":y * GRID_NM});
    let line = json!({"kind":"line","points":[point(80, 40), point(90, 40)]});
    apply(&mut session, crate::sheet_graphics::ADD, json!({"sheet":id,"shape":line,"stroke_width_nm":300_000}));
    let rectangle = json!({"kind":"rectangle","start":point(20, 30),"end":point(60, 50)});
    apply(&mut session, crate::sheet_graphics::ADD, json!({"sheet":id,"shape":rectangle,"stroke_width_nm":500_000,"style":"dashed"}));
    let thin = json!({"kind":"line","points":[point(80, 60), point(90, 60)]});
    apply(&mut session, crate::sheet_graphics::ADD, json!({"sheet":id,"shape":thin,"stroke_width_nm":10_000}));
    let project = prepare_opened(decode_documents(&encode_documents(session.snapshot().unwrap()).unwrap()).unwrap()).unwrap();
    let bytes = export(&project, target).unwrap();
    let objects = objects(&bytes);
    let page = |x: i64, y: i64| ((x * GRID_NM) as f64 * PT_PER_NM, (210_000_000 - y * GRID_NM) as f64 * PT_PER_NM);
    let ((x1, y1), (x2, y2)) = (page(80, 40), page(90, 40));
    let solid = format!("{:.5} w\n{x1:.5} {y1:.5} m\n{x2:.5} {y2:.5} l\nS\n", 300_000. * PT_PER_NM);
    assert!(objects[3].contains(&solid), "the solid line is one stroke");
    let ((x1, y1), (x2, y2)) = (page(80, 60), page(90, 60));
    let thin = format!("{:.5} w\n{x1:.5} {y1:.5} m\n{x2:.5} {y2:.5} l\nS\n", 10_000. * PT_PER_NM);
    assert!(objects[3].contains(&thin), "a thin drawing keeps its saved width");
    let dashes = project.for_sheet(target).unwrap().graphics()[1].strokes().len();
    assert!(dashes > 10);
    assert_eq!(objects[3].matches(&format!("{:.5} w\n", 500_000. * PT_PER_NM)).count(), dashes, "one path per dash");
    let first = session.project().unwrap().sheets().next().unwrap().target;
    let other = export(&project, first).unwrap();
    assert!(!self::objects(&other)[3].contains(&solid), "drawings stay on their own sheet");
    // Colour print draws them in the note/label ink, then switches to wire ink.
    let colour = export_with_style(&project, target, PrintStyle::Color).unwrap();
    let colour = self::objects(&colour)[3];
    let ink = |[r, g, b]: [u8; 3]| format!("{:.5} {:.5} {:.5} RG\n", f64::from(r) / 255., f64::from(g) / 255., f64::from(b) / 255.);
    let (label, drawing, wire) = (colour.find(&ink(LABEL_INK)).unwrap(), colour.find(&solid).unwrap(), colour.find(&ink(WIRE_INK)).unwrap());
    assert!(label < drawing && drawing < wire, "drawings in label ink before the wires: {colour}");
}

/// Each line of a multi-line note is its own text run where the canvas draws it: one line
/// pitch apart, below the first line upright and to its right at a quarter turn (#897).
#[test]
fn every_line_of_a_multi_line_note_is_drawn() {
    let (mut session, target) = fixture();
    let id = target.id();
    apply(&mut session, "schematic.place_text", json!({"sheet":id,"text":"Upright one\n\nUpright three","x_nm":30*GRID_NM,"y_nm":40*GRID_NM}));
    apply(
        &mut session,
        "schematic.place_text",
        json!({"sheet":id,"text":"Turned one\nTurned two","x_nm":80*GRID_NM,"y_nm":40*GRID_NM,"rotation":90}),
    );
    let project = prepare_opened(decode_documents(&encode_documents(session.snapshot().unwrap()).unwrap()).unwrap()).unwrap();
    let pdf = export(&project, target).unwrap();
    let objects = objects(&pdf);
    let runs = text_runs(&objects, 3);
    let run = |name: &str| runs.iter().find(|(text, _)| text == name).unwrap_or_else(|| panic!("{name} is drawn: {runs:?}")).1;
    let mm = |pt: f64| pt * 25.4 / 72.;
    let pitch = crate::sheet_text::line_pitch_nm(crate::sheet_text::DEFAULT_HEIGHT_NM) as f64 / 1e6;
    let (one, three) = (run("Upright one"), run("Upright three"));
    // PDF y grows upward: the third line is two pitches lower, at the same x.
    assert!((mm(one[5] - three[5]) - 2. * pitch).abs() < 0.01 && (one[4] - three[4]).abs() < 1e-6, "{one:?} {three:?}");
    let (first, second) = (run("Turned one"), run("Turned two"));
    assert!((mm(second[4] - first[4]) - pitch).abs() < 0.01 && (first[5] - second[5]).abs() < 1e-6, "{first:?} {second:?}");
    assert!(!runs.iter().any(|(text, _)| text.contains('\n')), "each line is its own run: {runs:?}");
}

/// The extracted text of the one page an export of a single sheet writes.
fn objects_text(bytes: &[u8]) -> String {
    extract(&objects(bytes), 3)
}

/// Follow page font references to self-contained Type 3 subsets. Each code has an embedded
/// drawing program and a Unicode mapping, with no need for a reader's installed fonts.
fn embedded_fonts(objects: &[&str], page: usize) -> Vec<usize> {
    let resources = objects[page - 1].split_once("/Font << ").unwrap().1.split_once(">>").unwrap().0;
    let words: Vec<_> = resources.split_whitespace().collect();
    assert_eq!(words.len() % 4, 0);
    words
        .as_chunks::<4>()
        .0
        .iter()
        .map(|r| {
            assert_eq!(r[2..], ["0", "R"]);
            let id: usize = r[1].parse().unwrap();
            let font = objects[id - 1];
            assert!(font.starts_with("<< /Type /Font /Subtype /Type3 "));
            let last: usize = font.split_once("/LastChar ").unwrap().1.split_whitespace().next().unwrap().parse().unwrap();
            let programs = font.split_once("/CharProcs << ").unwrap().1.split_once(">>").unwrap().0;
            let map = reference(font, "/ToUnicode ").unwrap();
            let cmap = objects[map - 1];
            assert!(cmap.contains("begincmap"));
            for code in 1..=last {
                let program = reference(programs, &format!("/g{code} ")).unwrap();
                assert!(objects[program - 1].contains(" d1\n"));
                assert!(cmap.contains(&format!("\n<{code:02X}> <")));
            }
            id
        })
        .collect()
}

/// Ordinary project output keeps all page text self-contained, including non-ASCII text
/// resolved from the command-built fixture's frame parameters.
#[test]
fn ordinary_pdf_embeds_searchable_regular_text() {
    let (session, target) = fixture();
    let project = session.project().unwrap();
    let bytes = export_project(project).unwrap();
    let objects = objects(&bytes);
    let pages = kids(&objects);
    assert_eq!(pages.len(), 2);
    for &page in &pages {
        assert!(!embedded_fonts(&objects, page).is_empty());
    }
    let labels = extract(&objects, pages[1]);
    assert!(labels.lines().any(|line| line == "Révision (B)"));
    let bytes = export(project, target).unwrap();
    assert!(!embedded_fonts(&self::objects(&bytes), 3).is_empty());
}

/// Identical glyph-code orders share an indirect font object; reversed code orders are
/// not aliased, even though both subsets draw the same glyphs.
#[test]
fn identical_codebooks_share_embedded_objects() {
    let mut document = pdf::Document::new();
    for text in ["Aµ", "Aµ", "µA"] {
        let mut page = pdf::Page::new([80., 60.]);
        page.text([15., 15.], 4., 0., TextAlign::Start, text).unwrap();
        document.add_page(page);
    }
    let bytes = document.finish(&[]).unwrap();
    let objects = objects(&bytes);
    let pages = kids(&objects);
    let fonts: Vec<_> = pages.iter().map(|&page| embedded_fonts(&objects, page)).collect();
    assert_eq!(fonts[0], fonts[1]);
    assert_ne!(fonts[1], fonts[2]);
    for (page, text) in pages.into_iter().zip(["Aµ", "Aµ", "µA"]) {
        assert_eq!(extract(&objects, page).trim_end(), text);
    }
}

/// Lettering over a Solid rectangle is printed black, then again in white clipped to the
/// rectangle, so exactly the glyphs on the fill turn white; both fill and stroke colour are
/// set because viewers paint Type 3 glyphs with either (#732).
#[test]
fn lettering_on_a_solid_fill_prints_white() {
    use crate::{library_graphics::Geometry, schematic::Shape};
    let (session, target) = fixture();
    let sheet = session.project().unwrap().for_sheet(target).unwrap();
    let symbol = sheet.symbols()[0].clone();
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let text = |x_nm| {
        Shape::Graphic(Graphic {
            geometry: Geometry::Text { at: point(x_nm, 0), text: "IN".into(), height_nm: 1_270_000, rotation: 0, align: TextAlign::Middle },
            stroke_nm: 120_000,
            fill: Fill::None,
        })
    };
    let solid = Shape::Graphic(Graphic {
        geometry: Geometry::Rectangle { min: point(-2_540_000, -2_540_000), max: point(2_540_000, 2_540_000) },
        stroke_nm: 100_000,
        fill: Fill::Solid,
    });
    let covering = Shape::Graphic(Graphic {
        geometry: Geometry::Rectangle { min: point(0, -1_270_000), max: point(1_270_000, 1_270_000) },
        stroke_nm: 100_000,
        fill: Fill::Background,
    });
    let mut page = Drawing::new(sheet.page().unwrap());
    draw_shapes(&mut page, &symbol, vec![text(0), solid, covering], &mut [0; 2]).unwrap();
    let ink = page.pdf.ink();
    let clips: Vec<_> = ink.split("re W n\n").collect();
    assert_eq!(clips.len(), 4, "paper, Solid rectangle, and covering Background clips: {ink}");
    let base = clips[1];
    assert!(base.find("B\nQ\n").unwrap() < base.find("BT\n").unwrap(), "lettering follows the fills: {ink}");
    assert!(!base.contains("1 g 1 G"), "{ink}");
    assert!(clips[2].starts_with("q\n1 g 1 G\nBT\n"), "white lettering inside Solid: {ink}");
    assert!(clips[3].starts_with("BT\n"), "black lettering across the covering Background: {ink}");
}

/// Both entry points stay monochrome by default. Colour adds only print-ink selections to
/// the command-built drawing; extracted content and drawing coordinates must stay identical.
#[test]
fn print_styles_change_ink_not_the_drawing() {
    let (session, target) = fixture();
    let project = session.project().unwrap();
    let mono = export_with_style(project, target, PrintStyle::Monochrome).unwrap();
    let colour = export_with_style(project, target, PrintStyle::Color).unwrap();
    assert_eq!(export(project, target).unwrap(), mono);
    assert_eq!(export_project(project).unwrap(), export_project_with_style(project, PrintStyle::Monochrome).unwrap());
    let mono = objects(&mono);
    let colour = objects(&colour);
    let ink_change = |line: &str| line.ends_with(" RG") || line.ends_with(" rg");
    assert!(mono[3].lines().all(|line| !ink_change(line)));
    let inks: Vec<_> = colour[3].lines().filter(|line| ink_change(line)).collect();
    assert_eq!(inks.len(), 6);
    assert_eq!(inks.iter().map(|line| line.rsplit_once(' ').unwrap().0).collect::<std::collections::BTreeSet<_>>().len(), 3);
    // Compare the stream bodies: the `/Length` headers differ by exactly the added ink lines.
    let body = |object: &str| object.split_once("\nstream\n").unwrap().1.to_owned();
    let (mono_body, colour_body) = (body(mono[3]), body(colour[3]));
    assert!(mono_body.lines().eq(colour_body.lines().filter(|line| !ink_change(line))));
    let length = |object: &str| -> usize { object.split_once("/Length ").unwrap().1.split_once(' ').unwrap().0.parse().unwrap() };
    assert_eq!(length(colour[3]) - length(mono[3]), inks.iter().map(|line| line.len() + 1).sum::<usize>());
    assert_eq!(extract(&mono, 3), extract(&colour, 3));
}

/// A white knockout scopes its paper fill around the path, preserving both the coloured
/// outline and the ink used by the next text object.
#[test]
fn paper_fill_does_not_leak_into_the_next_object() {
    let mut page = pdf::Page::new([80., 60.]);
    page.set_ink([255, 0, 0]);
    page.path([[1., 2.], [3., 2.], [3., 4.]], 1., true, Fill::Background);
    page.text([5., 7.], 2., 0., TextAlign::Start, "After").unwrap();
    let data = page.finish().unwrap();
    let objects = objects(&data);
    let content = objects[3];
    assert!(content.contains("1.00000 0.00000 0.00000 RG\n1.00000 0.00000 0.00000 rg\nq\n1 g\n1.00000 w\n"));
    assert!(content.contains("h\nB\nQ\nBT\n"));
    assert_eq!(extract(&objects, 3).trim_end(), "After");
}

/// White knockout lettering over a Solid fill scopes its paper-white ink so colour print
/// mode restores the active symbol ink rather than leaking black into later text or paths.
#[test]
fn white_knockout_lettering_preserves_color_ink() {
    use crate::{library_graphics::Geometry, schematic::Shape};
    let (session, target) = fixture();
    let sheet = session.project().unwrap().for_sheet(target).unwrap();
    let symbol = sheet.symbols()[0].clone();
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let text = |x_nm, label: &str| {
        Shape::Graphic(Graphic {
            geometry: Geometry::Text { at: point(x_nm, 0), text: label.into(), height_nm: 1_270_000, rotation: 0, align: TextAlign::Middle },
            stroke_nm: 120_000,
            fill: Fill::None,
        })
    };
    let solid =
        Shape::Graphic(Graphic { geometry: Geometry::Circle { center: point(0, 0), radius_nm: 2_540_000 }, stroke_nm: 100_000, fill: Fill::Solid });
    let mut page = Drawing::new(sheet.page().unwrap());
    page.pdf.set_ink(SYMBOL_INK);
    draw_shapes(&mut page, &symbol, vec![solid, text(0, "IN"), text(5_080_000, "OUT")], &mut [0; 2]).unwrap();
    let ink = page.pdf.ink();
    assert!(ink.contains("q\n1 g 1 G\nBT\n"), "{ink}");
    assert!(ink.contains("ET\nQ\nBT\n"), "{ink}");
    assert!(!ink.contains("0 g 0 G"), "{ink}");
    let data = page.pdf.finish().unwrap();
    let objects = objects(&data);
    assert_eq!(extract(&objects, 3).trim_end(), "IN\nOUT");
}

/// Each sheet pin draws its stub into the box from the edge it sits on, and its name past the
/// stub inside the box, whichever edge the pin was moved to and whatever its label direction.
#[test]
fn sheet_pins_draw_into_the_box_from_their_own_edge() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let main = session.project().unwrap().sheet_target();
    apply(&mut session, crate::hierarchy::CREATE_CHILD, json!({"sheet":main.id(),"name":"Child","x_nm":40*GRID_NM,"y_nm":30*GRID_NM}));
    let child = session.project().unwrap().sheets().last().unwrap().target;
    let names = ["LEFT_IN", "RIGHT_IN", "TOP_IN", "BOTTOM_OUT"];
    for (index, name) in names.into_iter().enumerate() {
        let direction = if index == 3 { "output" } else { "input" };
        let y = (10 + 4 * index as i64) * GRID_NM;
        apply(&mut session, crate::hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":name,"direction":direction,"x_nm":10*GRID_NM,"y_nm":y}));
    }
    let project = session.project().unwrap().for_sheet(main).unwrap();
    let block = project.sheet_symbols()[0].clone();
    let size = project.sheet_symbol_size(&block);
    let (x, y, w, h) = (block.at.x_nm, block.at.y_nm, size.x_nm, size.y_nm);
    let ids: Vec<_> = project.sheet_pins(&block).map(|pin| (pin.label.name.clone(), pin.label.id)).collect();
    // Edge point and the inward stub direction for each pin; the bottom pin sits near the right corner.
    let targets = [(x, y + 2 * GRID_NM, 1, 0), (x + w, y + 2 * GRID_NM, -1, 0), (x + 2 * GRID_NM, y, 0, 1), (x + w - 2 * GRID_NM, y + h, 0, -1)];
    for (name, (px, py, _, _)) in names.into_iter().zip(targets) {
        let pin = ids.iter().find(|(n, _)| n == name).unwrap().1;
        apply(
            &mut session,
            crate::hierarchy::MOVE_SHEET_PIN,
            json!({"sheet":main.id(),"id":format!("sheet-symbol-{}",block.id),"pin":format!("label-{pin}"),"x_nm":px,"y_nm":py}),
        );
    }
    let project = session.project().unwrap().for_sheet(main).unwrap();
    let [top_left, bottom_right] = project.page().unwrap().corners();
    let page = |px: i64, py: i64| ((px - top_left.x_nm) as f64 * PT_PER_NM, (bottom_right.y_nm - py) as f64 * PT_PER_NM);
    let bytes = export(&project, main).unwrap();
    let objects = objects(&bytes);
    let pages = kids(&objects);
    let ink = objects[reference(objects[pages[0] - 1], "/Contents ").unwrap() - 1];
    let runs = runs(&objects, pages[0]);
    let (left, top) = page(x, y);
    let (right, bottom) = page(x + w, y + h);
    for (name, (px, py, ix, iy)) in names.into_iter().zip(targets) {
        let (a, b) = (page(px, py), page(px + ix * GRID_NM, py + iy * GRID_NM));
        let stub = format!("{:.5} {:.5} m\n{:.5} {:.5} l\nS\n", a.0, a.1, b.0, b.1);
        assert!(ink.contains(&stub), "{name} stub does not run into the box from its edge");
        let (_, [tx, ty]) = runs.iter().find(|(text, _)| text == name).unwrap();
        assert!(*tx > left && *tx < right && *ty > bottom && *ty < top, "{name} text is outside the box");
        match (ix, iy) {
            (1, 0) => assert!(*tx >= b.0, "{name} text overlaps its stub"),
            (-1, 0) => assert!(*tx < b.0, "{name} text overlaps its stub"),
            (0, 1) => assert!(*ty < b.1 && *tx >= b.0, "{name} text is not below its stub, toward the far side"),
            _ => assert!(*ty > b.1 && *tx < b.0, "{name} text is not above its stub, toward the far side"),
        }
    }
}

/// A searchable blank subset must never supply the visible glyphs of a later page.
#[test]
fn blank_and_visible_font_subsets_stay_distinct_across_pages() {
    let mut doc = pdf::Document::new();
    for visible in [false, true, false] {
        let mut page = pdf::Page::new([80., 60.]);
        if visible {
            page.text([15., 15.], 4., 0., TextAlign::Start, "RESET").unwrap();
        } else {
            page.searchable_text([15., 15.], 4., 0., TextAlign::Start, "RESET").unwrap();
        }
        doc.add_page(page);
    }
    let bytes = doc.finish(&[]).unwrap();
    let objects = objects(&bytes);
    let pages = kids(&objects);
    let fonts: Vec<_> = pages.iter().map(|&page| embedded_fonts(&objects, page)).collect();
    assert_ne!(fonts[0], fonts[1]);
    assert_eq!(fonts[0], fonts[2]);
    for page in pages {
        assert_eq!(extract(&objects, page).trim_end(), "RESET");
    }
}

/// All field views omit an empty resolved value and bound the complete displayed string.
#[test]
fn field_display_shares_empty_and_bounded_caption_rules() {
    let (mut session, target) = fixture();
    for (name, value) in
        [("LongA", "A".repeat(1000)), ("LongB", "B".repeat(1000)), ("LongC", "C".repeat(48)), ("Long", "${LongA}${LongB}${LongC}".into())]
    {
        apply(&mut session, crate::parameters::SET, json!({"scope":"project","name":name,"value":value}));
    }
    let project = session.project().unwrap().for_sheet(target).unwrap();
    let symbol = &project.symbols()[0];
    let layout = Layout { visible: true, show_name: true, ..Layout::default() };
    let display = |name, value| crate::schematic::fields::shown_text(Some(&project), symbol, &layout, name, value);
    assert_eq!(display("Manufacturer", "${Missing}").as_deref(), Some("Manufacturer: ${Missing}"));
    assert_eq!(display("Manufacturer", "@project.DrawnBy"), None);
    assert_eq!(display("N", "${Long}").as_deref(), Some("N: ${Long}"));
    assert_eq!(display("${PROJECTNAME}", "x"), Some(format!("{}: x", project.name)));
}

/// At the minimum note height, formatted strokes retain their proportional width in the PDF.
#[test]
fn small_formatted_notes_keep_their_proportional_pdf_strokes() {
    let (mut session, target) = fixture();
    let height = 100_000;
    apply(
        &mut session,
        crate::sheet_text::ADD,
        json!({"sheet":target.id(),"text":"~{RESET}","x_nm":30*GRID_NM,"y_nm":40*GRID_NM,"height_nm":height}),
    );
    let bytes = export(session.project().unwrap(), target).unwrap();
    let objects = objects(&bytes);
    let width = format!("{:.5} w", pt(height / 8));
    assert!(vector_ink(&objects, 3).iter().flat_map(|ink| ink.lines()).any(|line| line == width));
    assert!(extract(&objects, 3).lines().any(|line| line == "RESET"));
}
