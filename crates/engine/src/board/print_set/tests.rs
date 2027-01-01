use super::*;
use crate::{
    board::{
        drc::tests::outline,
        setup::{LayerPurpose, Side},
        track::tests::{copper_layers, view},
    },
    persistence::{Documents, ENTRY_POINT, decode_documents, decode_packed, encode_documents, encode_packed},
    schematic::Point,
    schematic_pdf::tests::{kids, objects, text_runs, vector_ink},
};

mod render;

const ID: Uuid = Uuid::from_u128(0x51);
const FORMAT: &str = "pcbcraft-project/91";
/// PDF points per board millimetre at 1:1.
const POINTS_PER_MM: f64 = 72. / 25.4;
/// The A4 landscape drawing area: the paper less 36 pt margins and the 104 pt title block with
/// its 12 pt gap.
const AREA: [f64; 2] = [841.89 - 72., 595.28 - 72. - 116.];

/// Keep fixture edits subject to ordinary revision checks.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// Place a 0402 resistor through the schematic, assignment and placement commands, on `side`.
fn add_resistor(s: &mut Session, schematic_x: i64, at: Point, side: &str) {
    apply(s, crate::PLACE_RESISTOR, json!({"x_nm":schematic_x,"y_nm":0}));
    let part = s.project().unwrap().components().last().unwrap().id();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    apply(
        s,
        crate::ASSIGN_FOOTPRINT,
        json!({"component":part,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,
            "mapping":{"1":"1","2":"2"}}),
    );
    apply(s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":part,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    let footprint = view(s).footprint_ids().last().unwrap();
    apply(s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":0,"side":side}));
}

/// The layers the tests name.
struct Layers {
    front: Uuid,
    back: Uuid,
    silk: Uuid,
    notes: Uuid,
}

/// The outlined 30 x 40 mm board (-5..25 x -5..35 mm) with R1 on top at x = 5 mm, R2 on the
/// bottom at x = 15 mm, a 20 mm line of 0.15 mm top silkscreen at y = 30 mm and an added User
/// layer, in a project named "Print".
fn fixture() -> (Session, Layers) {
    board_with_parts(outline, [5_000_000, 15_000_000])
}

fn board_with_parts(draw_outline: impl FnOnce(&mut Session), [front_x, back_x]: [i64; 2]) -> (Session, Layers) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Print","create_board":true})).unwrap();
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let setup = view(&s).setup().unwrap().with_added_technical_layer("Assembly notes".into(), LayerPurpose::User, None).unwrap();
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"setup":setup}));
    draw_outline(&mut s);
    add_resistor(&mut s, 0, Point { x_nm: front_x, y_nm: 10_000_000 }, "front");
    add_resistor(&mut s, 10_000_000, Point { x_nm: back_x, y_nm: 20_000_000 }, "back");
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let layers = view(&s).layers();
    let silk = layers.iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Front)).unwrap().id;
    let notes = layers.iter().find(|layer| layer.purpose == LayerPurpose::User).unwrap().id;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    apply(&mut s, crate::ADD_DRAWING, json!({"layer":silk,"points":[p(0,30_000_000),p(20_000_000,30_000_000)],"closed":false,"stroke_nm":150_000}));
    (s, Layers { front, back, silk, notes })
}

/// The proof set: top copper and top silkscreen at 1:1, then bottom copper fitted and mirrored.
fn two_pages(s: &Session, layers: &Layers) -> Value {
    let board = s.project().unwrap().board_target().unwrap().board;
    json!({"name":"Review set","pages":[
        {"id":"00000000-0000-4000-8000-0000000000a1","board":board,"mirrored":false,"paper":"a4","orientation":"landscape","presentation":{"mode":"colour","line_weight_nm":180000},"layers":[layers.front,layers.silk],"side":"top","scale":"1:1",
            "title_block":{"title":"Top copper and silkscreen","revision":"B","notes":"Actual size"}},
        {"id":"00000000-0000-4000-8000-0000000000a2","board":board,"mirrored":true,"paper":"a4","orientation":"landscape","presentation":{"mode":"colour","line_weight_nm":180000},"layers":[layers.back],"side":"bottom","scale":"fit","title_block":{"title":"Bottom copper"}}
    ]})
}

/// Edit a print set at the current revision.
fn set(s: &mut Session, id: Uuid, content: &Value) -> Result<u64, CommandError> {
    s.apply(SET_PRINT_SET, &json!({"print_set":id,"content":content,"expected_revision":s.revision()}))
}

/// Export through the public command and decode the returned file.
fn export(s: &mut Session, id: Uuid) -> Result<(Value, Vec<u8>), CommandError> {
    let reply = s.execute(EXPORT_PRINT_SET, &json!({"print_set":id}))?;
    assert_eq!(reply["file"]["encoding"], "base64");
    let bytes = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    Ok((reply, bytes))
}

/// The stroking colour operands `set_ink` writes for `rgb`.
fn ink(rgb: [u8; 3]) -> String {
    let [r, g, b] = rgb.map(|channel| f64::from(channel) / 255.);
    format!("{r:.5} {g:.5} {b:.5}")
}

/// One painted path of a page's vector content, read from the content stream.
#[derive(Debug)]
struct Painted {
    ink: String,
    width: f64,
    points: Vec<[f64; 2]>,
    op: String,
}

/// Read each painted path with the stroking colour and line width in force when it is painted.
fn painted(objects: &[&str], page: usize) -> Vec<Painted> {
    let mut out = Vec::new();
    let (mut colour, mut width, mut points) = (ink([0, 0, 0]), 0., Vec::new());
    for line in vector_ink(objects, page).concat().lines() {
        if let Some(rgb) = line.strip_suffix(" RG") {
            colour = rgb.to_owned();
        } else if let Some(w) = line.strip_suffix(" w") {
            width = w.parse().unwrap();
        } else if let Some(at) = line.strip_suffix(" m").or_else(|| line.strip_suffix(" l")) {
            let [x, y] = at.split_whitespace().map(|n| n.parse::<f64>().unwrap()).collect::<Vec<_>>()[..] else { panic!("{line}") };
            points.push([x, y]);
        } else if matches!(line, "S" | "B" | "f*") {
            out.push(Painted { ink: colour.clone(), width, points: std::mem::take(&mut points), op: line.to_owned() });
        }
    }
    out
}

#[test]
fn selected_polygon_copper_only_strokes_positive_widths() {
    use crate::board::definition::{POLYGON_PAD_FORMAT, PadShape};

    let (mut s, layers) = fixture();
    let mut snapshot = s.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    for definition in board.definitions.values_mut() {
        let definition = Arc::make_mut(definition);
        definition.format = POLYGON_PAD_FORMAT.into();
        for (pad, stroke_nm) in definition.pads.iter_mut().zip([0, 100_000]) {
            let points = [Point { x_nm: -150_000, y_nm: -150_000 }, Point { x_nm: 150_000, y_nm: -150_000 }, Point { x_nm: 0, y_nm: 150_000 }];
            pad.shape = PadShape::Polygon { points: points.into(), stroke_nm };
            pad.corner_radius_nm = 0;
            pad.update_polygon_envelope();
        }
    }
    s.open_snapshot(snapshot);
    let content = two_pages(&s, &layers);
    set(&mut s, ID, &content).unwrap();
    let (_, bytes) = export(&mut s, ID).unwrap();
    let parts = objects(&bytes);
    let paths = painted(&parts, kids(&parts)[0]);
    let red = ink([200, 30, 30]);
    let pads: Vec<_> = paths.iter().filter(|path| path.ink == red).collect();
    assert_eq!(pads.len(), 2);
    assert!(pads.iter().any(|pad| pad.op == "f*"), "fill only: {pads:?}");
    let stroked = pads.iter().find(|pad| pad.op == "B").unwrap();
    close(stroked.width, 0.1 * POINTS_PER_MM, "polygon stroke at 1:1");
}

/// The width and height of the points' bounding box.
fn extent(points: &[[f64; 2]]) -> [f64; 2] {
    let span = |axis: usize| {
        let values = points.iter().map(|point| point[axis]);
        values.clone().fold(f64::MIN, f64::max) - values.fold(f64::MAX, f64::min)
    };
    [span(0), span(1)]
}

/// The mean X of every point painted in `colour`.
fn mean_x(paths: &[Painted], colour: &str) -> f64 {
    let xs: Vec<f64> = paths.iter().filter(|path| path.ink == colour).flat_map(|path| path.points.iter().map(|point| point[0])).collect();
    assert!(!xs.is_empty(), "nothing painted in {colour}");
    xs.iter().sum::<f64>() / xs.len() as f64
}

fn close(actual: f64, expected: f64, what: &str) {
    assert!((actual - expected).abs() < 1e-3, "{what}: {actual} != {expected}");
}

