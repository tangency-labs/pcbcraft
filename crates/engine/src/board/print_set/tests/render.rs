//! Raster proof for the PDF operator subset in the two-page fixture. Read the exported
//! bytes, not the plot or writer state. Keep PDF's bottom-up Y axis in the pixel buffer.

use super::*;
use std::rc::Rc;
use tiny_skia::{Color, FillRule, LineCap, LineJoin, Mask, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

const DOTS: f32 = 254. / 72.; // 10 pixels per millimetre

fn number(s: &str) -> f32 {
    s.parse().unwrap()
}

/// Follow an indirect reference from a page or a font dictionary.
fn object<'a>(parts: &[&'a str], dictionary: &str, key: &str) -> &'a str {
    let id = dictionary.split_once(key).unwrap().1.split_whitespace().next().unwrap().parse::<usize>().unwrap();
    parts[id - 1]
}

fn stream(object: &str) -> &str {
    object.split_once("\nstream\n").unwrap().1.split_once("\nendstream").unwrap().0
}

#[derive(Clone)]
struct State {
    ink: Color,
    fill: Color,
    width: f32,
    bounds: [f32; 4],
    mask: Option<Rc<Mask>>,
}

/// Intersect rectangular clips in page coordinates, then rasterize the resulting mask.
fn clip(state: &mut State, image: &Pixmap, [x, y, w, h]: [f32; 4]) {
    let [l, b, r, t] = state.bounds;
    let [l, b, r, t] = [l.max(x), b.max(y), r.min(x + w), t.min(y + h)];
    state.bounds = [l, b, r, t];
    let mut mask = Mask::new(image.width(), image.height()).unwrap();
    let rect = PathBuilder::from_rect(Rect::from_ltrb(l, b, r, t).unwrap());
    mask.fill_path(&rect, FillRule::Winding, false, Transform::from_scale(DOTS, DOTS));
    state.mask = Some(Rc::new(mask));
}

