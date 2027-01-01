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

/// Place a legend of `size` at the bottom left of the `uncovered` part of the canvas `rect`, when it
/// fits there below `heading`, the lower edge of the board heading; otherwise at the top left of `rect`.
fn legend_panel(rect: Rect, uncovered: Option<Rect>, heading: f32, size: egui::Vec2) -> Rect {
    let margin = vec2(8., 8.);
    let free = uncovered.map(|free| free.with_min_y(free.top().max(heading)));
    let corner = match free.filter(|free| free.width() >= size.x + 2. * margin.x && free.height() >= size.y + 2. * margin.y) {
        Some(free) => free.left_bottom() + vec2(margin.x, -margin.y - size.y),
        None => rect.left_top() + margin,
    };
    Rect::from_min_size(corner, size)
}

/// Only list warnings painted by this frame's two visible-layer passes. No input capture. The
/// legend sits at the bottom left of the `uncovered` part of the canvas `rect`, where no card hides
/// it and below the board heading. Without room there, and in an offscreen picture, it sits at the
/// top left of the canvas.
pub(crate) fn legend(p: &Painter, rect: Rect, uncovered: Option<Rect>, patterns: &std::collections::BTreeSet<Pattern>) {
    if patterns.is_empty() {
        return;
    }
    let size = vec2(180., 8. + 22. * patterns.len() as f32);
    let panel = legend_panel(rect, uncovered, pcbcraft_chrome::workspace::canvas_heading_bottom(p.ctx(), rect), size);
    p.rect_filled(panel, 4., Color32::from_black_alpha(220));
    for (index, pattern) in patterns.iter().enumerate() {
        let sample = Rect::from_min_size(panel.min + vec2(6., 7. + index as f32 * 22.), vec2(24., 16.));
        p.image(pattern.texture(p).id(), sample, Rect::from_min_max(pos2(0., 0.), pos2(1.5, 1.)), Color32::WHITE);
        p.text(sample.right_center() + vec2(6., 0.), Align2::LEFT_CENTER, pattern.label(), FontId::proportional(13.), Color32::WHITE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The legend never reaches into the heading's band: a strip that is too low below the heading
    /// counts as no room.
    #[test]
    fn the_legend_stays_below_the_board_heading() {
        let canvas = Rect::from_min_size(egui::pos2(0., 100.), vec2(800., 600.));
        let (heading, size) = (144., vec2(180., 30.));
        let strip = |height: f32| Some(Rect::from_min_size(egui::pos2(260., 100.), vec2(500., height)));
        let top_left = Rect::from_min_size(egui::pos2(8., 108.), size);
        assert_eq!(legend_panel(canvas, strip(89.), heading, size), top_left);
        let placed = legend_panel(canvas, strip(90.), heading, size);
        assert_eq!(placed, Rect::from_min_size(egui::pos2(268., 152.), size));
        assert_eq!(legend_panel(canvas, None, heading, size), top_left);
    }
}
