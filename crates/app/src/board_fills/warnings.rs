//! Screen-legible patterns on the existing copper triangles. The GPU clips the pattern to the
//! same holes and hatch openings as the fill; zoom never generates extra line geometry.
use egui::{Align2, Color32, FontId, Id, Mesh, Painter, Rect, TextureHandle, pos2, vec2};
use pcbcraft_engine::board::fill::IslandStatus;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Pattern {
    Crosses,
    Stripes,
    Dots,
}

impl Pattern {
    pub(super) fn for_status(status: IslandStatus) -> Option<Self> {
        match status {
            IslandStatus::Connected => None,
            IslandStatus::Floating => Some(Self::Crosses),
            IslandStatus::Split | IslandStatus::Unanchored => Some(Self::Stripes),
            IslandStatus::Unknown => Some(Self::Dots),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Crosses => "Floating copper",
            Self::Stripes => "Split / unanchored",
            Self::Dots => "Unknown connection",
        }
    }

    /// Cache just three 16-point tiles per egui context, not per board, fill or frame.
    fn texture(self, p: &Painter) -> TextureHandle {
        let ctx = p.ctx();
        let key = Id::unique(("retained copper pattern", self));
        if let Some(texture) = ctx.data(|data| data.get_temp::<TextureHandle>(key)) {
            return texture;
        }
        let ink = match self {
            Self::Crosses => Color32::from_rgb(255, 127, 98),
            Self::Stripes => Color32::from_rgb(255, 215, 96),
            Self::Dots => Color32::WHITE,
        };
        let mut tile = egui::ColorImage::filled([16, 16], ink.gamma_multiply(0.10));
        for y in 0..16 {
            for x in 0..16 {
                let stripe = (x + y) % 16 < 3;
                let marked = match self {
                    Self::Crosses => stripe || (x + 16 - y) % 16 < 3,
                    Self::Stripes => stripe,
                    Self::Dots => (6..10).contains(&x) && (6..10).contains(&y),
                };
                if marked {
                    tile.pixels[y * 16 + x] = ink;
                }
            }
        }
        let texture = ctx.load_texture(self.label(), tile, egui::TextureOptions::LINEAR_REPEAT);
        ctx.data_mut(|data| data.insert_temp(key, texture.clone()));
        texture
    }

    /// Mirror the texture along with the copper. Screen spacing remains readable at any zoom.
    pub(super) fn paint(self, p: &Painter, mut mesh: Mesh, mirrored: bool, opacity: Color32) {
        mesh.texture_id = self.texture(p).id();
        for vertex in &mut mesh.vertices {
            let offset = vertex.pos - p.clip_rect().center();
            vertex.uv = pos2(if mirrored { -offset.x } else { offset.x } / 16., offset.y / 16.);
            vertex.color = opacity;
        }
        p.add(egui::Shape::mesh(mesh));
    }
}

/// Backdrop fill for the canvas copper warning legend.
pub(crate) const LEGEND_BG: Color32 = Color32::from_black_alpha(220);

const LEGEND_MARGIN: f32 = 8.0;
const LEGEND_WIDTH: f32 = 180.0;
const LEGEND_ROW_HEIGHT: f32 = 22.0;
const LEGEND_PAD_Y: f32 = 8.0;
const LEGEND_AVOID_GAP: f32 = 4.0;

/// Compute the canvas-space rectangle for the copper warning legend.
///
/// Outside focused island review (`avoid == None`), this returns the standard top-left legend
/// placement. While reviewing a focused island (`avoid == Some(bounds)`), it keeps the standard
/// top-left placement when that stays clear of the island's projected copper, highlight halo and
/// marker; otherwise it relocates to the first corner of the uncovered canvas (or full canvas)
/// that fits inside `rect` without intersecting `avoid` or any covering card in `cards`, or
/// returns `None` to omit the legend when no non-intersecting visible placement exists.
pub(crate) fn legend_rect(rect: Rect, pattern_count: usize, avoid: Option<Rect>, cards: &[Rect]) -> Option<Rect> {
    if pattern_count == 0 {
        return None;
    }
    let size = vec2(LEGEND_WIDTH, LEGEND_PAD_Y + LEGEND_ROW_HEIGHT * pattern_count as f32);
    let default_panel = Rect::from_min_size(rect.left_top() + vec2(LEGEND_MARGIN, LEGEND_MARGIN), size);
    let Some(avoid) = avoid.filter(|bounds| bounds.is_finite()) else {
        return Some(default_panel);
    };
    let keep_out = avoid.expand(LEGEND_AVOID_GAP);
    if !default_panel.intersects(keep_out) {
        return Some(default_panel);
    }

    let corners_of = |area: Rect| {
        [
            Rect::from_min_size(area.left_top() + vec2(LEGEND_MARGIN, LEGEND_MARGIN), size),
            Rect::from_min_size(pos2(area.right() - LEGEND_MARGIN - size.x, area.top() + LEGEND_MARGIN), size),
            Rect::from_min_size(pos2(area.left() + LEGEND_MARGIN, area.bottom() - LEGEND_MARGIN - size.y), size),
            Rect::from_min_size(pos2(area.right() - LEGEND_MARGIN - size.x, area.bottom() - LEGEND_MARGIN - size.y), size),
        ]
    };
    let valid = |candidate: Rect| {
        rect.contains_rect(candidate)
            && !candidate.intersects(keep_out)
            && cards.iter().all(|card| !card.is_positive() || !card.intersects(candidate))
    };

    let clear = pcbcraft_chrome::workspace::catalog::uncovered(rect, cards);
    if clear.is_positive() {
        for candidate in corners_of(clear) {
            if valid(candidate) {
                return Some(candidate);
            }
        }
    }
    for candidate in corners_of(rect) {
        if valid(candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Only list warnings painted by this frame's two visible-layer passes. No input capture.
pub(crate) fn legend(p: &Painter, rect: Rect, patterns: &std::collections::BTreeSet<Pattern>, avoid: Option<Rect>, cards: &[Rect]) {
    let Some(panel) = legend_rect(rect, patterns.len(), avoid, cards) else {
        return;
    };
    p.rect_filled(panel, 4., LEGEND_BG);
    for (index, pattern) in patterns.iter().enumerate() {
        let sample = Rect::from_min_size(panel.min + vec2(6., 7. + index as f32 * LEGEND_ROW_HEIGHT), vec2(24., 16.));
        p.image(pattern.texture(p).id(), sample, Rect::from_min_max(pos2(0., 0.), pos2(1.5, 1.)), Color32::WHITE);
        p.text(sample.right_center() + vec2(6., 0.), Align2::LEFT_CENTER, pattern.label(), FontId::proportional(13.), Color32::WHITE);
    }
}
