//! Emphasis under the selected drawings of a library definition: a halo along the ink and a
//! faint tint inside rectangles and circles.
use super::*;
use pcbcraft_engine::library_graphics::Geometry;

/// The drawn paths of one drawing and how they are emphasized.
#[derive(Debug, PartialEq)]
struct Outline {
    paths: Vec<Vec<Point>>,
    closed: bool,
    /// Physical line width, or `None` for drawings painted at the fixed definition stroke.
    stroke_nm: Option<i64>,
    /// Whether the inside takes the tint. Only convex shapes do: rectangles and circles.
    tinted: bool,
}

impl Outline {
    /// The outline of a drawing. Text, pins, pads and holes give `None`; they keep their own
    /// selection marks.
    fn of(primitive: &Primitive) -> Option<Self> {
        let graphic = |graphic: &Graphic, stroke_nm| {
            (!matches!(graphic.geometry, Geometry::Text { .. })).then(|| Self {
                paths: graphic.paths(),
                closed: graphic.closed(),
                stroke_nm,
                tinted: matches!(graphic.geometry, Geometry::Rectangle { .. } | Geometry::Circle { .. }),
            })
        };
        let plain = |geometry| graphic(&Graphic { geometry, stroke_nm: 0, fill: Fill::None }, None);
        match primitive {
            Primitive::Graphic { graphic: drawn } | Primitive::Artwork { artwork: foot::Artwork { graphic: drawn, .. } } => {
                graphic(drawn, Some(drawn.stroke_nm))
            }
            Primitive::Line { from, to } => plain(Geometry::Line { from: *from, to: *to }),
            Primitive::Rectangle { min, max } => plain(Geometry::Rectangle { min: *min, max: *max }),
            Primitive::Circle { center, radius_nm } => plain(Geometry::Circle { center: *center, radius_nm: *radius_nm }),
            Primitive::Polyline { points } => plain(Geometry::Polyline { points: points.clone(), closed: false }),
            Primitive::Outline { .. } => Some(Self { paths: vec![points(primitive)], closed: true, stroke_nm: None, tinted: true }),
            Primitive::Silkscreen { path } => plain(Geometry::Polyline { points: path.points.clone(), closed: path.closed }),
            Primitive::Text { .. } | Primitive::Pin { .. } | Primitive::Pad { .. } | Primitive::NonPlatedHole { .. } => None,
        }
    }

    /// Screen paths, without the repeated first point that closed paths may carry.
    fn screen(&self, at: impl Fn(Point) -> egui::Pos2) -> impl Iterator<Item = Vec<egui::Pos2>> {
        self.paths.iter().map(move |path| {
            let mut points: Vec<_> = path.iter().map(|&point| at(point)).collect();
            if self.closed && points.len() > 1 && points.first() == points.last() {
                points.pop();
            }
            points
        })
    }
}

/// Paint the halo of a selected drawing. Paint it before the drawing, so the ink stays on top.
pub(super) fn paint_halo(painter: &egui::Painter, primitive: &Primitive, camera: &crate::canvas_camera::Camera, area: Rect, color: egui::Color32) {
    let Some(outline) = Outline::of(primitive) else { return };
    let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
    let ink = outline.stroke_nm.map_or(authoring::ink_stroke().width, |nm| (nm as f32 * scale).max(authoring::MIN_DRAWING_STROKE));
    for points in outline.screen(|point| camera.screen(point, area)) {
        board::selection_halo(painter, points, outline.closed, ink, color);
    }
}

/// Tint the inside of a selected rectangle or circle. Paint it above the drawing's own fill and
/// below pins, pads and lettering.
pub(super) fn paint_tint(painter: &egui::Painter, primitive: &Primitive, camera: &crate::canvas_camera::Camera, area: Rect, color: egui::Color32) {
    let Some(outline) = Outline::of(primitive).filter(|outline| outline.tinted) else { return };
    for points in outline.screen(|point| camera.screen(point, area)) {
        board::selection_tint(painter, points, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// Open and closed shapes keep their own geometry; only rectangles and circles are tinted.
    #[test]
    fn outlines_follow_the_drawing_and_tint_only_convex_shapes() {
        let line = Outline::of(&Primitive::Line { from: p(0, 0), to: p(5, 5) }).unwrap();
        assert_eq!((line.paths, line.closed, line.tinted), (vec![vec![p(0, 0), p(5, 5)]], false, false));
        let rectangle = Outline::of(&Primitive::Rectangle { min: p(0, 0), max: p(4, 2) }).unwrap();
        assert_eq!((rectangle.paths, rectangle.closed, rectangle.tinted), (vec![vec![p(0, 0), p(4, 0), p(4, 2), p(0, 2)]], true, true));
        let notched = Graphic {
            geometry: Geometry::Polyline { points: vec![p(0, 0), p(4, 0), p(1, 1), p(0, 4)], closed: true },
            stroke_nm: 100,
            fill: Fill::None,
        };
        let notched = Outline::of(&Primitive::Graphic { graphic: notched }).unwrap();
        assert_eq!((notched.closed, notched.stroke_nm, notched.tinted), (true, Some(100), false));
    }

    /// A circle's path repeats its first point; the halo must not draw a joint there.
    #[test]
    fn closed_screen_paths_drop_the_repeated_point() {
        let circle = Outline::of(&Primitive::Circle { center: p(0, 0), radius_nm: 1_000 }).unwrap();
        let count = circle.paths[0].len();
        let screen: Vec<_> = circle.screen(|point| egui::pos2(point.x_nm as f32, point.y_nm as f32)).collect();
        assert_eq!(screen[0].len(), count - 1);
        assert!(circle.tinted);
    }

    #[test]
    fn text_has_no_outline() {
        let text = Graphic {
            geometry: Geometry::Text { at: p(0, 0), text: "A".into(), height_nm: 1_000, rotation: 0, align: TextAlign::Start },
            stroke_nm: 100,
            fill: Fill::None,
        };
        assert_eq!(Outline::of(&Primitive::Graphic { graphic: text }), None);
    }
}
