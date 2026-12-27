use super::*;
use crate::schematic_pdf::tests::{kids, objects};

/// Run the command and decode its PDF.
fn pdf(s: &mut Session, params: Value) -> (Value, Vec<u8>) {
    let reply = s.execute(EXPORT_PDF, &params).unwrap();
    assert_eq!(reply["file"]["encoding"], "base64");
    let bytes = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    (reply, bytes)
}

/// Every sheet by default, one addressed sheet, and either print style give the writer's own
/// documents under a name that says which, and nothing is edited.
#[test]
fn the_command_draws_all_sheets_or_one_in_either_style() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Power stage"})).unwrap();
    let revision = s.revision();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Inputs","expected_revision":revision})).unwrap();
    s.apply(
        crate::PLACE_RESISTOR,
        &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision(),"sheet":s.project().unwrap().sheets().next().unwrap().target.sheet}),
    )
    .unwrap();
    let revision = s.revision();

    let (all, bytes) = pdf(&mut s, json!({}));
    assert_eq!((all["pages"].as_u64(), kids(&objects(&bytes)).len()), (Some(2), 2));
    assert!(all["file"]["name"].as_str().unwrap().ends_with("-Schematic.pdf"), "{}", all["file"]["name"]);
    assert_eq!(bytes, export_project_with_style(s.project().unwrap(), PrintStyle::Monochrome).unwrap());

    let inputs = s.project().unwrap().sheets().find(|sheet| sheet.name == "Inputs").unwrap().target;
    let (one, sheet) = pdf(&mut s, json!({"sheet":inputs.sheet}));
    assert_eq!(one["pages"], 1);
    assert!(one["file"]["name"].as_str().unwrap().ends_with("-Inputs.pdf"), "{}", one["file"]["name"]);
    assert_eq!(sheet, export_with_style(s.project().unwrap(), inputs, PrintStyle::Monochrome).unwrap());

    let (_, color) = pdf(&mut s, json!({"style":"color"}));
    assert_ne!(color, bytes);
    assert_eq!(pdf(&mut s, json!({"style":"monochrome"})).1, bytes);
    assert_eq!(s.revision(), revision);

    for params in [json!({"style":"sepia"}), json!({"sheet":uuid::Uuid::from_u128(9)})] {
        assert!(s.execute(EXPORT_PDF, &params).is_err(), "{params}");
    }
}

/// Base crosses out its do-not-populate part. A variant crosses out what it leaves off, prints
/// its own value, also where a text note refers to it, and is named on the page and in the file.
#[test]
fn a_variant_crosses_out_what_it_does_not_fit_and_prints_its_values() {
    use crate::{CREATE_VARIANT, SET_VARIANT_OVERRIDES, SET_VARIANT_POPULATION, schematic_pdf::tests::text_runs};
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Power stage"})).unwrap();
    let apply = |s: &mut Session, command: &str, mut params: Value| {
        params["expected_revision"] = json!(s.revision());
        s.apply(command, &params).unwrap();
    };
    for x_nm in [0, 20_320_000] {
        apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":x_nm,"y_nm":0}));
    }
    let parts: Vec<_> = s.project().unwrap().components().map(|part| part.id()).collect();
    let second = s.project().unwrap().components().nth(1).unwrap().reference().to_owned();
    apply(&mut s, crate::sheet_text::ADD, json!({"text":format!("Load ${{{second}:VALUE}}"),"x_nm":0,"y_nm":20_320_000}));
    let variant = uuid::Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0001);
    apply(&mut s, CREATE_VARIANT, json!({"variant":variant,"name":"Lite"}));
    let plain = pdf(&mut s, json!({})).1;
    let (named, all_fitted) = pdf(&mut s, json!({"variant":variant}));
    assert!(named["file"]["name"].as_str().unwrap().ends_with("-Schematic-Lite.pdf"), "{}", named["file"]["name"]);

    apply(&mut s, SET_VARIANT_POPULATION, json!({"variant":variant,"population":{parts[0].clone():false}}));
    apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":variant,"overrides":{parts[1].clone():{"value":"4.7k"}}}));
    let lite = pdf(&mut s, json!({"variant":variant})).1;
    let texts = |bytes: &[u8]| -> Vec<String> {
        let objects = objects(bytes);
        text_runs(&objects, kids(&objects)[0]).into_iter().map(|(text, _)| text).collect()
    };
    let has = |bytes: &[u8], text: &str| texts(bytes).iter().any(|line| line.contains(text));
    let width = format!("{:.5} w", super::super::CROSS_NM as f64 * super::super::PT_PER_NM);
    let crosses = |bytes: &[u8]| String::from_utf8_lossy(bytes).matches(&width).count();
    assert_eq!([&plain, &all_fitted, &lite].map(|bytes| crosses(bytes)), [0, 0, 2], "two lines cross out one part");
    assert!(has(&lite, "Variant: Lite. Crossed-out parts are not fitted."));
    assert!(has(&all_fitted, "Variant: Lite.") && !has(&all_fitted, "Crossed-out"));
    assert!(has(&lite, "4.7k") && !has(&plain, "4.7k") && !has(&plain, "Variant"));
    assert!(has(&lite, "Load 4.7k") && has(&plain, "Load "), "the note resolves through the variant: {:?}", texts(&lite));
    assert_eq!(pdf(&mut s, json!({})).1, plain, "Base is drawn as before");
}