/// The two-page proof set: page 1 draws top copper and top silkscreen at actual size, page 2
/// bottom copper fitted to the paper and mirrored as seen from below; each page's title block
/// states its side, scale and layers, and the Board Outline frames both.
#[test]
fn two_page_set_draws_chosen_layers_at_their_scale_and_mirrors_the_bottom() {
    let (mut s, layers) = fixture();
    let content = two_pages(&s, &layers);
    set(&mut s, ID, &content).unwrap();
    let revision = s.revision();
    let (reply, bytes) = export(&mut s, ID).unwrap();
    assert_eq!(s.revision(), revision, "export edits nothing");
    assert_eq!(reply["revision"], json!(revision));
    assert_eq!(reply["file"]["name"], "Print-Review_set.pdf");
    let fit = AREA[1] / (40. * POINTS_PER_MM);
    assert_eq!(
        reply["pages"][0],
        json!({"id":"00000000-0000-4000-8000-0000000000a1","title":"Top copper and silkscreen","side":"top","mirrored":false,"scale":"1:1","paper_per_board":1.0})
    );
    assert_eq!(
        (&reply["pages"][1]["side"], &reply["pages"][1]["mirrored"], &reply["pages"][1]["scale"]),
        (&json!("bottom"), &json!(true), &json!("fit"))
    );
    close(reply["pages"][1]["paper_per_board"].as_f64().unwrap(), fit, "fitted scale");

    let objects = objects(&bytes);
    let pages = kids(&objects);
    assert_eq!(pages.len(), 2);
    assert!(bytes.windows(9).any(|window| window == b"/Outlines"), "page titles are bookmarks");
    for page in &pages {
        assert!(objects[page - 1].contains("/MediaBox [0 0 841.89000 595.28000]"), "A4 landscape");
    }
    let names: Vec<_> = view(&s).layers().into_iter().map(|layer| (layer.id, layer.name)).collect();
    let name = |id: Uuid| names.iter().find(|(layer, _)| *layer == id).unwrap().1.clone();
    let (red, blue, black) = (ink([200, 30, 30]), ink([30, 70, 200]), ink([0, 0, 0]));
    let middle = 841.89 / 2.;

    // Page 1: actual size. The 30 x 40 mm outline measures 85.039 x 113.386 pt, the 20 mm silk
    // line 56.693 pt at 0.425 pt wide; top copper only, R1 (x = 5 mm) left of centre.
    let top = painted(&objects, pages[0]);
    let frame = &top[top.len() - 1];
    let outline = &top[top.len() - 2];
    assert_eq!((frame.width, outline.width, outline.ink.as_str(), outline.op.as_str()), (0.75, 0.51024, black.as_str(), "S"));
    let [width, height] = extent(&outline.points);
    close(width, 30. * POINTS_PER_MM, "outline width at 1:1");
    close(height, 40. * POINTS_PER_MM, "outline height at 1:1");
    assert!(
        top.iter().any(|path| path.ink == black
            && (path.width - 0.15 * POINTS_PER_MM).abs() < 1e-4
            && path.points.len() == 2
            && (extent(&path.points)[0] - 20. * POINTS_PER_MM).abs() < 1e-3),
        "the top silkscreen line at actual size: {top:?}"
    );
    assert!(top.iter().any(|path| path.ink == red) && !top.iter().any(|path| path.ink == blue));
    assert!(mean_x(&top, &red) < middle);
    let text = |page| text_runs(&objects, page).into_iter().map(|(text, _)| text).collect::<Vec<_>>();
    let top_text = text(pages[0]);
    for line in [
        "Top copper and silkscreen".to_owned(),
        "Project: Print    Print set: Review set    Revision: B".to_owned(),
        "Page 1 of 2    Top side, viewed from above (not mirrored)    Scale 1:1".to_owned(),
        format!("Layers: {}, {}", name(layers.front), name(layers.silk)),
        "Notes: Actual size".to_owned(),
    ] {
        assert!(top_text.contains(&line), "{line:?} in {top_text:?}");
    }

    // Page 2: fitted to the drawing area height and mirrored, so R2 (x = 15 mm, right of the
    // board centre seen from above) is left of the page centre. Only bottom copper and the
    // outline are drawn: no silkscreen.
    let bottom = painted(&objects, pages[1]);
    let outline = &bottom[bottom.len() - 2];
    let [width, height] = extent(&outline.points);
    close(height, AREA[1], "fitted outline height");
    close(width, 30. * POINTS_PER_MM * fit, "fitted outline width");
    assert!(bottom.iter().any(|path| path.ink == blue) && !bottom.iter().any(|path| path.ink == red));
    assert_eq!(bottom.iter().filter(|path| path.ink == black).count(), 2, "outline and title frame only");
    assert!(mean_x(&bottom, &blue) < middle, "mirrored bottom view");
    let bottom_text = text(pages[1]);
    for line in [
        "Bottom copper".to_owned(),
        format!("Page 2 of 2    Bottom side, viewed from below (mirrored)    Scale fit ({fit:.3}:1)"),
        format!("Layers: {}", name(layers.back)),
    ] {
        assert!(bottom_text.contains(&line), "{line:?} in {bottom_text:?}");
    }
    assert!(!bottom_text.iter().any(|line| line.starts_with("Notes:") || line.contains("Revision:")), "{bottom_text:?}");
}

/// Check stroke extents at the outline vertices and operators for the layer order and title band.
#[test]
fn actual_size_survives_the_printable_clip_and_layer_order_is_visible() {
    let (mut s, layers) = fixture();
    let mut content = two_pages(&s, &layers);
    let outline = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    content["pages"][0]["layers"] = json!([outline, layers.front, layers.silk]);
    content["pages"][0]["title_block"]["notes"] = json!("W".repeat(200));
    set(&mut s, ID, &content).unwrap();
    let (_, bytes) = export(&mut s, ID).unwrap();
    let parts = objects(&bytes);
    let page = kids(&parts)[0];
    let paths = painted(&parts, page);
    let edge = &paths[0];
    assert_eq!(edge.ink, ink([0; 3]));
    assert!(paths[1..].iter().any(|path| path.ink == ink([200, 30, 30])));
    let ink = vector_ink(&parts, page).concat();
    let clip = ink.lines().filter_map(|line| line.strip_suffix(" re W n")).nth(1).unwrap();
    let [x, y, w, h] = clip.split_whitespace().map(|v| v.parse::<f64>().unwrap()).collect::<Vec<_>>()[..] else { panic!("{clip}") };
    assert!(y > 140.);
    for (axis, from, span, pixels) in [(0, x, w, 300), (1, y, h, 400)] {
        let dots = 10. / POINTS_PER_MM;
        let mut row = BTreeSet::new();
        for point in &edge.points {
            let center = point[axis];
            let first = ((center - edge.width / 2.).max(from) * dots).ceil() as i32;
            let last = ((center + edge.width / 2.).min(from + span) * dots).floor() as i32;
            row.extend(first..=last);
        }
        assert!((row.last().unwrap() - row.first().unwrap() - pixels).abs() <= 2);
    }
    let runs = text_runs(&parts, page);
    assert_eq!(runs.iter().map(|(line, _)| line.matches('W').count()).sum::<usize>(), 200);
    assert!(runs.iter().all(|(_, m)| m[5] > 36. && m[5] < 140.));
}

const EDGE: i64 = 271_500_000;

fn wide(s: &mut Session) {
    let layer = view(s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    apply(s, crate::ADD_DRAWING, json!({"layer":layer,"closed":true,"points":[p(0,0),p(EDGE,0),p(EDGE,40_000_000),p(0,40_000_000)]}));
}

#[test]
fn fit_includes_selected_edge_strokes_and_pad_flashes_only() {
    let (mut s, layers) = board_with_parts(wide, [EDGE; 2]);
    let p = |y: i64| json!({"x_nm":EDGE,"y_nm":y});
    apply(&mut s, crate::ADD_DRAWING, json!({"layer":layers.silk,"points":[p(5_000_000),p(15_000_000)],"closed":false,"stroke_nm":1_000_000}));
    let outline = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    for selected in [[layers.silk; 2], [layers.front, layers.back]] {
        let mut content = two_pages(&s, &layers);
        for (i, layer) in selected.into_iter().enumerate() {
            let page = &mut content["pages"][i];
            page["layers"] = json!([layer]);
            page["presentation"]["line_weight_nm"] = json!(100_000);
            page["scale"] = json!("fit");
        }
        set(&mut s, ID, &content).unwrap();
        let (reply, bytes) = export(&mut s, ID).unwrap();
        let parts = objects(&bytes);
        for (i, page) in kids(&parts).into_iter().enumerate() {
            assert!(reply["pages"][i]["paper_per_board"].as_f64().unwrap() < 1.);
            let stream = vector_ink(&parts, page).concat();
            let clip = stream.lines().filter_map(|line| line.strip_suffix(" re W n")).nth(1).unwrap();
            let [x, _, w, _] = clip.split_whitespace().map(|v| v.parse::<f64>().unwrap()).collect::<Vec<_>>()[..] else { panic!("{clip}") };
            let paths = painted(&parts, page);
            let mut nearest = w;
            for path in &paths[..paths.len() - 2] {
                let radius = if path.op == "f*" { 0. } else { path.width / 2. };
                for [a, _] in &path.points {
                    assert!(*a - radius >= x && *a + radius <= x + w, "{path:?} outside {clip}");
                    nearest = nearest.min((if i == 0 { x + w - a } else { a - x }) - radius);
                }
            }
            close(nearest, 0.05 * POINTS_PER_MM, "edge ink leaves half the outline pen");
            content["pages"][i]["scale"] = json!("1:1");
            set(&mut s, ID, &content).unwrap();
            let error = export(&mut s, ID).unwrap_err().to_string();
            assert!(error.contains(&format!("page {} at 1:1", i + 1)), "{error}");
            // The other page still selects overhanging ink. This page now fits at 1:1.
            content["pages"][i]["layers"] = json!([outline]);
            set(&mut s, ID, &content).unwrap();
            export(&mut s, ID).unwrap();
            content["pages"][i]["layers"] = json!([selected[i]]);
            content["pages"][i]["scale"] = json!("fit");
        }
    }
}

/// A 271.5 mm outline alone fits A4 landscape at 1:1. References and bodies
/// centred on its right edge need more space, on the left after mirroring.
#[test]
fn fit_includes_edge_references_and_body_strokes_on_both_sides() {
    let (mut s, layers) = board_with_parts(wide, [EDGE; 2]);
    let mut content = two_pages(&s, &layers);
    for (i, side) in [Side::Front, Side::Back].into_iter().enumerate() {
        let layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Fabrication && l.side == Some(side)).unwrap();
        content["pages"][i]["layers"] = json!([layer.id]);
        content["pages"][i]["scale"] = json!("fit");
    }
    set(&mut s, ID, &content).unwrap();
    let (reply, bytes) = export(&mut s, ID).unwrap();
    let parts = objects(&bytes);
    let pages = kids(&parts);
    for (i, label) in ["R1", "R2"].into_iter().enumerate() {
        assert!(reply["pages"][i]["paper_per_board"].as_f64().unwrap() < 1.);
        let page = pages[i];
        let stream = vector_ink(&parts, page).concat();
        let clip = stream.lines().filter_map(|line| line.strip_suffix(" re W n")).nth(1).unwrap();
        let [x, y, w, h] = clip.split_whitespace().map(|v| v.parse::<f64>().unwrap()).collect::<Vec<_>>()[..] else { panic!("{clip}") };
        let inside = |[a, b]: [f64; 2], r: f64| a - r >= x && a + r <= x + w && b - r >= y && b + r <= y + h;
        let paths = painted(&parts, page);
        let bodies = &paths[..paths.len() - 2];
        assert!(!bodies.is_empty());
        assert!(bodies.iter().all(|path| path.points.iter().all(|&p| inside(p, path.width / 2.))));
        let runs = text_runs(&parts, page);
        let (text, m) = &runs[0];
        assert_eq!(text, label);
        assert_eq!(m[4] > x + w / 2., i == 0);
        let id = parts[page - 1].split_once("/Contents ").unwrap().1.split_whitespace().next().unwrap().parse::<usize>().unwrap();
        let height = parts[id - 1].split_once(" Tf <").unwrap().0.split_whitespace().last().unwrap().parse::<f64>().unwrap();
        let width = crate::schematic_pdf::pdf::Page::new([841.89, 595.28]).text_width(height, text).unwrap();
        for dx in [0., width] {
            for dy in [0., height] {
                assert!(inside([m[4] + dx * m[0] + dy * m[2], m[5] + dx * m[1] + dy * m[3]], 0.), "{label}: {m:?} outside {clip}");
            }
        }
        content["pages"][i]["scale"] = json!("1:1");
        set(&mut s, ID, &content).unwrap();
        let error = export(&mut s, ID).unwrap_err().to_string();
        assert!(error.contains(&format!("page {} at 1:1", i + 1)), "{error}");
        content["pages"][i]["scale"] = json!("fit");
    }
}

