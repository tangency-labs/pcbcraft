//! The animated PCBCraft logo the desktop app shows while it starts: the three boards of
//! `assets/branding/pcbcraft.svg` drop into place one at a time, press together once and settle
//! into the logo, and the PCBCraft wordmark lands beneath it last. The browser page plays the same animation from
//! `assets/branding/pcbcraft-loading.svg`; the tracks below copy that file's keyframes and easing,
//! so both launches look the same. Keep the two in step when changing either.
//!
//! This module only paints a given moment of the animation. When it shows, how long it stays and
//! how it is dismissed belong to the host.

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};

/// Seconds in one loop of the animation, `4s` in the SVG.
pub const CYCLE_SECONDS: f32 = 4.0;
/// Seconds from the start of a loop until the stack has settled and the wordmark has landed (50%).
pub const COMPLETE_SECONDS: f32 = 0.50 * CYCLE_SECONDS;

/// The SVG's view box: the logo's own frame, the room the boards fall through, and the wordmark.
const VIEW: Rect = Rect::from_min_max(pos2(246.0, 133.0), pos2(1006.0, 1153.0));
/// The wordmark's centre line and baseline, and its em size, in logo units. The SVG outlines the
/// same face at `scale(.122)` of its 1000-unit em.
const WORD_CENTRE: f32 = 626.0;
const WORD_BASELINE: f32 = 1125.0;
const WORD_EM: f32 = 122.0;
/// Each board's resting offset below the top one, in logo units, bottom board first.
const RESTING: [f32; 3] = [256.0, 128.0, 0.0];
/// The board outline before the isometric transform: a 390-unit square with 36-unit corners.
const SIDE: f32 = 390.0;
const CORNER: f32 = 36.0;
/// Depth of the visible board edge below the top face.
const EDGE: f32 = 28.0;

/// One board's colours from `pcbcraft.svg`: its face gradient from back to front, and its edge.
struct Palette {
    face: [Color32; 2],
    edge: Color32,
}

const GREEN: Palette =
    Palette { face: [Color32::from_rgb(0x00, 0xca, 0x7b), Color32::from_rgb(0x00, 0xb9, 0x6e)], edge: Color32::from_rgb(0x00, 0x8f, 0x55) };
const GOLD: Palette =
    Palette { face: [Color32::from_rgb(0xe8, 0xcc, 0x86), Color32::from_rgb(0xd7, 0xb7, 0x6b)], edge: Color32::from_rgb(0xa5, 0x85, 0x42) };

/// A CSS `cubic-bezier()` timing function.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ease(f32, f32, f32, f32);

const LINEAR: Ease = Ease(0.0, 0.0, 1.0, 1.0);
const EASE_IN: Ease = Ease(0.42, 0.0, 1.0, 1.0);
const EASE_OUT: Ease = Ease(0.0, 0.0, 0.58, 1.0);
const EASE_IN_OUT: Ease = Ease(0.42, 0.0, 0.58, 1.0);
/// The accelerating fall each board takes from above.
const FALL: Ease = Ease(0.55, 0.0, 0.9, 0.45);

impl Ease {
    /// Progress at `x` in 0..=1, as CSS evaluates it: solve the curve's x for its parameter,
    /// then return its y. Both control x values lie in 0..=1, so x rises monotonically and
    /// bisection always converges.
    fn at(self, x: f32) -> f32 {
        let Ease(x1, y1, x2, y2) = self;
        let bezier = |a: f32, b: f32, s: f32| 3.0 * a * s * (1.0 - s).powi(2) + 3.0 * b * s * s * (1.0 - s) + s.powi(3);
        let (mut low, mut high) = (0.0_f32, 1.0_f32);
        for _ in 0..24 {
            let mid = 0.5 * (low + high);
            if bezier(x1, x2, mid) < x { low = mid } else { high = mid }
        }
        bezier(y1, y2, 0.5 * (low + high))
    }
}

/// Keyframes of one animated value: (fraction of the cycle, value, easing to the next key).
/// Before the first key the value holds the first value; after the last, the last.
type Track = &'static [(f32, f32, Ease)];