/// The Rust renderers refuse a variant of another project rather than apply its choices to
/// parts that happen to share ordinals.
#[test]
fn a_variant_of_another_project_is_refused() {
    let project = |variant: Option<uuid::Uuid>| {
        let mut s = Session::default();
        s.apply("project.new", &json!({"name":"Power stage"})).unwrap();
        s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        if let Some(variant) = variant {
            s.apply(crate::CREATE_VARIANT, &json!({"variant":variant,"name":"Lite","expected_revision":s.revision()})).unwrap();
        }
        s
    };
    let id = uuid::Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0003);
    let (owner, other) = (project(Some(id)), project(None));
    let variant = owner.project().unwrap().usable_variant(id).unwrap();
    let print = Print { style: PrintStyle::Monochrome, variant: Some(variant) };
    assert_eq!(export_project_with_style(other.project().unwrap(), print).unwrap_err(), PdfError::UnusableVariant);
    let sheet = other.project().unwrap().sheet_target();
    assert_eq!(export_with_style(other.project().unwrap(), sheet, print).unwrap_err(), PdfError::UnusableVariant);
    assert!(export_project_with_style(owner.project().unwrap(), print).is_ok());
}

/// On A4 portrait the title block leaves little room beside it, so a long build note wraps at
/// spaces into lines that start at the same place, the last lowest, while a short note on the
/// same page stays one line.
#[test]
fn a_long_build_note_keeps_clear_of_the_title_block() {
    use crate::{CREATE_VARIANT, SET_VARIANT_POPULATION, schematic_pdf::tests::text_runs};
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Power stage"})).unwrap();
    let apply = |s: &mut Session, command: &str, mut params: Value| {
        params["expected_revision"] = json!(s.revision());
        s.apply(command, &params).unwrap();
    };
    apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let sheet = s.project().unwrap().sheet_target();
    apply(&mut s, crate::sheets::page::SET_PAGE, json!({"sheet":sheet.id(),"paper":"a4","orientation":"portrait"}));
    let part = s.project().unwrap().components().next().unwrap().id();
    let runs = |s: &mut Session, variant: uuid::Uuid| {
        let bytes = pdf(s, json!({"variant":variant})).1;
        let objects = objects(&bytes);
        text_runs(&objects, kids(&objects)[0])
    };
    let (short, long) = (uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2));
    apply(&mut s, CREATE_VARIANT, json!({"variant":short,"name":"Lite"}));
    apply(&mut s, CREATE_VARIANT, json!({"variant":long,"name":"W".repeat(80)}));
    for variant in [short, long] {
        apply(&mut s, SET_VARIANT_POPULATION, json!({"variant":variant,"population":{part.clone():false}}));
    }
    let at =
        |runs: &[(String, [f64; 6])], start: &str| runs.iter().find(|(text, _)| text.starts_with(start)).map(|(_, matrix)| [matrix[4], matrix[5]]);
    assert!(at(&runs(&mut s, short), "Variant: Lite. Crossed-out parts are not fitted.").is_some(), "one line");
    let long = runs(&mut s, long);
    let lines =
        ["Variant:", "WWWW", "Crossed-out parts are not fitted."].map(|start| at(&long, start).unwrap_or_else(|| panic!("{start}: {long:?}")));
    assert!(lines.iter().all(|line| (line[0] - lines[0][0]).abs() < 1e-3), "{lines:?}");
    assert!(lines[0][1] > lines[1][1] && lines[1][1] > lines[2][1], "the last line is lowest: {lines:?}");
}

