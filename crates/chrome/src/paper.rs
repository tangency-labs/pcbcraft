//! The schematic backdrop: the canvas around the sheet, then the paper with a soft shadow, its
//! edge, the grid, and the frame drawn on it: a border, zone markers and a title block.
//!
//! By default the paper is the drawing canvas colour and its surround the theme's backdrop. In
//! PCBcraft's own palettes the two are one colour; a shared theme's canvas is its opaque sheet
//! paper, which [`stage_and_paper`] keeps apart from the backdrop, and the sheet then casts a
//! soft shadow. Optional shading or an opaque custom paper colour changes only the paper fill.
//! The paper outline marks the export area; it is not an editing boundary. Frame lines are
//! clipped to the painted area, so they serve the canvas and the ribbon margin that extends it.

use std::ops::Range;

use egui::{Align, Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, pos2};

use crate::{Tokens, canvas_text, grid, theme};

/// Frame texts smaller than this many points are left out to avoid unreadable layout.
const MIN_TEXT_SIZE: f32 = 3.0;

/// Personal canvas and optional paper fill, resolved from the active theme and preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Appearance {
    pub canvas: Color32,
    /// The workspace around a sheet with paper. A sheet without paper fills the whole area with
    /// `canvas`, since everything there is drawing surface.
    pub surround: Color32,
    /// The paper fill. `None` fills the page with `canvas` (see [`Appearance::fill`]); the page
    /// still casts a shadow when `canvas` differs from `surround`, as [`Appearance::lifted`]
    /// decides.
    pub paper: Option<Color32>,
}

impl Default for Appearance {
    fn default() -> Self {
        let t = Tokens::get();
        Self { canvas: t.canvas, surround: t.backdrop, paper: None }
    }
}

impl Appearance {
    /// The surface beneath on-paper artwork; a uniform page uses the canvas colour.
    pub fn fill(self) -> Color32 {
        self.paper.unwrap_or(self.canvas)
    }

    /// Whether the paper stands apart from its surround and so casts a shadow: always with
    /// shaded or custom paper, and on a uniform page when the canvas differs from the surround,
    /// as under a shared theme. A uniform page in one colour, as in PCBcraft's own palettes or
    /// with a personal canvas colour, has no shadow.
    pub fn lifted(self) -> bool {
        self.paper.is_some() || self.canvas != self.surround
    }
}

/// How light a colour looks, 0 to 1 (Rec. 709 weights on its sRGB values).
fn lightness(c: Color32) -> f32 {
    (0.2126 * f32::from(c.r()) + 0.7152 * f32::from(c.g()) + 0.0722 * f32::from(c.b())) / 255.0
}

/// How far apart in [`lightness`] the paper and the backdrop must be for the sheet's edge to show.
pub const STAND_OFF: f32 = 0.06;

/// The first of twenty steps from `from` toward `to`, at most `steps` of them, that stands
/// [`STAND_OFF`] off `other`; `None` when none of them does.
fn toward(from: Color32, to: Color32, other: Color32, steps: u8) -> Option<Color32> {
    (1..=steps.min(20)).map(|k| from.lerp_to_gamma(to, f32::from(k) / 20.0)).find(|c| (lightness(*c) - lightness(other)).abs() >= STAND_OFF)
}

/// `paper` as shown on `backdrop`: unchanged when the two stand [`STAND_OFF`] apart, else moved
/// lighter where that is enough, else darker. Unchanged when neither direction helps.
fn stand_off(paper: Color32, backdrop: Color32) -> Color32 {
    if (lightness(paper) - lightness(backdrop)).abs() >= STAND_OFF {
        return paper;
    }
    toward(paper, Color32::WHITE, backdrop, 20).or_else(|| toward(paper, Color32::BLACK, backdrop, 20)).unwrap_or(paper)
}

/// The stage behind a sheet and the paper on it, as `(stage, paper)`. The paper keeps its colour
/// and the stage moves away from it, darker behind a light sheet and lighter behind a dark one,
/// by at most two fifths of the way, until the two stand [`STAND_OFF`] apart. Only when that is
/// not enough does the paper move instead. Colours already that far apart are returned as given.
pub fn stage_and_paper(paper: Color32, backdrop: Color32) -> (Color32, Color32) {
    if (lightness(paper) - lightness(backdrop)).abs() >= STAND_OFF {
        return (backdrop, paper);
    }
    let away = if lightness(paper) >= 0.5 { Color32::BLACK } else { Color32::WHITE };
    match toward(backdrop, away, paper, 8) {
        Some(stage) => (stage, paper),
        None => (backdrop, stand_off(paper, backdrop)),
    }
}

