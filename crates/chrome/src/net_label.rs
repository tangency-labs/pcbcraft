//! Original named-net drawings, with geometry and hit bounds shared by editor presentation.
use crate::{Tokens, theme};
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, Vec2, vec2};

/// Visual treatment independent of electrical graph semantics.
#[derive(Clone, Copy)]
pub enum Style {
    Local,
    /// A global tag, outlined for its signal direction when it has one.
    Global(Option<Shape>),
    /// A vector bus label: local-style text over a heavy bus stub with a width slash. It makes
    /// no contact, so it never shows the open-pin ring.
    Bus,
}

/// Signal direction drawn by a global label's outline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Input,
    Output,
    Bidirectional,
    TriState,
    Passive,
}

/// Optional net-name appearance uses physical screen offsets supplied by the editor.
#[derive(Clone, Copy)]
pub struct Text {
    pub offset: Option<Vec2>,
    pub height: f32,
    pub rotation: u16,
    pub align: egui::Align,
    pub visible: bool,
    pub show_name: bool,
}

/// Exact name geometry is independent of the electrical anchor and glyph bounds.
pub struct NameInk {
    pub anchor: Pos2,
    pub bounds: Rect,
}

struct Ink {
    bounds: Rect,
    name: Option<NameInk>,
}

/// Paint an upright name and quarter-turned anchor glyph. Return the complete ink/anchor
/// bounds so pointer hit testing follows the actual text at every interface scale and zoom.
/// Connected anchors omit their open-pin ring; callers resolve actual local contact.
#[allow(clippy::too_many_arguments)]
pub fn paint(painter: &Painter, at: Pos2, name: &str, style: Style, rotation: u16, step: f32, color: Color32, connected: bool) -> Rect {
    draw(painter, at, name, style, rotation, step, color, true, connected, None).bounds
}

/// Measure the same glyph and text without adding shapes to the scene.
pub fn bounds(painter: &Painter, at: Pos2, name: &str, style: Style, rotation: u16, step: f32) -> Rect {
    draw(painter, at, name, style, rotation, step, Tokens::get().text, false, false, None).bounds
}

/// Paint an anchor and its independently configured name without changing contact geometry.
#[allow(clippy::too_many_arguments)]
pub fn paint_with_text(
    painter: &Painter,
    at: Pos2,
    name: &str,
    style: Style,
    rotation: u16,
    step: f32,
    color: Color32,
    connected: bool,
    text: Option<&Text>,
) -> Rect {
    draw(painter, at, name, style, rotation, step, color, true, connected, text).bounds
}

/// Measure exactly the text/glyph ink painted by `paint_with_text` for picking and selection.
#[allow(clippy::too_many_arguments)]
pub fn bounds_with_text(painter: &Painter, at: Pos2, name: &str, style: Style, rotation: u16, step: f32, text: Option<&Text>) -> Rect {
    draw(painter, at, name, style, rotation, step, Tokens::get().text, false, false, text).bounds
}

/// Measure only the visible net name using the exact painter layout, including manual offsets,
/// alignment and rotation. Hidden names return None and cannot acquire independent text input.
#[allow(clippy::too_many_arguments)]
pub fn name_ink(painter: &Painter, at: Pos2, name: &str, style: Style, rotation: u16, step: f32, text: Option<&Text>) -> Option<NameInk> {
    draw(painter, at, name, style, rotation, step, Tokens::get().text, false, false, text).name
}

/// The middle of a global tag's far end, where text that follows the label starts.
pub fn tag_end(painter: &Painter, at: Pos2, name: &str, rotation: u16, step: f32) -> Pos2 {
    let scale = tag_scale(step);
    at + turned(vec2(tag_width(painter, name, scale, Tokens::get().text), 0.), rotation) * scale
}

/// Glyphs are drawn in tenths of a grid step, down to a readable minimum.
fn tag_scale(step: f32) -> f32 {
    (step / 10.0).max(0.4)
}

/// A label-space vector turned to the label's rotation in screen axes.
fn turned(v: Vec2, rotation: u16) -> Vec2 {
    match rotation {
        90 => vec2(v.y, -v.x),
        180 => -v,
        270 => vec2(-v.y, v.x),
        _ => v,
    }
}

/// Length of a global tag in unscaled label space.
fn tag_width(painter: &Painter, name: &str, scale: f32, color: Color32) -> f32 {
    crate::canvas_text::layout_no_wrap(painter, name.into(), FontId::proportional(Tokens::get().font_label * scale), color).size().x / scale + 14.
}