/// Evaluate `track` at `phase`, a fraction of the cycle in 0..1.
fn sample(track: Track, phase: f32) -> f32 {
    let Some(&(first_at, first, _)) = track.first() else { return 0.0 };
    if phase <= first_at {
        return first;
    }
    for pair in track.windows(2) {
        let ((from_at, from, ease), (to_at, to, _)) = (pair[0], pair[1]);
        if phase < to_at {
            return from + (to - from) * ease.at((phase - from_at) / (to_at - from_at));
        }
    }
    track.last().map_or(0.0, |key| key.1)
}

/// Vertical offset of each board from its resting place, bottom board first, in logo units
/// (positive is down). These are the `translateY` keyframes of the SVG's `bottom`, `middle`
/// and `top` animations.
const DROP: [Track; 3] = [
    &[(0.04, -130.0, FALL), (0.17, 0.0, EASE_OUT), (0.195, -9.0, EASE_IN), (0.22, 0.0, LINEAR)],
    &[
        (0.14, -130.0, FALL),
        (0.27, 0.0, EASE_OUT),
        (0.295, -9.0, EASE_IN),
        (0.32, 0.0, LINEAR),
        (0.37, 0.0, EASE_IN_OUT),
        (0.40, 10.0, EASE_IN_OUT),
        (0.46, 0.0, LINEAR),
    ],
    &[(0.24, -130.0, FALL), (0.37, 0.0, EASE_IN_OUT), (0.40, 22.0, EASE_IN_OUT), (0.46, 0.0, LINEAR)],
];

/// Each board's opacity as it starts to fall, bottom board first.
const APPEAR: [Track; 3] =
    [&[(0.04, 0.0, FALL), (0.08, 1.0, LINEAR)], &[(0.14, 0.0, FALL), (0.18, 1.0, LINEAR)], &[(0.24, 0.0, FALL), (0.28, 1.0, LINEAR)]];

/// The wordmark's offset and opacity as it lands after the stack, the SVG's `word` animation.
const WORD_DROP: Track = &[(0.40, -30.0, EASE_OUT), (0.50, 0.0, LINEAR)];
const WORD_APPEAR: Track = &[(0.40, 0.0, EASE_OUT), (0.50, 1.0, LINEAR)];

/// The whole mark's fade at the end of each loop, the SVG's `cycle` animation.
const CYCLE_FADE: Track = &[(0.90, 1.0, LINEAR), (0.98, 0.0, LINEAR)];

/// Where each board is `seconds` into the animation: its offset from rest in logo units and its
/// own opacity as it appears, bottom board first. At [`COMPLETE_SECONDS`] every board is at rest
/// and opaque, which is the logo itself.
pub fn boards_at(seconds: f32) -> [(f32, f32); 3] {
    let phase = seconds.rem_euclid(CYCLE_SECONDS) / CYCLE_SECONDS;
    std::array::from_fn(|board| (sample(DROP[board], phase), sample(APPEAR[board], phase)))
}

/// Where the wordmark is `seconds` into the animation: its offset from rest in logo units and its
/// own opacity. It appears only after the top board has landed and rests at [`COMPLETE_SECONDS`].
pub fn wordmark_at(seconds: f32) -> (f32, f32) {
    let phase = seconds.rem_euclid(CYCLE_SECONDS) / CYCLE_SECONDS;
    (sample(WORD_DROP, phase), sample(WORD_APPEAR, phase))
}

/// The whole mark's opacity `seconds` into the animation: 1 until it fades at the end of a loop.
pub fn mark_opacity_at(seconds: f32) -> f32 {
    sample(CYCLE_FADE, seconds.rem_euclid(CYCLE_SECONDS) / CYCLE_SECONDS)
}

/// The logo's isometric transform from a board's flat outline to the page, `matrix(.866 .5
/// -.866 .5 626 306)` in the SVG, moved down by `down` logo units.
fn isometric(p: Pos2, down: f32) -> Pos2 {
    const COS: f32 = 0.866_025_4;
    pos2(COS * p.x - COS * p.y + 626.0, 0.5 * p.x + 0.5 * p.y + 306.0 + down)
}

