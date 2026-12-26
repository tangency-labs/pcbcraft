//! Rows of a supply tree: rails, the parts that feed them and the parts they feed, joined by
//! connecting lines. Each kind of row has its own marker shape as well as its own colour, so the
//! kinds stay apart in one-colour themes. The caller owns the tree, its folds and its selection.

use crate::{Tokens, fonts, workspace::elided};
use egui::{Color32, FontId, Pos2, Rect, Role, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};

/// Height of one row. Rows must follow each other without a gap for their lines to join.
pub const ROW_HEIGHT: f32 = 26.0;
const INDENT: f32 = 20.0;
const ARROW: f32 = 18.0;
const MARKER: f32 = 18.0;
const WARNING_SIGN_WIDTH: f32 = 16.0;

/// What a row stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Rail,
    Source,
    PowerSymbol,
    Converter,
    Load,
    /// A part listed outside the tree.
    Note,
}

impl Kind {
    /// The kinds the legend explains, in the order a supply is read.
    const LEGEND: [(Self, &'static str); 5] =
        [(Self::Rail, "Rail"), (Self::Source, "Source"), (Self::PowerSymbol, "Power symbol"), (Self::Converter, "Converter"), (Self::Load, "Load")];

    /// Named highlight colours of the active theme. Red is left to warnings.
    fn color(self) -> Color32 {
        let [_, orange, green, blue, purple] = solidcraft_theme::Tokens::get().library_highlights;
        match self {
            Self::Rail => blue,
            Self::Source => green,
            Self::Converter => purple,
            Self::Load => orange,
            Self::PowerSymbol | Self::Note => Tokens::get().text_dim,
        }
    }

    /// Bar for a rail, disc for a source, ring for a power symbol, diamond for a converter and
    /// square for a load.
    fn paint(self, p: &egui::Painter, center: Pos2) {
        let color = self.color();
        match self {
            Self::Rail => {
                p.rect_filled(Rect::from_center_size(center, vec2(13.0, 5.0)), 2.0, color);
            }
            Self::Source => {
                p.circle_filled(center, 5.0, color);
            }
            Self::PowerSymbol => {
                p.circle_stroke(center, 4.0, Stroke::new(1.5, color));
            }
            Self::Converter => {
                let corners = [vec2(0.0, -6.0), vec2(6.0, 0.0), vec2(0.0, 6.0), vec2(-6.0, 0.0)];
                p.add(Shape::convex_polygon(corners.map(|corner| center + corner).to_vec(), color, Stroke::NONE));
            }
            Self::Load => {
                p.rect_filled(Rect::from_center_size(center, vec2(9.0, 9.0)), 1.0, color);
            }
            Self::Note => {
                p.circle_filled(center, 2.5, color);
            }
        }
    }
}

/// One row of the tree.
#[derive(Clone, Copy, Debug)]
pub struct Row<'a> {
    /// One entry per level above this row: whether that level's line continues below it, because
    /// the ancestor there, or for the last entry the row itself, has a later sibling.
    pub lines: &'a [bool],
    /// Maximum number of levels in the tree, including folded branches.
    pub tree_depth: usize,
    /// `Some(open)` for a row with children.
    pub fold: Option<bool>,
    pub kind: Kind,
    pub name: &'a str,
    pub detail: &'a str,
    /// Short warning text drawn beside the name.
    pub warning: Option<&'a str>,
    pub accessibility_label: &'a str,
    pub tip: &'a str,
    pub selected: bool,
}

/// What a click on a row asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowResponse {
    pub clicked: bool,
    pub fold: bool,
}

/// Explain the row markers in one wrapping line.
pub fn legend(ui: &mut Ui) {
    let t = Tokens::get();
    ui.horizontal_wrapped(|ui| {
        for (kind, label) in Kind::LEGEND {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = t.space_3;
                let (rect, _) = ui.allocate_exact_size(vec2(MARKER, t.space_16), Sense::hover());
                kind.paint(ui.painter(), rect.center());
                ui.label(egui::RichText::new(label).size(t.font_small).color(t.text_dim));
            });
        }
    });
}