/// Execute page paths and the embedded glyph programs. Fail on any unhandled operator
/// instead of silently ignoring a transform, a clip or a different painting operation.
fn paint_stream(image: &mut Pixmap, parts: &[&str], page: &str, commands: &str, mut state: State, transform: Transform) {
    let mut saved = Vec::new();
    let mut path = PathBuilder::new();
    let mut origin = [0.; 2];
    for line in commands.lines() {
        let words: Vec<_> = line.split_whitespace().collect();
        match words.as_slice() {
            ["q"] => saved.push(state.clone()),
            ["Q"] => state = saved.pop().unwrap(),
            [x, y, w, h, "re", "W", "n"] => clip(&mut state, image, [x, y, w, h].map(|v| number(v))),
            ["1", "J", "1", "j"] | ["BT"] | ["ET"] | [_, _, _, _, _, _, "d1"] => {}
            [w, "w"] | [w, "w", "1", "J", "1", "j"] => state.width = number(w),
            [r, g, b, op @ ("RG" | "rg")] => {
                let color = Color::from_rgba(number(r), number(g), number(b), 1.).unwrap();
                if *op == "RG" {
                    state.ink = color;
                } else {
                    state.fill = color;
                }
            }
            [x, y, "m"] => path.move_to(number(x), number(y)),
            [x, y, "l"] => path.line_to(number(x), number(y)),
            ["h"] => path.close(),
            [op @ ("S" | "B" | "f*")] => {
                let shape = std::mem::take(&mut path).finish().unwrap();
                let mut paint = Paint::default();
                if *op != "S" {
                    paint.set_color(state.fill);
                    let rule = if *op == "f*" { FillRule::EvenOdd } else { FillRule::Winding };
                    image.fill_path(&shape, &paint, rule, transform, state.mask.as_deref());
                }
                if *op != "f*" {
                    paint.set_color(state.ink);
                    let stroke = Stroke { width: state.width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
                    image.stroke_path(&shape, &paint, &stroke, transform, state.mask.as_deref());
                }
            }
            [a, b, c, d, x, y, "Tm"] => {
                assert_eq!([a, b, c, d].map(|v| number(v)), [1., 0., 0., 1.], "text must stay upright");
                origin = [number(x), number(y)];
            }
            [font, size, "Tf", codes, "Tj"] => {
                let font = object(parts, page, &format!("{font} "));
                assert!(font.contains("/FontMatrix [0.001 0 0 0.001 0 0]"));
                let names: Vec<_> = font.split_once("/Differences [1 ").unwrap().1.split_once(']').unwrap().0.split_whitespace().collect();
                let scale = number(size) / 1000.;
                let (pairs, remainder) = codes.trim_matches(['<', '>']).as_bytes().as_chunks::<2>();
                assert!(remainder.is_empty(), "incomplete glyph code");
                for pair in pairs {
                    let code = usize::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
                    let program = stream(object(parts, font, &format!("{} ", names[code - 1])));
                    let metrics: Vec<_> = program.split_whitespace().take(6).map(number).collect();
                    let [x, y] = origin;
                    let [l, b, r, t] = state.bounds;
                    assert!(
                        x + scale * metrics[2] >= l && y + scale * metrics[3] >= b && x + scale * metrics[4] <= r && y + scale * metrics[5] <= t,
                        "clipped glyph at {origin:?} in {:?}",
                        state.bounds
                    );
                    let glyph = Transform::from_row(scale * DOTS, 0., 0., scale * DOTS, x * DOTS, y * DOTS);
                    paint_stream(image, parts, page, program, State { ink: state.fill, ..state.clone() }, glyph);
                    origin[0] += metrics[0] * scale;
                }
            }
            _ => panic!("unsupported print operator: {line}"),
        }
    }
    assert!(saved.is_empty(), "unbalanced PDF graphics state");
}

/// Paint one media box at 254 dpi, including its saved graphics states and text.
fn render(parts: &[&str], id: usize, with_text: bool) -> Pixmap {
    let page = parts[id - 1];
    let size = page.split_once("/MediaBox [0 0 ").unwrap().1.split_once(']').unwrap().0;
    let dims: Vec<_> = size.split_whitespace().map(number).collect();
    let mut image = Pixmap::new((dims[0] * DOTS).round() as u32, (dims[1] * DOTS).round() as u32).unwrap();
    image.fill(Color::WHITE);
    let state = State { ink: Color::BLACK, fill: Color::BLACK, width: 1., bounds: [0., 0., dims[0], dims[1]], mask: None };
    let paths;
    let commands = if with_text {
        stream(object(parts, page, "/Contents "))
    } else {
        paths = vector_ink(parts, id).concat();
        paths.split_once("\nendstream").unwrap().0
    };
    paint_stream(&mut image, parts, page, commands, state, Transform::from_scale(DOTS, DOTS));
    image
}

/// Measure actual pixels, including the final compositing of copper, references and sheet text.
#[test]
fn rendered_pages_keep_physical_scale_mirroring_and_visible_text() {
    let (mut s, layers) = fixture();
    let mut content = two_pages(&s, &layers);
    let title = format!("Release {} Z", "M".repeat(64));
    for (i, side) in [Side::Front, Side::Back].into_iter().enumerate() {
        let fab = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Fabrication && l.side == Some(side)).unwrap();
        let page = &mut content["pages"][i];
        page["layers"].as_array_mut().unwrap().push(json!(fab.id));
        page["title_block"] = json!({"title":title,"notes":"W".repeat(200)});
    }
    set(&mut s, ID, &content).unwrap();
    let (_, bytes) = export(&mut s, ID).unwrap();
    let parts = objects(&bytes);
    let pages = kids(&parts);
    assert_eq!(pages.len(), 2);
    for (i, page) in pages.into_iter().enumerate() {
        let image = render(&parts, page, true);
        assert_eq!((image.width(), image.height()), (2970, 2100));
        // A body or pad under a reference must not count as visible lettering.
        let paths = render(&parts, page, false);
        let dark = |x, y| {
            let pixel = image.pixel(x, y).unwrap();
            pixel.red() < 100 && pixel.blue() < 100 && paths.pixel(x, y).unwrap() != pixel
        };
        let runs = text_runs(&parts, page);
        assert_eq!(runs[0].0, ["R1", "R2"][i]);
        assert_eq!(runs[1].0, title);
        assert_eq!(runs.iter().map(|(s, _)| s.matches('W').count()).sum::<usize>(), 200);
        for (line, matrix) in runs {
            let x = (matrix[4] * f64::from(DOTS)) as u32;
            let y = (matrix[5] * f64::from(DOTS)) as u32;
            let right = if y > 500 { x + 50 } else { image.width() - 145 };
            let columns = (x..right).filter(|&u| (y..y + 14).any(|v| dark(u, v))).count();
            assert!(columns > line.len() * 3, "missing raster ink for {line}: {columns} columns");
        }
        // Above the title band, the outline is the outermost ink on both axes.
        let (mut left, mut right, mut bottom, mut top) = (image.width(), 0, image.height(), 0);
        let mut copper = 0;
        for (index, pixel) in image.pixels().iter().enumerate().skip(500 * image.width() as usize) {
            if pixel.green() > 150 {
                continue;
            }
            let (x, y) = (index as u32 % image.width(), index as u32 / image.width());
            left = left.min(x);
            right = right.max(x);
            bottom = bottom.min(y);
            top = top.max(y);
            if pixel.red().abs_diff(pixel.blue()) > 100 {
                assert_eq!(pixel.red() > pixel.blue(), i == 0, "wrong copper face");
                assert!(x < image.width() / 2, "R2 is right of centre before mirroring");
                copper += 1;
            }
        }
        assert!(copper > 5, "missing copper");
        let height = if i == 0 { 400 } else { (AREA[1] * f64::from(DOTS)).round() as u32 };
        assert!((right - left).abs_diff(height * 3 / 4) <= 3 && (top - bottom).abs_diff(height) <= 3, "page {i}: {left} {right} {bottom} {top}");
    }
}