/// A page naming a layer the board does not have is refused with that layer's ID, and so is a
/// layer with no Gerber plot; neither refusal edits the project.
#[test]
fn missing_or_unplotted_layer_is_refused_with_its_id() {
    let (mut s, layers) = fixture();
    let missing = Uuid::from_u128(0xdead_beef);
    let mut content = two_pages(&s, &layers);
    content["pages"][1]["layers"] = json!([layers.back, missing]);
    set(&mut s, ID, &content).expect("layers resolve at export, not when saved");
    let revision = s.revision();
    let error = export(&mut s, ID).unwrap_err().to_string();
    assert!(error.contains(&missing.to_string()) && error.contains("page 2"), "{error}");
    assert_eq!(s.revision(), revision);

    content["pages"][1]["layers"] = json!([layers.notes]);
    set(&mut s, ID, &content).unwrap();
    let error = export(&mut s, ID).unwrap_err().to_string();
    assert!(error.contains(&layers.notes.to_string()) && error.contains("Assembly notes") && error.contains("no Gerber plot"), "{error}");

    let unknown = export(&mut s, Uuid::from_u128(0x52)).unwrap_err().to_string();
    assert!(unknown.contains("no print set"), "{unknown}");
}

/// A binding prints exactly like a literal at the field limit. A later parameter edit can
/// exceed that limit without editing the set, so export must check the value again.
#[test]
fn bound_title_block_values_obey_the_literal_limits() {
    let (mut s, layers) = fixture();
    for (field, limit) in [("title", 80), ("revision", 32), ("notes", 240)] {
        let mut content = two_pages(&s, &layers);
        let value = "i".repeat(limit);
        apply(&mut s, "parameter.set", json!({"scope":"project","name":"Release","value":value}));
        content["pages"][0]["title_block"][field] = json!(value);
        set(&mut s, ID, &content).unwrap();
        let literal = export(&mut s, ID).unwrap().1;

        content["pages"][0]["title_block"][field] = json!({"property":"Release"});
        set(&mut s, ID, &content).unwrap();
        assert_eq!(export(&mut s, ID).unwrap().1, literal, "{field}");

        let longer = "i".repeat(limit + 1);
        apply(&mut s, "parameter.set", json!({"scope":"project","name":"Release","value":longer}));
        let error = export(&mut s, ID).unwrap_err().to_string();
        assert!(error.contains("page 1") && error.contains("Release") && error.contains(&format!("{limit} characters")), "{field}: {error}");
        content["pages"][0]["title_block"][field] = json!(longer);
        assert!(set(&mut s, ID, &content).is_err(), "{field}");
    }
}

#[test]
fn mixed_pages_keep_identity_and_bind_only_selected_fields() {
    let (mut s, layers) = fixture();
    let mut content = two_pages(&s, &layers);
    let pages = content["pages"].as_array_mut().unwrap();
    pages[0]["title_block"]["title"] = json!({"property":"Release"});
    pages[1]["title_block"]["title"] = json!("Release");
    pages[1]["paper"] = json!("letter");
    pages[1]["orientation"] = json!("portrait");
    pages[1]["presentation"]["mode"] = json!("monochrome");
    for (page, side) in pages.iter_mut().zip([Side::Front, Side::Back]) {
        let layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Fabrication && l.side == Some(side)).unwrap();
        page["layers"].as_array_mut().unwrap().push(json!(layer.id));
    }
    set(&mut s, ID, &content).unwrap();
    let missing = export(&mut s, ID).unwrap_err().to_string();
    assert!(missing.contains("page 1") && missing.contains("Release"), "{missing}");
    for value in ["First issue", "Revised issue"] {
        apply(&mut s, "parameter.set", json!({"scope":"project","name":"Release","value":value}));
        let (reply, bytes) = export(&mut s, ID).unwrap();
        assert_eq!(reply["pages"][0]["title"], value);
        assert_eq!(reply["pages"][1]["title"], "Release");
        let parts = objects(&bytes);
        let pages = kids(&parts);
        assert!(parts[pages[0] - 1].contains("/MediaBox [0 0 841.89000 595.28000]"));
        assert!(parts[pages[1] - 1].contains("/MediaBox [0 0 612.00000 792.00000]"));
        assert!(painted(&parts, pages[1]).iter().all(|path| path.ink == ink([0; 3])));
        for (page, title, reference) in [(pages[0], value, "R1"), (pages[1], "Release", "R2")] {
            let runs = text_runs(&parts, page);
            assert!(runs.iter().any(|(text, matrix)| text == title && matrix[0] > 0. && matrix[3] > 0. && matrix[5] > 36. && matrix[5] < 140.));
            assert!(runs.iter().any(|(text, _)| text == reference), "{runs:?}");
            assert!(runs.iter().any(|(text, _)| text == "Board: 30.000000 x 40.000000 mm"));
        }
    }
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    content["pages"].as_array_mut().unwrap().reverse();
    set(&mut s, ID, &content).unwrap();
    let (reply, bytes) = export(&mut s, ID).unwrap();
    for i in 0..2 {
        assert_eq!(reply["pages"][i]["id"], content["pages"][i]["id"]);
    }
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap());
    let (again, reopened_bytes) = export(&mut reopened, ID).unwrap();
    assert_eq!(again["pages"], reply["pages"]);
    assert_eq!(reopened_bytes, bytes);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Exports are reproducible: twice in a session, and in a fresh session after save and reopen,
/// the bytes are identical and carry no dates.
#[test]
fn two_exports_are_byte_identical_across_reopen() {
    let (mut s, layers) = fixture();
    let content = two_pages(&s, &layers);
    set(&mut s, ID, &content).unwrap();
    let (_, first) = export(&mut s, ID).unwrap();
    let (_, second) = export(&mut s, ID).unwrap();
    assert_eq!(first, second);
    for marker in ["CreationDate", "ModDate"] {
        assert!(!first.windows(marker.len()).any(|window| window == marker.as_bytes()), "{marker}");
    }
    let reopened = decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
    let mut other = Session::default();
    other.open_snapshot(reopened);
    assert_eq!(export(&mut other, ID).unwrap().1, first);
}

/// Change the stored envelope for refusal cases; the normal fixture is command-generated.
fn replace_entry(documents: &Documents, edit: impl FnOnce(&mut Value)) -> Documents {
    let mut modified = documents.clone();
    let mut entry: Value = serde_json::from_slice(&modified[ENTRY_POINT]).unwrap();
    edit(&mut entry);
    modified.insert(ENTRY_POINT.to_owned(), serde_json::to_vec(&entry).unwrap());
    modified
}

/// A stored set round-trips through both codecs with identical bytes, appears in inspection,
/// survives Undo and Redo, and removing it restores the set-free bytes and format.
#[test]
fn stored_set_round_trips_and_undo_restores_previous_bytes() {
    let (mut s, layers) = fixture();
    let empty = encode_documents(s.snapshot().unwrap()).unwrap();
    let format = |documents: &Documents| serde_json::from_slice::<Value>(&documents[ENTRY_POINT]).unwrap()["format"].clone();
    assert_ne!(format(&empty), FORMAT);
    assert!(s.inspect()["project"].get("print_sets").is_none());

    let content = two_pages(&s, &layers);
    let revision = set(&mut s, ID, &content).unwrap();
    assert_eq!(set(&mut s, ID, &content).unwrap(), revision, "an unchanged set is no edit");
    let project = s.snapshot().unwrap();
    let saved = encode_documents(project.clone()).unwrap();
    assert_eq!(saved.len(), empty.len());
    for (path, bytes) in &empty {
        if path != ENTRY_POINT {
            assert_eq!(&saved[path], bytes, "{path}");
        }
    }
    let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
    assert_eq!(entry["format"], FORMAT);
    assert_eq!(entry["print_sets"], json!([{"id":ID,"content":content}]));
    assert_eq!(s.inspect()["project"]["print_sets"], entry["print_sets"]);
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.print_sets(), project.print_sets());
    assert_eq!(encode_documents(reopened).unwrap(), saved);
    let packed = decode_packed(&encode_packed(project.clone()).unwrap()).unwrap();
    assert_eq!(packed.project.print_sets(), project.print_sets());
    assert_eq!(packed.documents, saved);
    assert!(crate::persistence::encode(project).is_err(), "the legacy single file cannot hold print sets");

    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(s.project().unwrap().print_sets().is_empty());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), empty);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);

    let mut amended = content.clone();
    amended["pages"][1]["scale"] = json!("1:2");
    set(&mut s, ID, &amended).unwrap();
    assert_eq!(s.project().unwrap().print_sets()[0].content.pages[1].scale, Scale::Ratio { drawing: 1, board: 2 });
    let (reply, _) = export(&mut s, ID).unwrap();
    assert_eq!(reply["pages"][1]["paper_per_board"], json!(0.5));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    set(&mut s, ID, &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), empty);
}