/// Points per millimetre.
const MM: f64 = 72. / 25.4;

/// Each text run on `page`: its text, start point and font size, in points.
fn sized_runs(objects: &[&str], page: usize) -> Vec<SizedRun> {
    use crate::schematic_pdf::tests::{reference, text_runs};
    let contents = reference(objects[page - 1], "/Contents ").unwrap();
    let (mut sizes, mut size) = (Vec::new(), None);
    for line in objects[contents - 1].lines() {
        if line == "ET" {
            sizes.push(size.take().unwrap());
        } else if let Some((font, _)) = line.split_once(" Tf <") {
            size.get_or_insert_with(|| font.split_whitespace().nth(1).unwrap().parse::<f64>().unwrap());
        }
    }
    text_runs(objects, page).into_iter().zip(sizes).map(|((text, matrix), size)| (text, [matrix[4], matrix[5]], size)).collect()
}

/// Print one A4 landscape sheet named `name` in colour and return the Default title block's
/// title and Sheet-cell runs, each with its text, its size in millimetres and whether it ends
/// inside the block's right edge as measured in the PDF font.
fn title_and_sheet_cell(name: &str) -> [(String, f64, bool); 2] {
    title_block(name, None).0
}

/// A title-block cell as printed: its text, its size in millimetres, and whether it ends inside
/// the block.
type Cell = (String, f64, bool);
/// A text run as printed: its text, its position and its size, in PDF units.
type SizedRun = (String, [f64; 2], f64);

/// As [`title_and_sheet_cell`], with the sheet's Title parameter set to `title` when given. Also
/// returns every text run on the page and the page's content stream.
fn title_block(name: &str, title: Option<&str>) -> ([Cell; 2], Vec<SizedRun>, String) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Monitor"})).unwrap();
    let sheet = s.project().unwrap().sheet_target();
    let mut commands = vec![
        (crate::sheets::page::SET_PAGE, json!({"sheet":sheet.id(),"paper":"a4","orientation":"landscape"})),
        (crate::sheets::RENAME_SHEET, json!({"sheet":sheet.id(),"name":name})),
    ];
    if let Some(title) = title {
        commands.push((crate::parameters::SET, json!({"scope":"sheet","sheet":sheet.id(),"name":"Title","value":title})));
    }
    for (command, mut params) in commands {
        params["expected_revision"] = json!(s.revision());
        s.apply(command, &params).unwrap();
    }
    let bytes = pdf(&mut s, json!({"style":"color"})).1;
    let objects = objects(&bytes);
    let page = kids(&objects)[0];
    let runs = sized_runs(&objects, page);
    let contents = crate::schematic_pdf::tests::reference(objects[page - 1], "/Contents ").unwrap();
    let mut measure = crate::schematic_pdf::pdf::Page::new([1., 1.]);
    // The block's right edge is 10 mm inside the paper's; anchors sit at mid height.
    let mut cell = |x_mm: f64, y_mm: f64| {
        let (text, [x, _], size) = runs
            .iter()
            .find(|(_, [x, y], size)| (x - x_mm * MM).abs() < 1e-3 && (y + size / 2. - y_mm * MM).abs() < 1e-3)
            .unwrap_or_else(|| panic!("{runs:?}"))
            .clone();
        let inside = x + measure.text_width(size, &text).unwrap() <= (297. - 10.) * MM + 1e-6;
        (text, size / MM, inside)
    };
    let cells = [cell(297. - 128., 34.5), cell(297. - 49., 27.5)];
    (cells, runs, objects[contents - 1].to_owned())
}