/// An opaque sheet of `fill` over `rect` with the paper's soft shadow and edge, for bounded
/// drawing previews such as the Parts Library's symbol preview.
pub fn card(rect: Rect, corner: f32, fill: Color32) -> [Shape; 3] {
    let shadow =
        Shape::rect_filled(rect.translate(theme::SCHEMATIC_PAPER_SHADOW), corner, Color32::from_black_alpha(theme::SCHEMATIC_PAPER_SHADOW_ALPHA));
    let sheet = Shape::rect_filled(rect, corner, fill);
    let edge = Shape::rect_stroke(rect, corner, Stroke::new(1.0, Tokens::get().border), egui::StrokeKind::Inside);
    [shadow, sheet, edge]
}

/// A sheet's paper in screen coordinates, including its frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Paper {
    pub sheet: Rect,
    pub frame: Frame,
}

/// The border, zone markers and title block, in screen coordinates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub lines: Vec<[Pos2; 2]>,
    pub texts: Vec<FrameText>,
}

/// One frame text: one line whose middle sits on `at`.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameText {
    pub at: Pos2,
    /// Font size in points.
    pub size: f32,
    /// Which part of the text sits on `at` horizontally.
    pub align: Align,
    /// Field labels and zone markers are quieter than values.
    pub label: bool,
    pub text: String,
    /// Byte ranges of `text` drawn in the unresolved-reference colour.
    pub unknown: Vec<Range<usize>>,
}

/// Where the grid's zero lands on screen, the distance in points between grid points, the grid
/// opacity in percent, and whether the grid continues on the canvas outside the paper.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub origin: Pos2,
    pub step: f32,
    pub opacity: u8,
    pub outside_paper: bool,
}

/// The backdrop shapes over `area` with resolved personal colours. Without paper, the grid covers the
/// whole area, as on a sheet that predates paper. With paper, the grid covers the paper, and the
/// canvas around it too when [`Grid::outside_paper`] is set. The canvas fill never depends on
/// where the drawing lies. `painter` lays out the frame's texts; a text is kept when it touches
/// `area` and lies entirely within `text_area`. A text can't be clipped like a line, so a caller
/// that combines several areas under one painter, such as the ribbon margin of a split view,
/// passes each area's own bounds there; a canvas whose painter clips passes [`Rect::EVERYTHING`].
pub fn backdrop(painter: &Painter, area: Rect, text_area: Rect, paper: Option<&Paper>, grid: Grid, appearance: Appearance) -> Vec<Shape> {
    let t = Tokens::get();
    let Some(paper) = paper else {
        let mut shapes = vec![Shape::rect_filled(area, 0, appearance.canvas)];
        if let Some(color) = grid::color(t.canvas_grid, grid.opacity) {
            shapes.extend(grid::shapes(area, grid.origin, grid.step, color, grid::Style::Dots));
        }
        return shapes;
    };
    let mut shapes = vec![Shape::rect_filled(area, 0, appearance.surround)];
    let (under, over) = layers(painter, area, text_area, paper, appearance);
    shapes.extend(under);
    let gridded = if grid.outside_paper { area } else { paper.sheet.intersect(area) };
    if gridded.is_positive()
        && let Some(color) = grid::color(t.canvas_grid, grid.opacity)
    {
        shapes.extend(grid::shapes(gridded, grid.origin, grid.step, color, grid::Style::Dots));
    }
    shapes.extend(over);
    shapes
}

/// The paper alone over `area`, without the canvas around it or a grid: for previews such as
/// Home thumbnails.
pub fn sheet(painter: &Painter, area: Rect, paper: &Paper, appearance: Appearance) -> Vec<Shape> {
    let (mut shapes, over) = layers(painter, area, Rect::EVERYTHING, paper, appearance);
    shapes.extend(over);
    shapes
}