/// Only project/91 stores print sets, and it requires a nonempty, valid list for the registered
/// board; page references stay optional in it.
#[test]
fn print_set_envelope_is_required_and_checked() {
    let (mut s, layers) = fixture();
    let content = two_pages(&s, &layers);
    set(&mut s, ID, &content).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let refused = |documents: Documents, expected: &str| {
        let error = decode_documents(&documents).unwrap_err();
        assert!(error.contains(expected), "{expected:?} in {error}");
    };
    refused(
        replace_entry(&saved, |entry| {
            entry["format"] = json!("pcbcraft-project/78");
            entry["page_references"] = json!({"limit":5});
        }),
        "print_sets require pcbcraft-project/91",
    );
    refused(replace_entry(&saved, |entry| entry["format"] = json!("pcbcraft-project/86")), "print_sets require pcbcraft-project/91");
    refused(replace_entry(&saved, |entry| drop(entry.as_object_mut().unwrap().remove("print_sets"))), "requires a nonempty print_sets list");
    refused(replace_entry(&saved, |entry| entry["print_sets"] = json!([])), "requires a nonempty print_sets list");
    refused(
        replace_entry(&saved, |entry| {
            let sets = entry["print_sets"].as_array_mut().unwrap();
            sets.push(sets[0].clone());
        }),
        "distinct non-nil IDs",
    );
    refused(replace_entry(&saved, |entry| drop(entry["print_sets"][0].as_object_mut().unwrap().remove("id"))), "missing field");
    refused(
        replace_entry(&saved, |entry| entry["print_sets"][0]["content"]["pages"][0]["board"] = json!(Uuid::from_u128(9))),
        "page 1 names 00000000-0000-0000-0000-000000000009",
    );
    assert!(s.apply(SET_PRINT_SET, &json!({"expected_revision":0,"print_set":ID,"content":null})).is_err());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    refused(replace_entry(&saved, |entry| entry["print_sets"][0]["content"]["pages"][0]["scale"] = json!("0:1")), "scale");
    refused(replace_entry(&saved, |entry| entry["print_sets"][0]["content"]["extra"] = json!(1)), "unknown field");

    let referenced = replace_entry(&saved, |entry| entry["page_references"] = json!({"limit":5}));
    let reopened = decode_documents(&referenced).unwrap();
    assert_eq!(json!(reopened.page_reference_settings()), json!({"limit":5}));
    let saved_again = encode_documents(reopened).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&saved_again[ENTRY_POINT]).unwrap()["format"], FORMAT);
}

#[test]
fn merging_disjoint_print_set_removals_restores_class_hole_format() {
    let (mut s, layers) = fixture();
    apply(&mut s, crate::net_classes::CREATE, json!({"name":"Power","rules":{"min_plated_drill_nm":400_000}}));
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&original[ENTRY_POINT]).unwrap()["format"], "pcbcraft-project/84");
    let first = two_pages(&s, &layers);
    let second_id = Uuid::from_u128(0x52);
    let mut second = first.clone();
    second["name"] = json!("Another set");
    second["pages"][0]["id"] = json!(Uuid::from_u128(0xb1));
    second["pages"][1]["id"] = json!(Uuid::from_u128(0xb2));
    set(&mut s, ID, &first).unwrap();
    let ours = encode_documents(s.snapshot().unwrap()).unwrap();
    set(&mut s, second_id, &second).unwrap();
    let base = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&base[ENTRY_POINT]).unwrap()["format"], FORMAT);
    assert_eq!(encode_documents(decode_documents(&base).unwrap()).unwrap(), base);
    set(&mut s, ID, &Value::Null).unwrap();
    let theirs = encode_documents(s.snapshot().unwrap()).unwrap();
    for (left, right) in [(&ours, &theirs), (&theirs, &ours)] {
        let merged = crate::project_merge::merge(&base, left, right, None).unwrap();
        assert_eq!(merged.documents, original);
    }
}

/// Print sets coexist with format 86 sizing targets under project/91, keep comments and setup
/// ownership flags, and step back to project/86 when the last print set is removed.
#[test]
fn print_sets_coexist_with_sizing_targets_and_step_back_cleanly() {
    let (mut s, layers) = fixture();
    let sheet = s.project().unwrap().sheet_target().id();
    apply(&mut s, crate::simulation_setup::SET_SETUP, json!({"sheet":sheet,"configuration":{"playback_speed":2.0}}));
    let comment = json!({"expected_revision":s.revision(),"at":{"x_nm":0,"y_nm":0},"text":"Check print set","author":"Ada"});
    s.execute(crate::review_comments::ADD, &comment).unwrap();
    apply(&mut s, crate::net_classes::CREATE, json!({"name":"Power","rules":{}}));
    let project = s.project().unwrap();
    let class = project.net_classes().definitions[0].id;
    let target = json!({"kind":"net_class","project":project.id(),"class":class});
    let sized_intent = json!({"allowed_temperature_rise":{"value":"10","unit":"K"}});
    apply(&mut s, crate::nets::intent::SET, json!({"version":1,"target":target,"intent":sized_intent}));
    let sizing_only = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&sizing_only[ENTRY_POINT]).unwrap()["format"], "pcbcraft-project/86");

    let content = two_pages(&s, &layers);
    set(&mut s, ID, &content).unwrap();
    let both = encode_documents(s.snapshot().unwrap()).unwrap();
    let entry: Value = serde_json::from_slice(&both[ENTRY_POINT]).unwrap();
    assert_eq!(entry["format"], FORMAT);
    assert_eq!(entry["comments"], json!(true));
    assert_eq!(entry["simulation_setup"], json!(true));
    assert!(crate::persistence::project_owns_comments(&both[ENTRY_POINT]));
    assert!(crate::persistence::project_owns_simulation_setup(&both[ENTRY_POINT]));
    let reopened = decode_documents(&both).unwrap();
    assert!(reopened.net_classes.has_sizing());
    assert_eq!(reopened.print_sets().len(), 1);
    assert_eq!(encode_documents(reopened).unwrap(), both);

    // Earlier formats /88../90 refuse print_sets, and /92 reports a newer format.
    for earlier in ["pcbcraft-project/88", "pcbcraft-project/89", "pcbcraft-project/90"] {
        assert!(decode_documents(&replace_entry(&both, |entry| entry["format"] = json!(earlier))).is_err(), "{earlier}");
    }
    let newer = decode_documents(&replace_entry(&both, |entry| entry["format"] = json!("pcbcraft-project/92"))).unwrap_err();
    assert!(newer.contains("reads formats up to pcbcraft-project/91"), "{newer}");

    // Removing print sets returns byte-identically to project/86 sizing format.
    set(&mut s, ID, &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), sizing_only);

    // Panel recipes combine with print sets under project/91 and fall back to project/87 once print sets are removed.
    let board = s.project().unwrap().board_target().unwrap().board;
    let recipe = Uuid::from_u128(0x87);
    apply(
        &mut s,
        crate::SET_OUTPUT_RECIPE,
        json!({"recipe":recipe,"content":{
            "name":"Panel","board":board,"units":"mm","file_stem":"panel","gerber_layers":[],"drill":true,
            "panel":{"rows":2,"columns":2,"spacing_nm":1_000_000}
        }}),
    );
    let panel_only = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&panel_only[ENTRY_POINT]).unwrap()["format"], "pcbcraft-project/87");
    set(&mut s, ID, &content).unwrap();
    let panel_and_print = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&panel_and_print[ENTRY_POINT]).unwrap()["format"], FORMAT);
    let reopened_panel = decode_documents(&panel_and_print).unwrap();
    assert_eq!(reopened_panel.output_recipes().len(), 1);
    assert!(reopened_panel.output_recipes()[0].content.panel.is_some());
    assert_eq!(reopened_panel.print_sets().len(), 1);
    assert_eq!(encode_documents(reopened_panel).unwrap(), panel_and_print);
    set(&mut s, ID, &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), panel_only);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), panel_and_print);
    apply(&mut s, crate::SET_OUTPUT_RECIPE, json!({"recipe":recipe,"content":Value::Null}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), both);
    set(&mut s, ID, &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), sizing_only);

    // Restoring print sets and clearing sizing keeps project/91 with flags and print set intact.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), both);
    apply(&mut s, crate::nets::intent::SET, json!({"version":1,"target":target,"intent":{"allowed_temperature_rise":null}}));
    let print_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let print_entry: Value = serde_json::from_slice(&print_only[ENTRY_POINT]).unwrap();
    assert_eq!(print_entry["format"], FORMAT);
    assert_eq!(print_entry["comments"], json!(true));
    assert_eq!(print_entry["simulation_setup"], json!(true));
    let reopened_print_only = decode_documents(&print_only).unwrap();
    assert!(!reopened_print_only.net_classes.has_sizing());
    assert_eq!(reopened_print_only.print_sets().len(), 1);
    assert_eq!(encode_documents(reopened_print_only).unwrap(), print_only);
}