/// The `/ActualText` value that makes readers search and copy `text`.
fn actual_text(text: &str) -> String {
    format!("/ActualText <FEFF{}>", text.encode_utf16().map(|unit| format!("{unit:04X}")).collect::<String>())
}

/// A sheet name too long for the title block at full size prints smaller in both the title and
/// the Sheet cell, staying inside the block (#2062).
#[test]
fn a_long_sheet_name_prints_smaller_inside_the_title_block() {
    let name = "Input protection, filtering and status monitoring";
    let [title, sheet] = title_and_sheet_cell(name);
    assert!(title.0 == name && title.1 < 3.5 - 1e-3 && title.2, "{title:?}");
    assert!(sheet.0.starts_with("Input protection") && sheet.1 < 1.8 - 1e-3 && sheet.2, "{sheet:?}");
}

/// A name that fits prints at the template's sizes as typed.
#[test]
fn a_short_sheet_name_keeps_its_title_block_size() {
    let [title, sheet] = title_and_sheet_cell("Power");
    assert!(title.0 == "Power" && (title.1 - 3.5).abs() < 1e-3 && title.2, "{title:?}");
    assert!(sheet.0 == "Power" && (sheet.1 - 1.8).abs() < 1e-3 && sheet.2, "{sheet:?}");
}

/// A name without spaces too long even at the smallest size is cut with an ellipsis and stays
/// inside the title block.
#[test]
fn an_endless_sheet_name_is_shortened_with_an_ellipsis() {
    let [title, sheet] = title_and_sheet_cell(&"W".repeat(120));
    for ((text, size, inside), smallest) in [(title, 2.1), (sheet, 1.08)] {
        assert!(text.starts_with("WWW") && text.ends_with("W…") && inside, "{text}");
        assert!((size - smallest).abs() < 1e-3, "{text} at {size} mm");
    }
}

/// A shortened value still searches and copies whole: its printed prefix stands for the full
/// value through `/ActualText`. A value that fits prints with no such span.
#[test]
fn a_shortened_title_block_value_searches_as_the_whole_value() {
    let name = "W".repeat(120);
    let (_, _, contents) = title_block(&name, None);
    assert!(contents.contains(&actual_text(&name)), "{contents}");
    assert!(!title_block("Power", None).2.contains("/ActualText"));
}

/// A Title whose markup is left unmatched once reduced to its visible characters is shortened as
/// those literal characters print, so the printed prefix and ellipsis stay inside the block.
#[test]
fn a_shortened_title_with_markup_is_measured_as_printed() {
    let title = format!("~{{_}}{{{}}}", "i".repeat(300));
    let ([(text, size, inside), _], _, contents) = title_block("Power", Some(&title));
    assert!(text.starts_with("_{iii") && text.ends_with('…') && inside, "{text} at {size} mm");
    assert!((size - 2.1).abs() < 1e-3, "{text} at {size} mm");
    assert!(contents.contains(&actual_text(&format!("_{{{}}}", "i".repeat(300)))));
}