/// The paper's shadow when it is [`Appearance::lifted`], and its fill, then the frame and edge
/// over the grid, clipped to `area`; frame texts must stay within `text_area`. Uniform
/// presentation fills with the canvas colour.
fn layers(painter: &Painter, area: Rect, text_area: Rect, paper: &Paper, appearance: Appearance) -> (Vec<Shape>, Vec<Shape>) {
    let t = Tokens::get();
    let mut under = Vec::new();
    let shadow = paper.sheet.translate(theme::SCHEMATIC_PAPER_SHADOW).intersect(area);
    if appearance.lifted() && shadow.is_positive() {
        under.push(Shape::rect_filled(shadow, 0, Color32::from_black_alpha(theme::SCHEMATIC_PAPER_SHADOW_ALPHA)));
    }
    let on_paper = paper.sheet.intersect(area);
    if on_paper.is_positive() {
        under.push(Shape::rect_filled(on_paper, 0, appearance.fill()));
    }
    let ink = Stroke::new(theme::SCHEMATIC_PAPER_BORDER, t.canvas_ink);
    let mut over: Vec<Shape> =
        paper.frame.lines.iter().filter_map(|&[a, b]| clip(a, b, area)).map(|points| Shape::line_segment(points, ink)).collect();
    for text in paper.frame.texts.iter().filter(|text| text.size >= MIN_TEXT_SIZE && !text.text.is_empty()) {
        // Labels are dimmer than values but use the drawing palette's ink, which reads on the
        // themed canvas and paper; the interface's dim text is not held to them.
        let color = if text.label { Tokens::drawing().text_dim } else { t.canvas_ink };
        let galley = canvas_text::layout_runs(painter, &runs(text, color), FontId::proportional(text.size));
        let bounds = Align2([text.align, Align::Center]).anchor_size(text.at, galley.size());
        if bounds.intersects(area) && text_area.contains_rect(bounds) {
            over.push(Shape::galley(bounds.min, galley, color));
        }
    }
    let edge = Stroke::new(1.0, t.border);
    let [min, max] = [paper.sheet.min, paper.sheet.max];
    let corners = [min, pos2(max.x, min.y), max, pos2(min.x, max.y)];
    over.extend((0..4).filter_map(|i| clip(corners[i], corners[(i + 1) % 4], area)).map(|points| Shape::line_segment(points, edge)));
    (under, over)
}

/// Split a frame text into its plain and unresolved runs, with their colours.
fn runs(text: &FrameText, color: Color32) -> Vec<(&str, Color32)> {
    let mut out = Vec::new();
    let mut from = 0;
    for range in &text.unknown {
        if let (Some(plain), Some(unknown)) = (text.text.get(from..range.start), text.text.get(range.clone())) {
            out.push((plain, color));
            out.push((unknown, Tokens::get().schematic_unresolved));
            from = range.end;
        }
    }
    out.push((text.text.get(from..).unwrap_or(""), color));
    out.retain(|(run, _)| !run.is_empty());
    out
}