#[test]
fn bindings_require_objects_and_board_ids_cannot_be_nil() {
    let (mut s, layers) = fixture();
    let content = two_pages(&s, &layers);
    set(&mut s, ID, &content).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut invalid = content.clone();
    invalid["pages"][0]["board"] = json!(Uuid::nil());
    assert!(!valid_content(&invalid));
    for key in ["title", "revision", "notes"] {
        let mut invalid = content.clone();
        invalid["pages"][0]["title_block"][key] = json!(["Name"]);
        assert!(!valid_content(&invalid));
        assert!(set(&mut s, ID, &invalid).is_err());
        let malformed = replace_entry(&saved, |entry| entry["print_sets"][0]["content"] = invalid);
        assert!(decode_documents(&malformed).is_err());
    }
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

#[test]
fn presentation_modes_require_strings_in_commands_and_documents() {
    let (mut s, layers) = fixture();
    let mut content = two_pages(&s, &layers);
    content["pages"][1]["presentation"]["mode"] = json!("monochrome");
    assert!(valid_content(&content));
    set(&mut s, ID, &content).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(json!(reopened.print_sets()[0].content), content);
    for tagged in [json!({"colour":null}), json!({"monochrome":null})] {
        let mut invalid = content.clone();
        invalid["pages"][0]["presentation"]["mode"] = tagged;
        assert!(!valid_content(&invalid));
        assert!(set(&mut s, ID, &invalid).is_err());
        let malformed = replace_entry(&saved, |entry| entry["print_sets"][0]["content"] = invalid);
        assert!(decode_documents(&malformed).is_err());
    }
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

#[test]
fn line_weight_accepts_integer_valued_numbers_in_commands_only() {
    let (mut s, layers) = fixture();
    let mut content = two_pages(&s, &layers);
    content["pages"][1]["presentation"]["line_weight_nm"] = json!(250_000.0);
    for (input, expected) in [(json!(180_000.0), 180_000_u32), (json!(1e5), 100_000_u32), (json!(1e6), 1_000_000_u32)] {
        content["pages"][0]["presentation"]["line_weight_nm"] = input;
        assert!(valid_content(&content));
        set(&mut s, ID, &content).unwrap();
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
        assert_eq!(entry["print_sets"][0]["content"]["pages"][0]["presentation"]["line_weight_nm"].as_u64(), Some(u64::from(expected)));
        assert_eq!(entry["print_sets"][0]["content"]["pages"][1]["presentation"]["line_weight_nm"].as_u64(), Some(250_000));
        let reopened = decode_documents(&saved).unwrap();
        assert_eq!(reopened.print_sets()[0].content.pages[0].presentation.line_weight_nm, expected);
        assert_eq!(reopened.print_sets()[0].content.pages[1].presentation.line_weight_nm, 250_000);
    }
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    for bad in [json!(180_000.5), json!(99_999.0), json!(1_000_001.0), json!(-180_000.0), json!("180000")] {
        let mut invalid = content.clone();
        invalid["pages"][0]["presentation"]["line_weight_nm"] = bad;
        assert!(!valid_content(&invalid));
        assert!(set(&mut s, ID, &invalid).is_err());
        assert_eq!(s.revision(), revision);
    }
    let malformed = replace_entry(&saved, |e| e["print_sets"][0]["content"]["pages"][0]["presentation"]["line_weight_nm"] = json!(180_000.0));
    assert!(decode_documents(&malformed).is_err());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

#[test]
fn unfitted_part_cross_follows_page_mode() {
    let (mut s, layers) = fixture();
    let symbol = s.project().unwrap().symbols()[0].id();
    apply(
        &mut s,
        crate::SET_SYMBOL_FIELDS,
        json!({"symbol":symbol,"metadata":{"fields":{},"attributes":{
        "do_not_populate":true,"exclude_from_bom":false,"exclude_from_board":false,
        "exclude_from_simulation":false,"exclude_from_position_files":false}}}),
    );
    let fab = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Fabrication && l.side == Some(Side::Front)).unwrap();
    let mut content = two_pages(&s, &layers);
    content["pages"][0]["layers"] = json!([fab.id]);
    for (mode, expected) in [("colour", [150; 3]), ("monochrome", [0; 3])] {
        content["pages"][0]["presentation"]["mode"] = json!(mode);
        set(&mut s, ID, &content).unwrap();
        let (_, bytes) = export(&mut s, ID).unwrap();
        let parts = objects(&bytes);
        let paths = painted(&parts, kids(&parts)[0]);
        let cross: Vec<_> = paths.iter().filter(|p| (p.width - 1.2).abs() < 0.00001 && p.points.len() == 2).collect();
        assert_eq!(cross.len(), 2, "{paths:?}");
        assert!(cross.iter().all(|p| p.ink == ink(expected)));
        if mode == "monochrome" {
            assert!(paths.iter().all(|p| p.ink == ink([0; 3])));
        }
    }
}

/// One change to a valid print set.
type Edit = Box<dyn Fn(&mut Value)>;

/// Malformed print sets are refused without an edit; a ratio too large for the paper is refused
/// at export with the ratio and paper named, and fit on other paper succeeds.
#[test]
fn invalid_sets_and_oversized_ratios_are_refused() {
    let (mut s, layers) = fixture();
    let content = two_pages(&s, &layers);
    let revision = s.revision();
    let first_layer = content["pages"][0]["layers"][0].clone();
    let upper = first_layer.as_str().unwrap().to_uppercase();
    let mut edits: Vec<Edit> = vec![
        Box::new(|v: &mut Value| v["pages"] = json!([])),
        Box::new(|v: &mut Value| drop(v["pages"][0].as_object_mut().unwrap().remove("id"))),
        Box::new(|v: &mut Value| v["pages"][0]["id"] = json!(Uuid::nil())),
        Box::new(|v: &mut Value| v["pages"][1]["id"] = v["pages"][0]["id"].clone()),
        Box::new(|v: &mut Value| v["pages"][0]["mirrored"] = json!(true)),
        Box::new(|v: &mut Value| v["pages"][1]["mirrored"] = json!(false)),
        Box::new(|v: &mut Value| v["pages"][1]["presentation"]["line_weight_nm"] = json!(0)),
        Box::new(|v: &mut Value| v["name"] = json!("")),
        Box::new(|v: &mut Value| v["name"] = json!(" Review")),
        Box::new(|v: &mut Value| v["pages"][0]["board"] = json!(Uuid::from_u128(9))),
        Box::new(|v: &mut Value| v["pages"][0]["board"] = json!(Uuid::nil())),
        Box::new(|v: &mut Value| v["pages"][0]["paper"] = json!("a5")),
        Box::new(|v: &mut Value| v["pages"][0]["orientation"] = json!("sideways")),
        Box::new(|v: &mut Value| v["pages"][0]["side"] = json!("left")),
        Box::new(|v: &mut Value| v["pages"][0]["layers"] = json!([])),
        Box::new(move |v: &mut Value| v["pages"][0]["layers"] = json!([first_layer, first_layer])),
        Box::new(|v: &mut Value| v["pages"][0]["layers"] = json!([Uuid::nil()])),
        Box::new(move |v: &mut Value| v["pages"][0]["layers"] = json!([upper])),
        Box::new(|v: &mut Value| v["pages"][0]["title_block"]["title"] = json!("")),
        Box::new(|v: &mut Value| v["pages"][0]["title_block"]["title"] = json!("Top ")),
        Box::new(|v: &mut Value| v["pages"][0]["title_block"]["revision"] = Value::Null),
        Box::new(|v: &mut Value| v["pages"][0]["title_block"]["notes"] = json!("two\nlines")),
        Box::new(|v: &mut Value| v["pages"][0]["title_block"]["extra"] = json!("x")),
        Box::new(|v: &mut Value| v["pages"][0]["extra"] = json!(1)),
    ];
    for scale in ["0:1", "1:1000", "01:1", "1:1 ", "1", "1:1:1", "FIT", "", "1.5:1"] {
        edits.push(Box::new(move |v: &mut Value| v["pages"][0]["scale"] = json!(scale)));
    }
    for (index, edit) in edits.iter().enumerate() {
        let mut value = content.clone();
        edit(&mut value);
        assert!(set(&mut s, ID, &value).is_err(), "case {index}: {value}");
        assert_eq!(s.revision(), revision, "case {index}");
    }
    assert!(s.apply(SET_PRINT_SET, &json!({"print_set":Uuid::nil(),"content":content,"expected_revision":revision})).is_err());
    assert!(s.project().unwrap().print_sets().is_empty());

    let mut large = content.clone();
    large["pages"][0]["scale"] = json!("10:1");
    set(&mut s, ID, &large).unwrap();
    let revision = s.revision();
    let error = export(&mut s, ID).unwrap_err().to_string();
    assert!(error.contains("10:1") && error.contains("A4") && error.contains("landscape"), "{error}");
    assert_eq!(s.revision(), revision);
    let mut fitted = large;
    fitted["pages"][0]["scale"] = json!("fit");
    fitted["pages"][0]["paper"] = json!("letter");
    fitted["pages"][0]["orientation"] = json!("portrait");
    set(&mut s, ID, &fitted).unwrap();
    let (_, bytes) = export(&mut s, ID).unwrap();
    let objects = objects(&bytes);
    assert!(objects[kids(&objects)[0] - 1].contains("/MediaBox [0 0 612.00000 792.00000]"), "Letter portrait");
}

/// Separate same-side silkscreen and mask UUIDs keep their own drawings and extents across pages
/// and around intervening copper without repainting shared artwork or leaking another layer's overhang.
#[test]
fn same_side_silkscreen_and_mask_layers_stay_separate_across_pages_and_copper() {
    let (mut s, layers) = board_with_parts(wide, [20_000_000, 40_000_000]);
    let setup = view(&s)
        .setup()
        .unwrap()
        .with_added_technical_layer("Extra silkscreen".into(), LayerPurpose::Silkscreen, Some(Side::Front))
        .unwrap()
        .with_added_technical_layer("Extra mask".into(), LayerPurpose::Mask, Some(Side::Front))
        .unwrap();
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"setup":setup,"resolve_existing_footprints":true}));
    let all = view(&s).layers();
    let silk_a = layers.silk;
    let silk_b = all.iter().find(|l| l.purpose == LayerPurpose::Silkscreen && l.side == Some(Side::Front) && l.id != silk_a).unwrap().id;
    let masks: Vec<_> = all.iter().filter(|l| l.purpose == LayerPurpose::Mask && l.side == Some(Side::Front)).map(|l| l.id).collect();
    assert_eq!(masks.len(), 2);
    let (mask_a, mask_b) = (masks[0], masks[1]);
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    // Mark A inside the board (0.25 mm stroke); overhanging mark B at x = EDGE (0.40 mm stroke).
    apply(
        &mut s,
        crate::ADD_DRAWING,
        json!({"layer":silk_a,"points":[p(30_000_000,10_000_000),p(40_000_000,10_000_000)],"closed":false,"stroke_nm":250_000}),
    );
    apply(&mut s, crate::ADD_DRAWING, json!({"layer":silk_b,"points":[p(EDGE,10_000_000),p(EDGE,25_000_000)],"closed":false,"stroke_nm":400_000}));
    // Same isolation check for two front mask layers: mark_b overhangs while mark_a stays inside.
    apply(
        &mut s,
        crate::ADD_DRAWING,
        json!({"layer":mask_a,"points":[p(30_000_000,15_000_000),p(40_000_000,15_000_000)],"closed":false,"stroke_nm":300_000}),
    );
    apply(&mut s, crate::ADD_DRAWING, json!({"layer":mask_b,"points":[p(EDGE,15_000_000),p(EDGE,25_000_000)],"closed":false,"stroke_nm":450_000}));

    let board = s.project().unwrap().board_target().unwrap().board;
    let mut content = json!({"name":"Split silk","pages":[
        {"id":"00000000-0000-4000-8000-0000000000c1","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":100000},"layers":[silk_a],"side":"top","scale":"1:1","title_block":{"title":"Silk A"}},
        {"id":"00000000-0000-4000-8000-0000000000c2","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":100000},"layers":[silk_b],"side":"top","scale":"fit","title_block":{"title":"Silk B"}},
        {"id":"00000000-0000-4000-8000-0000000000c3","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":100000},"layers":[silk_a,layers.front,silk_b],"side":"top","scale":"fit","title_block":{"title":"Silk sandwich"}},
        {"id":"00000000-0000-4000-8000-0000000000c4","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":100000},"layers":[mask_a],"side":"top","scale":"1:1","title_block":{"title":"Mask A"}},
        {"id":"00000000-0000-4000-8000-0000000000c5","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":100000},"layers":[mask_b],"side":"top","scale":"fit","title_block":{"title":"Mask B"}}
    ]});
    set(&mut s, ID, &content).unwrap();
    let (reply, bytes) = export(&mut s, ID).unwrap();
    // Overhang on silk_b and mask_b neither shrinks nor rejects silk_a and mask_a at 1:1.
    close(reply["pages"][0]["paper_per_board"].as_f64().unwrap(), 1.0, "silk A stays 1:1");
    assert!(reply["pages"][1]["paper_per_board"].as_f64().unwrap() < 1.0, "silk B shrinks for overhang");
    close(reply["pages"][3]["paper_per_board"].as_f64().unwrap(), 1.0, "mask A stays 1:1");
    assert!(reply["pages"][4]["paper_per_board"].as_f64().unwrap() < 1.0, "mask B shrinks for overhang");

    let parts = objects(&bytes);
    let pages = kids(&parts);
    let has_stroke = |paths: &[Painted], width_mm: f64, scale: f64| {
        paths.iter().any(|path| (path.width - width_mm * POINTS_PER_MM * scale).abs() < 1e-3 && path.points.len() == 2)
    };
    let page_a = painted(&parts, pages[0]);
    assert!(has_stroke(&page_a, 0.25, 1.0), "silk A includes mark A");
    assert!(!has_stroke(&page_a, 0.40, 1.0), "silk A excludes mark B");

    let scale_b = reply["pages"][1]["paper_per_board"].as_f64().unwrap();
    let page_b = painted(&parts, pages[1]);
    assert!(has_stroke(&page_b, 0.40, scale_b), "silk B includes mark B");
    assert!(!has_stroke(&page_b, 0.25, scale_b), "silk B excludes mark A");

    // On [silk_a, front_copper, silk_b], mark A is painted only before copper, mark B only after,
    // and shared footprint silkscreen is not repainted after copper.
    let scale_sandwich = reply["pages"][2]["paper_per_board"].as_f64().unwrap();
    let sandwich = painted(&parts, pages[2]);
    let red = ink([200, 30, 30]);
    let first_copper = sandwich.iter().position(|path| path.ink == red).unwrap();
    let last_copper = sandwich.iter().rposition(|path| path.ink == red).unwrap();
    let before = &sandwich[..first_copper];
    let after_before_outline = &sandwich[last_copper + 1..sandwich.len() - 2];
    assert!(has_stroke(before, 0.25, scale_sandwich), "mark A before copper");
    assert!(!has_stroke(before, 0.40, scale_sandwich), "mark B not before copper");
    assert_eq!(after_before_outline.len(), 1, "only mark B paints after copper, no repainted silk A or shared silk: {after_before_outline:?}");
    assert!(has_stroke(after_before_outline, 0.40, scale_sandwich), "mark B after copper");

    let page_mask_a = painted(&parts, pages[3]);
    assert!(has_stroke(&page_mask_a, 0.30, 1.0), "mask A includes mark A");
    assert!(!has_stroke(&page_mask_a, 0.45, 1.0), "mask A excludes mark B");
    let scale_mask_b = reply["pages"][4]["paper_per_board"].as_f64().unwrap();
    let page_mask_b = painted(&parts, pages[4]);
    assert!(has_stroke(&page_mask_b, 0.45, scale_mask_b), "mask B includes mark B");
    assert!(!has_stroke(&page_mask_b, 0.30, scale_mask_b), "mask B excludes mark A");

    // Asking 1:1 for silk_b fails on page 2 while page 1 stayed valid.
    content["pages"][1]["scale"] = json!("1:1");
    set(&mut s, ID, &content).unwrap();
    let err = export(&mut s, ID).unwrap_err().to_string();
    assert!(err.contains("page 2 at 1:1"), "{err}");
}