/// A multiline Title is measured by its widest printed line: line breaks and the trailing empty
/// lines the writer skips take no room, so lines that fit keep the template's size.
#[test]
fn a_multiline_title_that_fits_keeps_its_size() {
    let title = format!("{}\nSecond line{}", "W".repeat(20), "\n".repeat(100));
    let ([(text, size, inside), _], runs, contents) = title_block("Power", Some(&title));
    assert!(text == "W".repeat(20) && (size - 3.5).abs() < 1e-3 && inside, "{text} at {size} mm");
    assert!(runs.iter().any(|(text, _, size)| text == "Second line" && (size / MM - 3.5).abs() < 1e-3), "{runs:?}");
    assert!(!contents.contains("/ActualText"));
}

/// The sheet Title that refers to a part prints the variant's value, as the part's own Value field
/// does. A net label name that refers to a part keeps the authored value: it names the net, and a
/// literal label elsewhere with the authored name is still the same net.
#[test]
fn the_frame_resolves_through_the_variant_and_labels_keep_net_names() {
    use crate::{CREATE_VARIANT, SET_VARIANT_OVERRIDES, schematic_pdf::tests::text_runs};
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Power stage"})).unwrap();
    let apply = |s: &mut Session, command: &str, mut params: Value| {
        params["expected_revision"] = json!(s.revision());
        s.apply(command, &params).unwrap();
    };
    apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let (part, reference) = s.project().unwrap().components().next().map(|part| (part.id(), part.reference().to_owned())).unwrap();
    let sheet = s.project().unwrap().sheet_target();
    apply(&mut s, crate::sheets::page::SET_PAGE, json!({"sheet":sheet.id(),"paper":"a4","orientation":"landscape"}));
    apply(&mut s, crate::net_labels::ADD, json!({"name":format!("N_${{{reference}:VALUE}}"),"style":"local","x_nm":0,"y_nm":20_320_000}));
    apply(&mut s, crate::parameters::SET, json!({"scope":"sheet","sheet":sheet.id(),"name":"Title","value":format!("Load ${{{reference}:VALUE}}")}));
    let variant = uuid::Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0004);
    apply(&mut s, CREATE_VARIANT, json!({"variant":variant,"name":"Lite"}));
    apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":variant,"overrides":{part.clone():{"value":"4.7k"}}}));
    let texts = |s: &mut Session, params: Value| -> Vec<String> {
        let bytes = pdf(s, params).1;
        let objects = objects(&bytes);
        text_runs(&objects, kids(&objects)[0]).into_iter().map(|(text, _)| text).collect()
    };
    let (plain, lite) = (texts(&mut s, json!({})), texts(&mut s, json!({"variant":variant})));
    assert!(lite.iter().any(|line| line.contains("Load 4.7k")), "{lite:?}");
    assert!(!plain.iter().any(|line| line.contains("Load 4.7k")), "{plain:?}");
    let net = s.project().unwrap().resolved_net_name(&format!("N_${{{reference}:VALUE}}")).into_owned();
    assert!(net.starts_with("N_") && !net.contains("${") && net != "N_4.7k", "{net}");
    for texts in [&plain, &lite] {
        assert!(texts.iter().any(|line| line.contains(&net)), "{net}: {texts:?}");
        assert!(!texts.iter().any(|line| line.contains("N_4.7k")), "{texts:?}");
    }
}