/// The flat rounded-square outline, counter-clockwise from the top-left corner's arc.
fn outline() -> Vec<Pos2> {
    const STEPS: usize = 8;
    let corners = [(SIDE - CORNER, SIDE - CORNER, 0.0), (CORNER, SIDE - CORNER, 90.0), (CORNER, CORNER, 180.0), (SIDE - CORNER, CORNER, 270.0)];
    corners
        .iter()
        .flat_map(|&(cx, cy, start)| {
            (0..=STEPS).map(move |step| {
                let angle = (start + 90.0 * step as f32 / STEPS as f32).to_radians();
                pos2(cx + CORNER * angle.cos(), cy + CORNER * angle.sin())
            })
        })
        .collect()
}

/// The convex hull of `points`, clockwise in screen coordinates (Andrew's monotone chain).
fn hull(mut points: Vec<Pos2>) -> Vec<Pos2> {
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    let turn = |o: Pos2, a: Pos2, b: Pos2| (a - o).x * (b - o).y - (a - o).y * (b - o).x;
    let mut out: Vec<Pos2> = Vec::with_capacity(points.len() + 1);
    for pass in [points.clone(), points.into_iter().rev().collect()] {
        let start = out.len();
        for p in pass {
            while out.len() >= start + 2 && turn(out[out.len() - 2], out[out.len() - 1], p) <= 0.0 {
                out.pop();
            }
            out.push(p);
        }
        out.pop();
    }
    out
}

/// How one board is faded, following the SVG's nested group opacities.
#[derive(Clone, Copy)]
struct Fade {
    /// The opaque colour behind the whole mark.
    backdrop: Color32,
    /// The whole mark's opacity. Blending toward `backdrop` fades the mark as one group would:
    /// faces keep hiding the edges and boards behind them.
    mark: f32,
    /// The board's own opacity as it appears, which lets the boards below show through it.
    board: f32,
}

impl Fade {
    fn apply(self, color: Color32) -> Color32 {
        self.backdrop.lerp_to_gamma(color, self.mark.clamp(0.0, 1.0)).gamma_multiply(self.board.clamp(0.0, 1.0))
    }
}

/// Paint one board resting `down` logo units below the top one, mapping logo units to the
/// screen with `to_screen`. The face's gradient runs from its back corner to its front one,
/// which the isometric transform makes vertical on the page.
fn paint_board(painter: &Painter, to_screen: &impl Fn(Pos2) -> Pos2, down: f32, palette: &Palette, fade: Fade) {
    let face: Vec<Pos2> = outline().into_iter().map(|p| to_screen(isometric(p, down))).collect();
    let mut sides = face.clone();
    sides.extend(outline().into_iter().map(|p| to_screen(isometric(p, down + EDGE))));
    painter.add(Shape::convex_polygon(hull(sides), fade.apply(palette.edge), Stroke::NONE));

    let (back, front) = (to_screen(pos2(0.0, 306.0 + down)).y, to_screen(pos2(0.0, 306.0 + SIDE + down)).y);
    let shade = |y: f32| {
        let along = ((y - back) / (front - back)).clamp(0.0, 1.0);
        fade.apply(palette.face[0].lerp_to_gamma(palette.face[1], along))
    };
    // The outline has a vertex every few degrees, so a fan from its centre shades it smoothly; a
    // hairline in the face's mean colour gives the fan's edge the anti-aliasing a mesh lacks.
    let mut mesh = egui::Mesh::default();
    let centre = face.iter().fold(vec2(0.0, 0.0), |sum, p| sum + p.to_vec2()) / face.len() as f32;
    mesh.colored_vertex(centre.to_pos2(), shade(centre.y));
    for p in &face {
        mesh.colored_vertex(*p, shade(p.y));
    }
    let count = face.len() as u32;
    for i in 0..count {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % count);
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::closed_line(face, Stroke::new(0.75, shade(0.5 * (back + front)))));
}