/// Selected Fabrication layers draw their own stroked board drawings and layer-specific footprint
/// artwork by UUID alongside shared assembly outlines and readable references, without substituting
/// another same-side Fabrication layer's graphics or extents.
#[test]
fn fabrication_layer_draws_its_own_strokes_and_layer_artwork_by_id() {
    use crate::{
        board::{
            definition::CURRENT_FORMAT,
            user_artwork::{Artwork, LayerRef, LocalSide, TechnicalPurpose},
        },
        library_graphics::{Fill, Geometry, Graphic},
    };
    let (mut s, layers) = board_with_parts(wide, [20_000_000, 40_000_000]);
    let setup =
        view(&s).setup().unwrap().with_added_technical_layer("Extra fabrication".into(), LayerPurpose::Fabrication, Some(Side::Front)).unwrap();
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"setup":setup,"resolve_existing_footprints":true}));
    // Add distinctive footprint layer_artwork on the mounting Fabrication layer (resolves to the first front Fabrication UUID).
    let mut snapshot = s.snapshot().unwrap();
    let board_data = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    for definition in board_data.definitions.values_mut() {
        let definition = Arc::make_mut(definition);
        definition.format = CURRENT_FORMAT.into();
        definition.layer_artwork.push(Artwork::Shape {
            layer: LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Mounting },
            shape: Graphic {
                geometry: Geometry::Rectangle { min: Point { x_nm: -4_000_000, y_nm: -3_000_000 }, max: Point { x_nm: 4_000_000, y_nm: 3_000_000 } },
                stroke_nm: 100_000,
                fill: Fill::None,
            },
        });
    }
    s.open_snapshot(snapshot);

    let fabs: Vec<_> =
        view(&s).layers().into_iter().filter(|l| l.purpose == LayerPurpose::Fabrication && l.side == Some(Side::Front)).map(|l| l.id).collect();
    assert_eq!(fabs.len(), 2);
    let (fab_primary, fab_secondary) = (fabs[0], fabs[1]);
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    // Distinctive 0.35 mm stroke inside board on primary; overhanging 0.50 mm stroke on secondary.
    apply(
        &mut s,
        crate::ADD_DRAWING,
        json!({"layer":fab_primary,"points":[p(50_000_000,10_000_000),p(70_000_000,10_000_000)],"closed":false,"stroke_nm":350_000}),
    );
    apply(
        &mut s,
        crate::ADD_DRAWING,
        json!({"layer":fab_secondary,"points":[p(EDGE,5_000_000),p(EDGE,25_000_000)],"closed":false,"stroke_nm":500_000}),
    );

    let board = s.project().unwrap().board_target().unwrap().board;
    let mut content = json!({"name":"Fab layers","pages":[
        {"id":"00000000-0000-4000-8000-0000000000d1","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":100000},"layers":[fab_primary],"side":"top","scale":"1:1","title_block":{"title":"Primary fab"}},
        {"id":"00000000-0000-4000-8000-0000000000d2","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":100000},"layers":[fab_secondary],"side":"top","scale":"fit","title_block":{"title":"Secondary fab"}},
        {"id":"00000000-0000-4000-8000-0000000000d3","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":100000},"layers":[fab_primary,layers.front,fab_secondary],"side":"top","scale":"fit","title_block":{"title":"Both fabs"}}
    ]});
    set(&mut s, ID, &content).unwrap();
    let (reply, bytes) = export(&mut s, ID).unwrap();
    close(reply["pages"][0]["paper_per_board"].as_f64().unwrap(), 1.0, "primary fab stays 1:1");
    assert!(reply["pages"][1]["paper_per_board"].as_f64().unwrap() < 1.0, "secondary fab shrinks for its own overhanging stroke");

    let parts = objects(&bytes);
    let pages = kids(&parts);
    let has_stroke = |paths: &[Painted], width_mm: f64, scale: f64| {
        paths.iter().any(|path| (path.width - width_mm * POINTS_PER_MM * scale).abs() < 1e-3 && path.points.len() == 2)
    };
    let has_art_rect = |paths: &[Painted], scale: f64| {
        paths.iter().any(|path| {
            (path.width - 0.5).abs() < 1e-3
                && (extent(&path.points)[0] - 8. * POINTS_PER_MM * scale).abs() < 0.05
                && (extent(&path.points)[1] - 6. * POINTS_PER_MM * scale).abs() < 0.05
        })
    };

    // Page 1: primary fab has its 0.35 mm stroke, its 8x6 mm footprint layer_artwork, and R1; no secondary stroke.
    let p1 = painted(&parts, pages[0]);
    assert!(has_stroke(&p1, 0.35, 1.0), "primary fab board stroke present: {p1:?}");
    assert!(!has_stroke(&p1, 0.50, 1.0), "secondary fab board stroke absent on primary page");
    assert!(has_art_rect(&p1, 1.0), "primary fab footprint layer_artwork present");
    assert!(text_runs(&parts, pages[0]).iter().any(|(text, _)| text == "R1"));

    // Page 2: secondary fab has its 0.50 mm stroke and shared R1, but neither primary's 0.35 mm stroke nor primary's 8x6 mm layer_artwork.
    let s2 = reply["pages"][1]["paper_per_board"].as_f64().unwrap();
    let p2 = painted(&parts, pages[1]);
    assert!(has_stroke(&p2, 0.50, s2), "secondary fab board stroke present: {p2:?}");
    assert!(!has_stroke(&p2, 0.35, s2), "primary fab board stroke absent on secondary page");
    assert!(!has_art_rect(&p2, s2), "primary fab footprint layer_artwork absent on secondary page");
    assert!(text_runs(&parts, pages[1]).iter().any(|(text, _)| text == "R1"));

    // Page 3: [fab_primary, front_copper, fab_secondary] draws primary before copper, secondary after copper, and R1 once.
    let s3 = reply["pages"][2]["paper_per_board"].as_f64().unwrap();
    let p3 = painted(&parts, pages[2]);
    let red = ink([200, 30, 30]);
    let first_copper = p3.iter().position(|path| path.ink == red).unwrap();
    let last_copper = p3.iter().rposition(|path| path.ink == red).unwrap();
    assert!(has_stroke(&p3[..first_copper], 0.35, s3), "primary stroke before copper");
    assert!(!has_stroke(&p3[..first_copper], 0.50, s3), "secondary stroke not before copper");
    let after = &p3[last_copper + 1..p3.len() - 2];
    assert_eq!(after.len(), 1, "only secondary stroke paints after copper: {after:?}");
    assert!(has_stroke(after, 0.50, s3), "secondary stroke after copper");
    assert_eq!(text_runs(&parts, pages[2]).iter().filter(|(text, _)| text == "R1").count(), 1);

    // Asking 1:1 for secondary fab is refused because its 0.50 mm stroke overhangs x = EDGE.
    content["pages"][1]["scale"] = json!("1:1");
    set(&mut s, ID, &content).unwrap();
    let err = export(&mut s, ID).unwrap_err().to_string();
    assert!(err.contains("page 2 at 1:1"), "{err}");
}