/// The part of the segment from `a` to `b` inside `area` (Liang-Barsky), or `None` when it
/// misses the area.
fn clip(a: Pos2, b: Pos2, area: Rect) -> Option<[Pos2; 2]> {
    let d = b - a;
    let (mut t0, mut t1) = (0.0_f32, 1.0_f32);
    for (p, q) in [(-d.x, a.x - area.left()), (d.x, area.right() - a.x), (-d.y, a.y - area.top()), (d.y, area.bottom() - a.y)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
            continue;
        }
        let t = q / p;
        if p < 0.0 {
            t0 = t0.max(t);
        } else {
            t1 = t1.min(t);
        }
        if t0 > t1 {
            return None;
        }
    }
    Some([a + d * t0, a + d * t1])
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;

    /// Collect every point a backdrop's shapes reach, to check clipping.
    fn points(shapes: &[Shape]) -> Vec<Pos2> {
        shapes
            .iter()
            .flat_map(|shape| match shape {
                Shape::LineSegment { points, .. } => points.to_vec(),
                Shape::Rect(rect) => vec![rect.rect.min, rect.rect.max],
                Shape::Circle(circle) => vec![circle.center],
                Shape::Vec(_) => panic!("nested shapes"),
                _ => Vec::new(),
            })
            .collect()
    }

    /// The centres of a backdrop's grid dots.
    fn dots(shapes: &[Shape]) -> Vec<Pos2> {
        shapes.iter().filter_map(|shape| if let Shape::Circle(dot) = shape { Some(dot.center) } else { None }).collect()
    }

    #[test]
    fn paper_backdrop_stays_inside_its_area_and_follows_the_grid_preference() {
        let area = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        let grid = Grid { origin: Pos2::ZERO, step: 10.0, opacity: 100, outside_paper: false };
        let sheet = Rect::from_min_size(pos2(-50.0, 100.0), vec2(300.0, 400.0));
        let border = sheet.shrink(5.0);
        let lines =
            vec![[border.left_top(), border.right_top()], [border.right_top(), border.right_bottom()], [border.left_bottom(), pos2(500.0, 700.0)]];
        let paper = Paper { sheet, frame: Frame { lines, texts: Vec::new() } };
        let ctx = egui::Context::default();
        let painter = Painter::new(ctx.clone(), egui::LayerId::background(), area);
        for dark in [true, false] {
            theme::apply(&ctx, dark);
            let t = Tokens::get();
            let appearance = Appearance::default();
            let shapes = backdrop(&painter, area, Rect::EVERYTHING, Some(&paper), grid, appearance);
            let Shape::Rect(surround) = &shapes[0] else { panic!("canvas first") };
            assert_eq!(surround.fill, t.backdrop, "the workspace around the paper takes the theme's backdrop");
            assert_eq!(t.backdrop, t.canvas, "PCBcraft's own palettes use one colour for both");
            // A theme's backdrop surrounds the sheet; the sheet itself keeps the drawing canvas.
            let themed = Appearance { surround: Color32::from_rgb(0, 128, 128), ..appearance };
            let themed_shapes = backdrop(&painter, area, Rect::EVERYTHING, Some(&paper), grid, themed);
            let Shape::Rect(around) = &themed_shapes[0] else { panic!("backdrop first") };
            assert_eq!(around.fill, themed.surround);
            assert!(
                themed_shapes.iter().any(|shape| matches!(shape, Shape::Rect(rect) if rect.rect == sheet.intersect(area) && rect.fill == t.canvas))
            );
            let bare = backdrop(&painter, area, Rect::EVERYTHING, None, grid, themed);
            let Shape::Rect(whole) = &bare[0] else { panic!("canvas first") };
            assert_eq!(whole.fill, t.canvas, "a sheet without paper is all drawing surface");
            assert!(shapes.iter().any(|shape| matches!(shape, Shape::Rect(rect) if rect.rect == sheet.intersect(area) && rect.fill == t.canvas)));
            assert!(!shapes.iter().any(|shape| matches!(shape, Shape::Rect(rect) if rect.fill.a() < 255)), "uniform paper has no shadow");
            for color in [t.schematic_paper, Color32::from_rgb(50, 70, 90)] {
                let appearance = Appearance { paper: Some(color), ..appearance };
                let styled = backdrop(&painter, area, Rect::EVERYTHING, Some(&paper), grid, appearance);
                assert!(
                    styled
                        .iter()
                        .any(|shape| matches!(shape, Shape::Rect(rect) if rect.rect == sheet.intersect(area) && rect.fill == appearance.fill()))
                );
            }
            assert!(points(&shapes).iter().all(|p| area.expand(0.01).contains(*p)));
            let on_paper = dots(&shapes);
            assert!(!on_paper.is_empty());
            assert!(on_paper.iter().all(|dot| sheet.contains(*dot)), "grid dots only on the paper when outside is off");
            let everywhere = dots(&backdrop(&painter, area, Rect::EVERYTHING, Some(&paper), Grid { outside_paper: true, ..grid }, appearance));
            assert!(everywhere.iter().any(|dot| !sheet.contains(*dot)), "the grid continues outside the paper when on");
            assert_eq!(
                everywhere.len(),
                dots(&backdrop(&painter, area, Rect::EVERYTHING, None, grid, appearance)).len(),
                "the same grid as a sheet without paper"
            );
            let off = backdrop(
                &painter,
                area,
                Rect::EVERYTHING,
                Some(&Paper { sheet: sheet.translate(vec2(1000.0, 0.0)), frame: paper.frame.clone() }),
                grid,
                appearance,
            );
            assert!(points(&off).iter().all(|p| area.expand(0.01).contains(*p)));
        }
    }

    /// Colours already apart are kept; otherwise the stage moves away from the paper, darker
    /// behind a light sheet and lighter behind a dark one, and the paper keeps its colour.
    #[test]
    fn the_stage_stands_off_the_paper() {
        let apart = (Color32::from_rgb(0, 128, 128), Color32::WHITE);
        assert_eq!(stage_and_paper(apart.1, apart.0), apart, "SolidCraft 95's teal already stands off white paper");
        for (paper, backdrop) in
            [(Color32::from_rgb(242, 242, 242), Color32::from_rgb(236, 238, 240)), (Color32::from_rgb(43, 47, 54), Color32::from_rgb(40, 44, 52))]
        {
            let (stage, kept) = stage_and_paper(paper, backdrop);
            assert_eq!(kept, paper, "the paper keeps its colour");
            assert!((lightness(stage) - lightness(paper)).abs() >= STAND_OFF, "{stage:?} stands off {paper:?}");
            assert_eq!(lightness(stage) < lightness(backdrop), lightness(paper) >= 0.5, "the stage moves away from the paper");
        }
        let same = Color32::from_rgb(200, 200, 200);
        let (stage, paper) = stage_and_paper(same, same);
        assert_ne!(stage, paper, "one colour still gives a visible sheet");
    }

    /// A uniform page in one colour has no shadow; one whose canvas differs from its surround, as
    /// a shared theme's sheet does, and shaded or custom paper, cast one.
    #[test]
    fn a_sheet_apart_from_its_surround_casts_a_shadow() {
        let one = Appearance { canvas: Color32::WHITE, surround: Color32::WHITE, paper: None };
        assert!(!one.lifted());
        assert!(Appearance { surround: Color32::from_rgb(0, 128, 128), ..one }.lifted());
        assert!(Appearance { paper: Some(Color32::WHITE), ..one }.lifted());
        let area = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        let paper = Paper { sheet: Rect::from_min_size(pos2(50.0, 50.0), vec2(200.0, 150.0)), frame: Frame::default() };
        let painter = Painter::new(egui::Context::default(), egui::LayerId::background(), area);
        let shadowed =
            |appearance| sheet(&painter, area, &paper, appearance).iter().any(|shape| matches!(shape, Shape::Rect(rect) if rect.fill.a() < 255));
        assert!(!shadowed(one));
        assert!(shadowed(Appearance { surround: Color32::from_rgb(0, 128, 128), ..one }));
        let card = card(paper.sheet, 4.0, Color32::WHITE);
        assert!(matches!(&card[1], Shape::Rect(rect) if rect.fill == Color32::WHITE && rect.rect == paper.sheet), "an opaque card");
    }

    /// A text crossing into a neighbouring area is left out of this one, while lines are clipped
    /// and a text inside the bounds is kept.
    #[test]
    fn frame_texts_stay_within_their_text_area() {
        let sheet = Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 200.0));
        let text =
            |x: f32| FrameText { at: pos2(x, 100.0), size: 10.0, align: Align::Center, label: false, text: "Title".into(), unknown: Vec::new() };
        let frame = Frame { lines: vec![[pos2(0.0, 50.0), pos2(400.0, 50.0)]], texts: vec![text(50.0), text(200.0)] };
        let paper = Paper { sheet, frame };
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        let painter = Painter::new(ctx, egui::LayerId::background(), sheet);
        let grid = Grid { origin: Pos2::ZERO, step: 10.0, opacity: 0, outside_paper: false };
        let left = Rect::from_min_max(pos2(0.0, 0.0), pos2(200.0, 200.0));
        let galleys = |shapes: &[Shape]| shapes.iter().filter(|shape| matches!(shape, Shape::Text(_))).count();
        let appearance = Appearance::default();
        assert_eq!(galleys(&backdrop(&painter, left, Rect::EVERYTHING, Some(&paper), grid, appearance)), 2, "a clipping canvas keeps both");
        let segment = backdrop(&painter, left, left, Some(&paper), grid, appearance);
        assert_eq!(galleys(&segment), 1, "the text straddling x = 200 belongs to neither segment");
        assert!(segment.iter().any(|shape| matches!(shape, Shape::LineSegment { points, .. } if points[1].x == 200.0)), "lines are clipped");
    }

    #[test]
    fn unresolved_runs_are_coloured_and_lines_are_clipped() {
        let text = FrameText {
            at: Pos2::ZERO,
            size: 10.0,
            align: Align::Min,
            label: false,
            text: "@project.Nope Ltd".into(),
            unknown: std::iter::once(0..13).collect(),
        };
        assert_eq!(runs(&text, Color32::BLACK), vec![("@project.Nope", theme::SCHEMATIC_UNRESOLVED), (" Ltd", Color32::BLACK)]);
        let plain = FrameText { unknown: Vec::new(), ..text };
        assert_eq!(runs(&plain, Color32::BLACK), vec![("@project.Nope Ltd", Color32::BLACK)]);
        let area = Rect::from_min_size(Pos2::ZERO, vec2(10.0, 10.0));
        assert_eq!(clip(pos2(-10.0, 5.0), pos2(20.0, 5.0), area), Some([pos2(0.0, 5.0), pos2(10.0, 5.0)]));
        assert_eq!(clip(pos2(-10.0, -10.0), pos2(5.0, 5.0), area), Some([pos2(0.0, 0.0), pos2(5.0, 5.0)]));
        assert_eq!(clip(pos2(-10.0, 20.0), pos2(20.0, 20.0), area), None);
        assert_eq!(clip(pos2(11.0, 0.0), pos2(20.0, 9.0), area), None);
    }
}