/// Reserve the disclosure, marker and a readable label even on the deepest row.
/// Scale all columns together so connecting lines still meet between rows.
fn column_width(width: f32, depth: usize) -> f32 {
    let available = (width - ARROW - MARKER - 80.0).max(0.0);
    INDENT.min(available / depth.max(1) as f32)
}

/// Draw one row across the available width. The disclosure arrow folds without clicking the row.
/// The row is published for automation as `handle` and its arrow as `handle:fold`. A row that is
/// scrolled out of view only takes up its space.
pub fn row(ui: &mut Ui, id: egui::Id, row: &Row<'_>, handle: &str) -> RowResponse {
    let t = Tokens::get();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return RowResponse::default();
    }
    let indent = column_width(rect.width(), row.tree_depth.max(row.lines.len()));
    let left = rect.left() + row.lines.len() as f32 * indent;
    let arrow_rect = Rect::from_min_max(pos2(left, rect.top()), pos2(left + ARROW, rect.bottom()));
    let body = Rect::from_min_max(pos2(arrow_rect.right(), rect.top()), rect.max);
    let response = ui.interact(body, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), row.selected, row.accessibility_label));
    crate::automation::publish(ui, &response, handle);

    let p = ui.painter();
    if row.selected {
        p.rect_filled(body, t.radius_sm, t.accent_soft);
    } else if response.hovered() || response.has_focus() {
        p.rect_filled(body, t.radius_sm, t.hover);
    } else if row.kind == Kind::Rail {
        p.rect_filled(body.shrink2(vec2(0.0, 1.0)), t.radius_sm, row.kind.color().gamma_multiply(0.1));
    }
    if response.has_focus() {
        p.rect_stroke(body, t.radius_sm, Stroke::new(1.0, t.accent), StrokeKind::Inside);
    }
    paint_lines(p, rect, indent, body.left(), row, Stroke::new(1.0, t.text_dim.gamma_multiply(0.6)));

    let cy = rect.center().y;
    row.kind.paint(p, pos2(body.left() + MARKER / 2.0, cy));
    let right = body.right() - t.space_6;
    // Leave the gap after the name, the warning sign and at least one text slot for the warning.
    let name_right = if row.warning.is_some() { right - t.space_8 - t.space_24.max(WARNING_SIGN_WIDTH + t.space_16) } else { right };
    let start = body.left() + MARKER + t.space_4;
    let mut x = paint_text(p, pos2(start, cy), name_right, row.name, fonts::interface_heading(ui, t.font_body), t.text);
    if let Some(warning) = row.warning {
        if right - x >= t.space_24 {
            paint_warning_sign(p, pos2(x + 6.0, cy), t);
            x += WARNING_SIGN_WIDTH;
        }
        x = paint_text(p, pos2(x, cy), right, warning, FontId::proportional(t.font_body), t.error);
    }
    paint_text(p, pos2(x, cy), right, row.detail, FontId::proportional(t.font_body), t.text_dim);

    let fold = row.fold.is_some_and(|open| {
        let action = if open { "Collapse" } else { "Expand" };
        let mut arrow = ui.new_child(egui::UiBuilder::new().id_salt(id.with("fold")).max_rect(arrow_rect));
        arrow.set_clip_rect(ui.clip_rect().intersect(arrow_rect));
        let response = solidcraft_ui_kit::panel_disclosure_button_at(&mut arrow, arrow_rect, open, &format!("{action} {}", row.name));
        crate::automation::publish(ui, &response, format!("{handle}:fold"));
        response.clicked()
    });
    let clicked = response.clicked() && !fold;
    if !row.tip.is_empty() {
        response.on_hover_text(row.tip);
    }
    RowResponse { clicked, fold }
}