/// Opposite-side footprint Fabrication artwork (shapes and notes) resolves to the opposite physical
/// Fabrication layer UUID: it is measured and painted on that addressed layer without moving or
/// duplicating the part's mounting-side body or reference label, follows the part when flipped,
/// and participates in fit and oversized-scale checks.
#[test]
fn opposite_side_fabrication_artwork_follows_its_resolved_layer() {
    use crate::{
        board::{
            definition::CURRENT_FORMAT,
            drawing::VerticalAlign,
            user_artwork::{Artwork, Content, LayerRef, LocalSide, TechnicalPurpose, Text, TextStyle},
        },
        library_graphics::{Fill, Geometry, Graphic},
        schematic::TextAlign,
    };
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Opposite fab","create_board":true})).unwrap();
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let setup =
        view(&s).setup().unwrap().with_added_technical_layer("Extra back fabrication".into(), LayerPurpose::Fabrication, Some(Side::Back)).unwrap();
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"setup":setup,"resolve_existing_footprints":true}));
    let all = view(&s).layers();
    let outline_layer = all.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let front_fab = all.iter().find(|l| l.purpose == LayerPurpose::Fabrication && l.side == Some(Side::Front)).unwrap().id;
    let back_fabs: Vec<_> = all.iter().filter(|l| l.purpose == LayerPurpose::Fabrication && l.side == Some(Side::Back)).map(|l| l.id).collect();
    assert_eq!(back_fabs.len(), 2);
    let (back_fab, back_fab_extra) = (back_fabs[0], back_fabs[1]);
    let [front_copper, _] = copper_layers(&s)[..] else { panic!("two copper layers") };

    // 30 x 143 mm board fits A4 landscape (271.6 x 143.7 mm drawing area) at 1:1 with ~0.7 mm Y headroom.
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    apply(
        &mut s,
        crate::ADD_DRAWING,
        json!({"layer":outline_layer,"closed":true,"points":[p(0,0),p(30_000_000,0),p(30_000_000,143_000_000),p(0,143_000_000)]}),
    );
    add_resistor(&mut s, 0, Point { x_nm: 15_000_000, y_nm: 130_000_000 }, "front");
    let fp_id = view(&s).footprint_ids().next().unwrap();

    // Add a distinct 10 x 7 mm offset rectangle and literal note on LocalSide::Opposite Fabrication.
    // With R1 at y = 130 mm, local y in [10, 17] mm reaches y = 147 mm (> 143.7 mm), overhanging
    // the 1:1 A4 landscape drawing area both before and after flipping the part in place.
    let mut snapshot = s.snapshot().unwrap();
    let board_data = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    for definition in board_data.definitions.values_mut() {
        let definition = Arc::make_mut(definition);
        definition.format = CURRENT_FORMAT.into();
        definition.layer_artwork.push(Artwork::Shape {
            layer: LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Opposite },
            shape: Graphic {
                geometry: Geometry::Rectangle { min: Point { x_nm: -5_000_000, y_nm: 10_000_000 }, max: Point { x_nm: 5_000_000, y_nm: 17_000_000 } },
                stroke_nm: 100_000,
                fill: Fill::None,
            },
        });
        definition.layer_artwork.push(Artwork::Text {
            layer: LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Opposite },
            text: Text {
                at: Point { x_nm: 0, y_nm: 13_500_000 },
                style: TextStyle {
                    height_nm: 1_000_000,
                    width_nm: 1_000_000,
                    stroke_nm: 150_000,
                    rotation_mdeg: 0,
                    horizontal: Some(TextAlign::Middle),
                    vertical: Some(VerticalAlign::Middle),
                    mirrored: false,
                },
                content: Content::Literal { value: "OPP".into() },
            },
        });
    }
    s.open_snapshot(snapshot);

    let opp_rect_count = |paths: &[Painted], scale: f64| {
        paths
            .iter()
            .filter(|path| {
                (path.width - 0.5).abs() < 1e-3
                    && path.points.len() == 4
                    && (extent(&path.points)[0] - 10. * POINTS_PER_MM * scale).abs() < 0.05
                    && (extent(&path.points)[1] - 7. * POINTS_PER_MM * scale).abs() < 0.05
            })
            .count()
    };
    let in_drawing_area = |paths: &[Painted]| {
        let [left, bottom, right, top] = [36., 36. + 116., 841.89 - 36., 595.28 - 36.];
        paths.iter().filter(|path| (path.width - 0.5).abs() < 1e-3).all(|path| {
            let r = path.width / 2.;
            path.points.iter().all(|&[x, y]| x - r >= left - 1e-3 && x + r <= right + 1e-3 && y - r >= bottom - 1e-3 && y + r <= top + 1e-3)
        })
    };

    let board = s.project().unwrap().board_target().unwrap().board;
    let page = |id: u128, layers: Vec<Uuid>, side: &str, mirrored: bool, scale: &str, title: &str| {
        json!({"id":Uuid::from_u128(id),"board":board,"mirrored":mirrored,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":100000},"layers":layers,"side":side,"scale":scale,"title_block":{"title":title}})
    };

    // Front placement: opposite mark lives on back_fab only; front_fab keeps R1 at 1:1; extra back fab stays clean.
    assert_eq!(view(&s).assembly_drawing(None, None).unwrap().sides, [Side::Front]);
    let content = json!({"name":"Opposite fab","pages":[
        page(0xf1, vec![front_fab], "top", false, "1:1", "Front fab"),
        page(0xf2, vec![back_fab], "bottom", true, "fit", "Back fab"),
        page(0xf3, vec![back_fab_extra], "bottom", true, "1:1", "Extra back fab"),
        page(0xf4, vec![front_fab, front_copper, back_fab], "top", false, "fit", "Both fabs")
    ]});
    set(&mut s, ID, &content).unwrap();
    let (reply, bytes) = export(&mut s, ID).unwrap();
    close(reply["pages"][0]["paper_per_board"].as_f64().unwrap(), 1.0, "front fab stays 1:1");
    let s_back = reply["pages"][1]["paper_per_board"].as_f64().unwrap();
    assert!(s_back < 1.0, "back fab shrinks to fit overhanging opposite mark: {s_back}");
    close(reply["pages"][2]["paper_per_board"].as_f64().unwrap(), 1.0, "extra back fab stays 1:1");
    let s_both = reply["pages"][3]["paper_per_board"].as_f64().unwrap();
    assert!(s_both < 1.0, "combined page shrinks for opposite mark: {s_both}");

    let parts = objects(&bytes);
    let pages = kids(&parts);
    let p_front = painted(&parts, pages[0]);
    assert_eq!(opp_rect_count(&p_front, 1.0), 0, "opposite rectangle absent on front fab");
    assert_eq!(text_runs(&parts, pages[0]).iter().filter(|(text, _)| text == "R1").count(), 1);

    let p_back = painted(&parts, pages[1]);
    assert_eq!(opp_rect_count(&p_back, s_back), 1, "opposite rectangle painted once on back fab: {p_back:?}");
    assert!(p_back.iter().filter(|p| (p.width - 0.5).abs() < 1e-3).count() > 1, "opposite note strokes painted on back fab");
    assert!(in_drawing_area(&p_back), "fitted opposite mark stays inside drawing area");
    assert!(!text_runs(&parts, pages[1]).iter().any(|(text, _)| text == "R1"), "front part label absent on back fab");

    let p_extra = painted(&parts, pages[2]);
    assert_eq!(opp_rect_count(&p_extra, 1.0), 0, "opposite rectangle absent on extra back fab");
    assert_eq!(p_extra.iter().filter(|p| (p.width - 0.5).abs() < 1e-3).count(), 0, "no part artwork on extra back fab");
    assert!(!text_runs(&parts, pages[2]).iter().any(|(text, _)| text == "R1"), "front part label absent on extra back fab");

    let p_both = painted(&parts, pages[3]);
    let red = ink([200, 30, 30]);
    let first_copper = p_both.iter().position(|path| path.ink == red).unwrap();
    let last_copper = p_both.iter().rposition(|path| path.ink == red).unwrap();
    assert_eq!(opp_rect_count(&p_both[..first_copper], s_both), 0, "opposite mark not painted in front fab slot");
    assert_eq!(opp_rect_count(&p_both[last_copper + 1..p_both.len() - 2], s_both), 1, "opposite mark painted once in back fab slot");
    assert_eq!(text_runs(&parts, pages[3]).iter().filter(|(text, _)| text == "R1").count(), 1, "R1 label drawn once");

    // Asking 1:1 on back_fab is refused because the opposite mark overhangs.
    let oversized = json!({"name":"Oversized opposite","pages":[page(0xf5, vec![back_fab], "bottom", true, "1:1", "Back 1:1")]});
    set(&mut s, ID, &oversized).unwrap();
    let err = export(&mut s, ID).unwrap_err().to_string();
    assert!(err.contains("page 1 at 1:1"), "{err}");

    // Flip R1 to the back: opposite mark moves to front_fab; R1 label moves to back_fab.
    apply(&mut s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":fp_id,"x_nm":15_000_000,"y_nm":130_000_000,"rotation":0,"side":"back"}));
    assert_eq!(view(&s).assembly_drawing(None, None).unwrap().sides, [Side::Back]);
    let flipped = json!({"name":"Flipped opposite","pages":[
        page(0xf6, vec![back_fab], "bottom", true, "1:1", "Back fab"),
        page(0xf7, vec![front_fab], "top", false, "fit", "Front fab")
    ]});
    set(&mut s, ID, &flipped).unwrap();
    let (reply, bytes) = export(&mut s, ID).unwrap();
    close(reply["pages"][0]["paper_per_board"].as_f64().unwrap(), 1.0, "back fab stays 1:1 after flip");
    let s_front = reply["pages"][1]["paper_per_board"].as_f64().unwrap();
    assert!(s_front < 1.0, "front fab shrinks to fit flipped opposite mark: {s_front}");

    let parts = objects(&bytes);
    let pages = kids(&parts);
    let p_back = painted(&parts, pages[0]);
    assert_eq!(opp_rect_count(&p_back, 1.0), 0, "opposite rectangle absent on back fab after flip");
    assert_eq!(text_runs(&parts, pages[0]).iter().filter(|(text, _)| text == "R1").count(), 1);

    let p_front = painted(&parts, pages[1]);
    assert_eq!(opp_rect_count(&p_front, s_front), 1, "opposite rectangle painted once on front fab after flip: {p_front:?}");
    assert!(p_front.iter().filter(|p| (p.width - 0.5).abs() < 1e-3).count() > 1, "opposite note strokes painted on front fab");
    assert!(in_drawing_area(&p_front), "fitted flipped opposite mark stays inside drawing area");
    assert!(!text_runs(&parts, pages[1]).iter().any(|(text, _)| text == "R1"), "back part label absent on front fab");

    let oversized_flipped = json!({"name":"Oversized flipped","pages":[page(0xf8, vec![front_fab], "top", false, "1:1", "Front 1:1")]});
    set(&mut s, ID, &oversized_flipped).unwrap();
    let err = export(&mut s, ID).unwrap_err().to_string();
    assert!(err.contains("page 1 at 1:1"), "{err}");
}

/// Explicit Outline layers measure and paint only their own contours at their exact positions in
/// layer order, while pages omitting Outline still draw the full board profile last.
#[test]
fn explicit_outline_layers_draw_and_measure_only_chosen_contours() {
    check_outline_layers(false);
}

/// Even when the footprint causes the entire profile to be reassembled, its two open
/// half-rings belong to the primary layer and the separate outer rectangle to the second.
#[test]
fn joined_footprint_profile_preserves_outline_layer_identity() {
    check_outline_layers(true);
}

/// The open footprint and board paths run in the same direction between their endpoints.
/// Joining reverses one of them. Neither layer may close its own run with a diagonal.
#[test]
fn joined_edges_keep_their_layers_without_closing_partial_paths() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Joined","create_board":true})).unwrap();
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let setup = view(&s).setup().unwrap().with_added_technical_layer("Board edges".into(), LayerPurpose::Outline, None).unwrap();
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"setup":setup}));
    let layers: Vec<_> = view(&s).layers().into_iter().filter(|l| l.purpose == LayerPurpose::Outline).map(|l| l.id).collect();
    let p = |x, y| Point { x_nm: x, y_nm: y };
    add_resistor(&mut s, 0, p(0, 0), "front");
    apply(&mut s, crate::ADD_DRAWING, json!({"layer":layers[1],"closed":false,"points":[p(0,0),p(0,10_000_000),p(20_000_000,10_000_000)]}));
    let mut snapshot = s.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    let definition = Arc::make_mut(board.definitions.values_mut().next().unwrap());
    definition.format = crate::board::definition::CURRENT_FORMAT.into();
    definition.outline_segments = vec![vec![p(0, 0), p(20_000_000, 0), p(20_000_000, 10_000_000)]];
    s.open_snapshot(snapshot);
    let board = s.project().unwrap().board_target().unwrap().board;
    let content = json!({"name":"Edges","pages":[
        {"id":Uuid::from_u128(1),"board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
        "presentation":{"mode":"colour","line_weight_nm":180000},"layers":[layers[0]],"side":"top","scale":"1:1","title_block":{"title":"Footprint"}},
        {"id":Uuid::from_u128(2),"board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
        "presentation":{"mode":"colour","line_weight_nm":180000},"layers":[layers[1]],"side":"top","scale":"1:1","title_block":{"title":"Board"}}
    ]});
    set(&mut s, ID, &content).unwrap();
    let (_, bytes) = export(&mut s, ID).unwrap();
    let parts = objects(&bytes);
    for (i, page) in kids(&parts).into_iter().enumerate() {
        let paths = painted(&parts, page);
        assert_eq!(paths.len(), 2, "one run and the title frame");
        let points = &paths[0].points;
        assert_eq!(points.len(), 3);
        assert_eq!(points[1][0] > 841.89 / 2., i == 0, "only the footprint has the right corner");
        assert_eq!(vector_ink(&parts, page).concat().lines().filter(|&line| line == "h").count(), 1, "only the frame closes");
    }
}