/// Keep text measurement and painted geometry aligned for hit testing.
#[allow(clippy::too_many_arguments)]
fn draw(
    painter: &Painter,
    at: Pos2,
    name: &str,
    style: Style,
    rotation: u16,
    step: f32,
    color: Color32,
    paint: bool,
    connected: bool,
    text: Option<&Text>,
) -> Ink {
    let mut name_ink = None;
    let scale = tag_scale(step);
    let transform = |v: Vec2| at + turned(v, rotation) * scale;
    let stroke = Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, color);
    let mut bounds = Rect::from_center_size(at, vec2(8., 8.));
    let mut line = |a, b| {
        let a = transform(a);
        let b = transform(b);
        if paint {
            painter.line_segment([a, b], stroke);
        }
        bounds = bounds.union(Rect::from_two_pos(a, b));
    };
    let offset = match style {
        Style::Local => vec2(4., -10.),
        Style::Bus => {
            // The width slash goes first: `line` borrows `bounds` until its last use.
            line(vec2(7., 4.), vec2(13., -4.));
            let heavy = Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE * 3., color);
            let (a, b) = (transform(vec2(0., 0.)), transform(vec2(20., 0.)));
            if paint {
                painter.line_segment([a, b], heavy);
            }
            bounds = bounds.union(Rect::from_two_pos(a, b).expand(heavy.width / 2.));
            vec2(4., -10.)
        }
        Style::Global(shape) => {
            let width = tag_width(painter, name, scale, color);
            let tag = global_tag(shape, width);
            for pair in tag.outline.windows(2) {
                line(pair[0], pair[1]);
            }
            if let Some([a, b]) = tag.bar {
                line(a, b);
            }
            vec2(tag.middle, 0.)
        }
    };
    if text.is_none_or(|text| text.visible) {
        let label_at = text.and_then(|t| t.offset).map_or_else(|| transform(offset), |offset| at + offset);
        let align = text.map_or_else(
            || {
                if matches!(style, Style::Local | Style::Bus) {
                    if rotation == 180 { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER }
                } else {
                    Align2::CENTER_CENTER
                }
            },
            |t| Align2([t.align, egui::Align::Center]),
        );
        let size = text.map_or(step, |t| t.height);
        let name = if text.is_some_and(|t| t.show_name) { format!("Net name: {name}") } else { name.to_owned() };
        let galley = crate::canvas_text::layout_no_wrap(painter, name, FontId::proportional(size.max(1.)), color);
        let text_bounds = align.anchor_size(label_at, galley.size());
        let mut shape = egui::epaint::TextShape::new(text_bounds.min, galley, color);
        if let Some(text) = text {
            shape = shape.with_angle_and_anchor(-(text.rotation as f32).to_radians(), align);
        } else if matches!(style, Style::Global(_)) {
            let upright = rotation % 180;
            shape = shape.with_angle_and_anchor(-(upright as f32).to_radians(), Align2::CENTER_CENTER);
        }
        let name_bounds = shape.visual_bounding_rect();
        bounds = bounds.union(name_bounds);
        name_ink = Some(NameInk { anchor: label_at, bounds: name_bounds });
        if paint {
            painter.add(shape);
        }
    }
    // A small anchor marks the exact electrical contact, independent of glyph orientation.
    if paint && !connected && !matches!(style, Style::Bus) {
        painter.circle_stroke(at, 2.0, stroke);
    }
    Ink { bounds: bounds.expand(3.), name: name_ink }
}

/// A global tag in unscaled label space: the anchor at the origin, the tag running along +x
/// to `width` and nine units either side of the axis.
struct GlobalTag {
    /// Closed outline, its first point repeated at the end.
    outline: Vec<Vec2>,
    /// A tri-state tag's bar across its inner end.
    bar: Option<[Vec2; 2]>,
    /// Where the name is centered along the axis.
    middle: f32,
}

/// Outline for a global label's shape, every shape within the same `width` so hit bounds and
/// spacing stay the same. A point at the anchor reads as a signal coming in, a point at the far
/// end as one going out, both ends as bidirectional and a square tag as passive. An input tag
/// also has a notched far end, like an arrow's tail, so it differs from the plain tag. Tri-state
/// adds a bar behind a shallower anchor point of the bidirectional outline. No shape keeps the plain tag pointing at the anchor.
fn global_tag(shape: Option<Shape>, width: f32) -> GlobalTag {
    // Shapes shaped at both ends use half-length noses, so the name keeps the same margin.
    let (n, h, m) = (7., 9., 3.5);
    let both = vec![vec2(0., 0.), vec2(m, -h), vec2(width - m, -h), vec2(width, 0.), vec2(width - m, h), vec2(m, h), vec2(0., 0.)];
    let (outline, bar, middle) = match shape {
        None => (vec![vec2(0., 0.), vec2(n, -h), vec2(width, -h), vec2(width, h), vec2(n, h), vec2(0., 0.)], None, width / 2. + 3.),
        Some(Shape::Input) => {
            (vec![vec2(0., 0.), vec2(m, -h), vec2(width, -h), vec2(width - m, 0.), vec2(width, h), vec2(m, h), vec2(0., 0.)], None, width / 2.)
        }
        Some(Shape::Output) => {
            (vec![vec2(0., -h), vec2(width - n, -h), vec2(width, 0.), vec2(width - n, h), vec2(0., h), vec2(0., -h)], None, (width - n) / 2.)
        }
        Some(Shape::Bidirectional) => (both, None, width / 2.),
        Some(Shape::TriState) => {
            // A shallow anchor chevron keeps the bar clear of the name.
            let c = h / 4.;
            let outline = vec![vec2(0., 0.), vec2(c, -h), vec2(width - m, -h), vec2(width, 0.), vec2(width - m, h), vec2(c, h), vec2(0., 0.)];
            (outline, Some([vec2(c, -h), vec2(c, h)]), width / 2.)
        }
        Some(Shape::Passive) => (vec![vec2(0., -h), vec2(width, -h), vec2(width, h), vec2(0., h), vec2(0., -h)], None, width / 2.),
    };
    GlobalTag { outline, bar, middle }
}