/// Paint the wordmark `down` logo units from its rest, in the app bar's semibold face once egui
/// has it (the default face before), with its baseline where the SVG puts its outlines.
fn paint_wordmark(painter: &Painter, to_screen: &impl Fn(Pos2) -> Pos2, scale: f32, down: f32, color: Color32) {
    let font = crate::fonts::semibold(WORD_EM * scale);
    let font = if painter.fonts(|fonts| fonts.families().contains(&font.family)) { font } else { egui::FontId::proportional(font.size) };
    let galley = painter.layout_no_wrap("PCBCraft".to_owned(), font, color);
    let baseline = galley.rows.first().and_then(|row| row.glyphs.first().map(|glyph| row.pos.y + glyph.pos.y)).unwrap_or(galley.size().y);
    let anchor = to_screen(pos2(WORD_CENTRE, WORD_BASELINE + down));
    painter.galley(pos2(anchor.x - 0.5 * galley.size().x, anchor.y - baseline), galley, color);
}

/// Paint the mark `seconds` into the animation, centred in `rect` on the opaque `backdrop`, with
/// the wordmark in `ink`, at `opacity` (0 hides it). The mark keeps its proportions and is as
/// large as fits in `rect`.
pub fn paint(painter: &Painter, rect: Rect, seconds: f32, backdrop: Color32, ink: Color32, opacity: f32) {
    let scale = (rect.width() / VIEW.width()).min(rect.height() / VIEW.height());
    let origin = rect.center() - VIEW.center().to_vec2() * scale;
    let to_screen = |p: Pos2| origin + p.to_vec2() * scale;
    let mark = mark_opacity_at(seconds) * opacity;
    for ((board, (drop, appear)), palette) in boards_at(seconds).into_iter().enumerate().zip([&GREEN, &GOLD, &GREEN]) {
        if mark > 0.0 && appear > 0.0 {
            paint_board(painter, &to_screen, RESTING[board] + drop, palette, Fade { backdrop, mark, board: appear });
        }
    }
    let (drop, appear) = wordmark_at(seconds);
    if mark > 0.0 && appear > 0.0 {
        paint_wordmark(painter, &to_screen, scale, drop, Fade { backdrop, mark, board: appear }.apply(ink));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every easing starts at 0 and ends at 1, and the standard curves pass their known midpoints.
    #[test]
    fn easing_matches_css_cubic_bezier() {
        for ease in [LINEAR, EASE_IN, EASE_OUT, EASE_IN_OUT, FALL] {
            assert!(ease.at(0.0).abs() < 1e-4, "{ease:?} at 0");
            assert!((ease.at(1.0) - 1.0).abs() < 1e-4, "{ease:?} at 1");
        }
        assert!((LINEAR.at(0.3) - 0.3).abs() < 1e-4);
        assert!((EASE_IN_OUT.at(0.5) - 0.5).abs() < 1e-4);
        assert!(FALL.at(0.5) < 0.25, "a fall starts slowly and accelerates");
    }

    /// The loop opens empty, builds the stack bottom first, and at completion is the logo.
    #[test]
    fn the_stack_builds_from_the_bottom_and_settles_into_the_logo() {
        assert!(boards_at(0.0).iter().all(|&(drop, opacity)| drop < -100.0 && opacity == 0.0));
        let early = boards_at(0.1 * CYCLE_SECONDS);
        assert!(early[0].1 > 0.0 && early[1].1 == 0.0 && early[2].1 == 0.0, "only the bottom board has appeared: {early:?}");
        assert!(boards_at(COMPLETE_SECONDS).iter().all(|&(drop, opacity)| drop.abs() < 1e-3 && (opacity - 1.0).abs() < 1e-3));
        assert!(boards_at(0.8 * CYCLE_SECONDS).iter().all(|&(drop, opacity)| drop == 0.0 && opacity == 1.0), "the logo holds");
        assert_eq!(mark_opacity_at(0.8 * CYCLE_SECONDS), 1.0);
        assert_eq!(mark_opacity_at(0.99 * CYCLE_SECONDS), 0.0, "the loop fades out before it restarts");
        assert_eq!(boards_at(CYCLE_SECONDS + 1.0), boards_at(1.0), "the animation loops");
    }

    /// The wordmark lands last: it is hidden until the top board has landed and rests, opaque,
    /// once the animation is complete.
    #[test]
    fn the_wordmark_lands_after_the_stack() {
        assert_eq!(wordmark_at(0.37 * CYCLE_SECONDS).1, 0.0, "hidden while the top board lands");
        let (drop, appear) = wordmark_at(0.45 * CYCLE_SECONDS);
        assert!(drop < 0.0 && appear > 0.0 && appear < 1.0, "landing: {drop}, {appear}");
        assert_eq!(wordmark_at(COMPLETE_SECONDS), (0.0, 1.0));
    }

    /// The press after the top board lands pushes the top board further than the middle one,
    /// and never moves the bottom board.
    #[test]
    fn the_landing_press_compresses_the_stack_from_the_top() {
        let [bottom, middle, top] = boards_at(0.40 * CYCLE_SECONDS);
        assert_eq!(bottom.0, 0.0);
        assert!(top.0 > middle.0 && middle.0 > 0.0, "top {top:?}, middle {middle:?}");
    }

    /// The edge silhouette is convex, so egui can fill it as one anti-aliased polygon.
    #[test]
    fn the_board_edge_is_a_convex_outline() {
        let mut points: Vec<Pos2> = outline().into_iter().map(|p| isometric(p, 0.0)).collect();
        points.extend(outline().into_iter().map(|p| isometric(p, EDGE)));
        let edge = hull(points);
        let turns = (0..edge.len()).map(|i| {
            let (a, b, c) = (edge[i], edge[(i + 1) % edge.len()], edge[(i + 2) % edge.len()]);
            (b - a).x * (c - b).y - (b - a).y * (c - b).x
        });
        assert!(turns.clone().all(|turn| turn >= -1e-3) || turns.clone().all(|turn| turn <= 1e-3));
        let bounds = Rect::from_points(&edge);
        assert!((bounds.left() - 306.5).abs() < 1.0 && (bounds.right() - 945.5).abs() < 1.0, "{bounds:?}");
        let face = Rect::from_points(&outline().into_iter().map(|p| isometric(p, 0.0)).collect::<Vec<_>>());
        assert!((bounds.top() - face.top()).abs() < 1e-3 && (bounds.bottom() - (face.bottom() + EDGE)).abs() < 1e-3, "{bounds:?}");
    }

    /// At completion the painted mark uses both board colours and fits inside its rectangle.
    #[test]
    fn the_finished_mark_paints_inside_its_rectangle() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(pos2(10.0, 20.0), vec2(200.0, 120.0));
        let mut output = ctx.run_ui(Default::default(), |ui| paint(ui.painter(), rect, COMPLETE_SECONDS, Color32::BLACK, Color32::WHITE, 1.0));
        output.textures_delta.clear();
        let shapes: Vec<Shape> = output.shapes.into_iter().map(|clipped| clipped.shape).collect();
        let bounds = shapes.iter().fold(Rect::NOTHING, |b, s| b.union(s.visual_bounding_rect()));
        assert!(rect.expand(1.0).contains_rect(bounds), "{bounds:?} outside {rect:?}");
        let colors: Vec<Color32> = shapes
            .iter()
            .flat_map(|shape| match shape {
                Shape::Mesh(mesh) => mesh.vertices.iter().map(|v| v.color).collect(),
                Shape::Path(path) => vec![path.fill],
                _ => vec![],
            })
            .collect();
        assert!(colors.iter().any(|c| c.g() > c.r() && c.g() > c.b()), "green boards");
        assert!(colors.iter().any(|c| c.r() > c.g() && c.g() > c.b()), "gold board");
        assert!(shapes.iter().any(|shape| matches!(shape, Shape::Text(text) if text.galley.text() == "PCBCraft")), "wordmark");
    }
}