/// Draw one line of text from `at` (its left edge and vertical centre), cut short at `right`.
/// Returns where the next text starts.
fn paint_text(p: &egui::Painter, at: Pos2, right: f32, text: &str, font: FontId, color: Color32) -> f32 {
    let t = Tokens::get();
    let room = right - at.x;
    if text.is_empty() || room < t.space_16 {
        return at.x;
    }
    let galley = elided(p, text, font, color, room);
    // Pixel rounding must not advance the next item into its reserved space.
    let width = galley.size().x.min(room);
    p.galley(pos2(at.x, at.y - galley.size().y / 2.0), galley, color);
    at.x + width + t.space_8
}

/// A triangle with an exclamation mark, so a warning does not rely on its colour alone.
fn paint_warning_sign(p: &egui::Painter, center: Pos2, t: Tokens) {
    let corners = [vec2(0.0, -6.0), vec2(6.5, 5.0), vec2(-6.5, 5.0)];
    p.add(Shape::convex_polygon(corners.map(|corner| center + corner).to_vec(), t.error, Stroke::NONE));
    p.vline(center.x, center.y - 2.5..=center.y + 1.5, Stroke::new(1.5, t.panel));
    p.circle_filled(center + vec2(0.0, 3.3), 0.9, t.panel);
}

/// Join a row to its parent and siblings, and an open row to its first child.
fn paint_lines(p: &egui::Painter, rect: Rect, indent: f32, body_left: f32, row: &Row<'_>, stroke: Stroke) {
    let trunk = |level: usize| rect.left() + level as f32 * indent + ARROW / 2.0;
    let cy = rect.center().y;
    let depth = row.lines.len();
    for (level, continues) in row.lines.iter().enumerate() {
        let own = level + 1 == depth;
        if *continues || own {
            p.vline(trunk(level), rect.top()..=if *continues { rect.bottom() } else { cy }, stroke);
        }
        if own {
            let end = if row.fold.is_some() { trunk(depth) - 5.0 } else { body_left };
            if end > trunk(level) {
                p.hline(trunk(level)..=end, cy, stroke);
            }
        }
    }
    if row.fold == Some(true) {
        p.vline(trunk(depth), cy + 6.0..=rect.bottom(), stroke);
    }
}

#[test]
fn power_tree_columns_leave_deep_rows_reachable() {
    // Allow for frame padding and the scrollbar inside a 240-point card.
    let width = 200.;
    for depth in [0, 1, 12, 16] {
        let indent = column_width(width, depth);
        assert!(indent > 0. && indent <= INDENT);
        let label = depth as f32 * indent + ARROW + MARKER;
        assert!(width - label >= 80., "depth {depth}: {label}");
        assert_eq!(column_width(520., depth), INDENT);
    }
}

#[test]
fn power_tree_long_name_leaves_room_for_the_warning_on_a_deep_row() {
    const NAME: &str = "U12345678901234567890";
    const WARNING: &str = "Over 4.8 V rating: 5 V applied";
    let ctx = egui::Context::default();
    crate::install(&ctx);
    let paint = |warning| {
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(200.0);
            let load = Row {
                lines: &[false; 15],
                tree_depth: 15,
                fold: None,
                kind: Kind::Load,
                name: NAME,
                detail: "",
                warning,
                accessibility_label: NAME,
                tip: "",
                selected: false,
            };
            row(ui, egui::Id::unique(NAME), &load, "load");
        });
        output.textures_delta.clear();
        let mut name = None;
        let mut sign = None;
        let mut message = None;
        for paint in output.shapes {
            match &paint.shape {
                Shape::Text(text) if text.galley.text() == NAME && text.galley.elided => name = Some(paint.shape.visual_bounding_rect()),
                Shape::Path(path) if path.closed && path.points.len() == 3 => sign = Some(paint.shape.visual_bounding_rect()),
                Shape::Text(text) if text.galley.text() == WARNING => message = Some(text.pos.x),
                _ => {}
            }
        }
        (name.expect("the long name is elided"), sign, message)
    };
    let (name, sign, message) = paint(Some(WARNING));
    let sign = sign.expect("warning triangle");
    assert!(name.right() <= sign.left());
    assert!(sign.right() <= message.expect("warning text"));
    let (plain_name, sign, message) = paint(None);
    assert!(plain_name.width() > name.width());
    assert!(sign.is_none() && message.is_none());
}