/// Check both sources alone, around copper and in the implicit full-profile fallback.
fn check_outline_layers(joined: bool) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Outlines","create_board":true})).unwrap();
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let setup = view(&s)
        .setup()
        .unwrap()
        .with_added_technical_layer("Inner outline".into(), LayerPurpose::Outline, None)
        .unwrap()
        .with_added_technical_layer("Empty outline".into(), LayerPurpose::Outline, None)
        .unwrap();
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"setup":setup}));
    let all = view(&s).layers();
    let outlines: Vec<_> = all.iter().filter(|l| l.purpose == LayerPurpose::Outline).map(|l| l.id).collect();
    assert_eq!(outlines.len(), 3);
    let (primary, extra, outline_empty) = (outlines[0], outlines[1], outlines[2]);
    let (outline_a, outline_b) = if joined { (extra, primary) } else { (primary, extra) };
    let [front, _] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    // Outer contour on A is 280 x 40 mm (too wide for A4 landscape at 1:1); inner loop on B is 20 x 20 mm (fits 1:1).
    apply(
        &mut s,
        crate::ADD_DRAWING,
        json!({"layer":outline_a,"closed":true,"points":[p(0,0),p(280_000_000,0),p(280_000_000,40_000_000),p(0,40_000_000)]}),
    );
    add_resistor(&mut s, 0, Point { x_nm: 20_000_000, y_nm: 20_000_000 }, "front");
    if joined {
        let mut snapshot = s.snapshot().unwrap();
        let board = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
        let definition = Arc::make_mut(board.definitions.values_mut().next().unwrap());
        definition.format = crate::board::definition::CURRENT_FORMAT.into();
        let ring = |step: usize| {
            let (sin, cos) = (std::f64::consts::TAU * (step % 260) as f64 / 260.).sin_cos();
            Point { x_nm: (10e6 * cos).round() as i64, y_nm: (10e6 * sin).round() as i64 }
        };
        definition.outline_segments = vec![(0..=130).map(ring).collect(), (130..=260).map(ring).collect()];
        s.open_snapshot(snapshot);
    } else {
        apply(
            &mut s,
            crate::ADD_DRAWING,
            json!({"layer":outline_b,"closed":true,"points":[p(10_000_000,10_000_000),p(30_000_000,10_000_000),p(30_000_000,30_000_000),p(10_000_000,30_000_000)]}),
        );
    }

    let board = s.project().unwrap().board_target().unwrap().board;
    let content = json!({"name":"Outline split","pages":[
        {"id":"00000000-0000-4000-8000-0000000000e1","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":180000},"layers":[outline_b],"side":"top","scale":"1:1","title_block":{"title":"Inner only"}},
        {"id":"00000000-0000-4000-8000-0000000000e2","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":180000},"layers":[outline_a],"side":"top","scale":"fit","title_block":{"title":"Outer only"}},
        {"id":"00000000-0000-4000-8000-0000000000e3","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":180000},"layers":[outline_a,front,outline_b],"side":"top","scale":"fit","title_block":{"title":"Sandwich"}},
        {"id":"00000000-0000-4000-8000-0000000000e4","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":180000},"layers":[front],"side":"top","scale":"fit","title_block":{"title":"Omitted outline"}}
    ]});
    set(&mut s, ID, &content).unwrap();
    let (reply, bytes) = export(&mut s, ID).unwrap();
    let parts = objects(&bytes);
    let pages = kids(&parts);
    let black = ink([0; 3]);
    let red = ink([200, 30, 30]);
    let outline_w = 0.18 * POINTS_PER_MM;

    // Page 1: [outline_b] fits at 1:1 (unaffected by 280 mm outline_a) and paints only the 20 x 20 mm contour.
    close(reply["pages"][0]["paper_per_board"].as_f64().unwrap(), 1.0, "inner outline at 1:1");
    let p1 = painted(&parts, pages[0]);
    let p1_outlines: Vec<_> = p1[..p1.len() - 1].iter().filter(|p| p.ink == black && (p.width - outline_w).abs() < 1e-3).collect();
    assert_eq!(p1_outlines.len(), 1, "only contour B drawn: {p1_outlines:?}");
    assert_eq!(p1_outlines[0].points.len(), if joined { 260 } else { 4 });
    let [w1, h1] = extent(&p1_outlines[0].points);
    close(w1, 20. * POINTS_PER_MM, "contour B width");
    close(h1, 20. * POINTS_PER_MM, "contour B height");

    // Page 2: [outline_a] fits 280 x 40 mm and paints only contour A.
    let s2 = reply["pages"][1]["paper_per_board"].as_f64().unwrap();
    assert!(s2 < 1.0, "280 mm contour A scales below 1:1");
    let p2 = painted(&parts, pages[1]);
    let p2_outlines: Vec<_> = p2[..p2.len() - 1].iter().filter(|p| p.ink == black && (p.width - outline_w).abs() < 1e-3).collect();
    assert_eq!(p2_outlines.len(), 1, "only contour A drawn: {p2_outlines:?}");
    close(extent(&p2_outlines[0].points)[0], 280. * POINTS_PER_MM * s2, "contour A width");

    // Page 3: [outline_a, front, outline_b] paints contour A before copper and contour B after copper, once each.
    let s3 = reply["pages"][2]["paper_per_board"].as_f64().unwrap();
    let p3 = painted(&parts, pages[2]);
    let first_copper = p3.iter().position(|p| p.ink == red).unwrap();
    let last_copper = p3.iter().rposition(|p| p.ink == red).unwrap();
    let before: Vec<_> = p3[..first_copper].iter().filter(|p| p.ink == black && (p.width - outline_w).abs() < 1e-3).collect();
    let after: Vec<_> = p3[last_copper + 1..p3.len() - 1].iter().filter(|p| p.ink == black && (p.width - outline_w).abs() < 1e-3).collect();
    assert_eq!(before.len(), 1, "contour A once before copper: {before:?}");
    assert_eq!(after.len(), 1, "contour B once after copper: {after:?}");
    close(extent(&before[0].points)[0], 280. * POINTS_PER_MM * s3, "contour A before copper");
    close(extent(&after[0].points)[0], 20. * POINTS_PER_MM * s3, "contour B after copper");

    // Page 4: [front] omits Outline, so implicit fallback paints both contours last after copper.
    let p4 = painted(&parts, pages[3]);
    let last_copper = p4.iter().rposition(|p| p.ink == red).unwrap();
    let after: Vec<_> = p4[last_copper + 1..p4.len() - 1].iter().filter(|p| p.ink == black && (p.width - outline_w).abs() < 1e-3).collect();
    assert_eq!(after.len(), 2, "implicit fallback draws both contours last: {after:?}");

    // Selecting an Outline layer with no closed contour is refused without partial output.
    let mut empty_set = content;
    empty_set["pages"] = json!([
        {"id":"00000000-0000-4000-8000-0000000000e5","board":board,"mirrored":false,"paper":"a4","orientation":"landscape",
            "presentation":{"mode":"colour","line_weight_nm":180000},"layers":[outline_empty],"side":"top","scale":"fit","title_block":{"title":"Empty"}}
    ]);
    set(&mut s, ID, &empty_set).unwrap();
    let err = export(&mut s, ID).unwrap_err().to_string();
    assert!(err.contains("page 1") && err.contains("no closed Board Outline"), "{err}");
}