/// A power symbol whose Value refers to a part names its net, so a variant prints the authored
/// value there, as on a net label, while the part's own Value field prints the variant's value.
#[test]
fn a_power_symbol_keeps_its_authored_net_name_in_a_variant() {
    use crate::{CREATE_VARIANT, PLACE_SYMBOL, SET_VARIANT_OVERRIDES, library::sources::symbol_digest, schematic_pdf::tests::text_runs};
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Power stage"})).unwrap();
    let apply = |s: &mut Session, command: &str, mut params: Value| {
        params["expected_revision"] = json!(s.revision());
        s.apply(command, &params).unwrap();
    };
    apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let (part, reference) = s.project().unwrap().components().next().map(|part| (part.id(), part.reference().to_owned())).unwrap();
    let sheet = s.project().unwrap().sheet_target();
    let gnd = s.libraries().latest_symbol("power", "gnd").unwrap();
    let digest = symbol_digest(&gnd).unwrap();
    let name = format!("${{{reference}:VALUE}}");
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({"sheet":sheet.id(),"library":"power","definition":"gnd","definition_revision":gnd.revision(),
            "definition_digest":digest,"value":name,"x_nm":20_320_000,"y_nm":20_320_000}),
    );
    let variant = uuid::Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0005);
    apply(&mut s, CREATE_VARIANT, json!({"variant":variant,"name":"Lite"}));
    apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":variant,"overrides":{part.clone():{"value":"4.7k"}}}));
    let net = s.project().unwrap().resolved_net_name(&name).into_owned();
    assert!(!net.contains("${") && net != "4.7k", "{net}");
    let bytes = pdf(&mut s, json!({"variant":variant})).1;
    let objects = objects(&bytes);
    let lite: Vec<String> = text_runs(&objects, kids(&objects)[0]).into_iter().map(|(text, _)| text).collect();
    assert!(lite.iter().any(|line| line.trim() == net), "the marker prints the authored net name {net}: {lite:?}");
    assert!(lite.iter().filter(|line| line.trim() == "4.7k").count() <= 1, "only the resistor prints the variant value: {lite:?}");
}

/// A variant that overrides a power marker's own literal Value does not rename its net: the
/// marker still prints the authored GND.
#[test]
fn a_variant_override_on_a_power_marker_keeps_its_authored_net_name() {
    use crate::{CREATE_VARIANT, PLACE_SYMBOL, SET_VARIANT_OVERRIDES, library::sources::symbol_digest, schematic_pdf::tests::text_runs};
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Power stage"})).unwrap();
    let apply = |s: &mut Session, command: &str, mut params: Value| {
        params["expected_revision"] = json!(s.revision());
        s.apply(command, &params).unwrap();
    };
    let sheet = s.project().unwrap().sheet_target();
    let gnd = s.libraries().latest_symbol("power", "gnd").unwrap();
    let digest = symbol_digest(&gnd).unwrap();
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({"sheet":sheet.id(),"library":"power","definition":"gnd","definition_revision":gnd.revision(),
            "definition_digest":digest,"value":"GND","x_nm":20_320_000,"y_nm":20_320_000}),
    );
    let marker = s.project().unwrap().components().next().map(|part| part.id()).unwrap();
    let variant = uuid::Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0006);
    apply(&mut s, CREATE_VARIANT, json!({"variant":variant,"name":"Lite"}));
    apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":variant,"overrides":{marker:{"value":"VCC"}}}));
    let bytes = pdf(&mut s, json!({"variant":variant})).1;
    let objects = objects(&bytes);
    let lite: Vec<String> = text_runs(&objects, kids(&objects)[0]).into_iter().map(|(text, _)| text).collect();
    assert!(lite.iter().any(|line| line.trim() == "GND"), "the marker prints its authored net name: {lite:?}");
    assert!(!lite.iter().any(|line| line.trim() == "VCC"), "the variant override does not rename the net: {lite:?}");
}

/// The build note prints a variant name as typed, even one that would read as text markup.
#[test]
fn the_build_note_prints_the_variant_name_as_typed() {
    use crate::{CREATE_VARIANT, schematic_pdf::tests::text_runs};
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Power stage"})).unwrap();
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let variant = uuid::Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0005);
    s.apply(CREATE_VARIANT, &json!({"variant":variant,"name":"_{}","expected_revision":s.revision()})).unwrap();
    let bytes = pdf(&mut s, json!({"variant":variant})).1;
    let objects = objects(&bytes);
    let runs = text_runs(&objects, kids(&objects)[0]);
    assert!(runs.iter().any(|(text, _)| text == "Variant: _{}."), "{runs:?}");
}
