//! Project parameterized native artwork through the shared palette and physical coordinates.
use egui::{Color32, Painter, Pos2, Stroke};
use pcbcraft_engine::{
    library_graphics::{Fill, Graphic},
    schematic::Point,
};

/// Paint editable geometry with its physical line width; chrome supplies colors rather than
/// storing theme-dependent ink in the definition. Open paths and text remain unfilled.
/// Lettering is drawn with round stroke ends and joins so short glyph stubs (dots, serifs) stay
/// dots instead of squared slivers; every other graphic keeps its mitred polyline stroke.
pub(super) fn paint(p: &Painter, graphic: &Graphic, at: impl Fn(Point) -> Pos2, scale: f32, ink: Color32, background: Color32) {
    let stroke = Stroke::new((graphic.stroke_nm as f32 * scale).max(pcbcraft_chrome::authoring::MIN_DRAWING_STROKE), ink);
    let lettering = matches!(graphic.geometry, pcbcraft_engine::library_graphics::Geometry::Text { .. });
    for path in graphic.paths() {
        let mut points: Vec<_> = path.into_iter().map(&at).collect();
        if graphic.closed() && points.first() == points.last() {
            points.pop();
        }
        if graphic.closed() && points.len() >= 3 {
            let shape = match graphic.fill {
                Fill::None => egui::Shape::closed_line(points, stroke),
                Fill::Solid => egui::Shape::convex_polygon(points, ink, stroke),
                Fill::Background => egui::Shape::convex_polygon(points, background, stroke),
            };
            p.add(shape);
        } else if lettering && !points.is_empty() {
            pcbcraft_chrome::board::physical_stroke(p, &points, false, stroke.width, ink);
        } else if points.len() >= 2 {
            p.add(egui::Shape::line(points, stroke));
        }
    }
}

/// Paint lettering once, then repaint it inside ordered fill clips using the same layout.
pub(super) fn paint_lettering(
    painter: &Painter,
    fills: &pcbcraft_engine::library_graphics::LetteringFills<'_>,
    anchor: Point,
    project: impl Fn(Point) -> Pos2,
    ink: Color32,
    surface: Color32,
    paint: impl Fn(&Painter, Color32),
) {
    let (base_knockout, clips) = fills.contrast(anchor);
    paint(painter, if base_knockout { surface } else { ink });
    for (min, max, knockout) in clips {
        let clip = egui::Rect::from_two_pos(project(min), project(max)).intersect(painter.clip_rect());
        if clip.is_positive() {
            paint(&painter.with_clip_rect(clip), if knockout { surface } else { ink });
        }
    }
}

/// Keep native lettering readable after schematic placement mirroring and rotation, retaining
/// its interior alignment when a half turn would otherwise put labels upside down. No file
/// geometry changes.
pub(super) fn symbol_text(graphic: &Graphic, turns: u8, mirrored: bool) -> Graphic {
    use pcbcraft_engine::{
        library_graphics::Geometry,
        schematic::{TextAlign, rotate},
    };
    let mut copy = graphic.clone();
    if let Geometry::Text { at, rotation, align, .. } = &mut copy.geometry {
        if mirrored {
            at.x_nm = -at.x_nm;
            *rotation = (180 - i32::from(*rotation)).rem_euclid(360) as u16;
        }
        (at.x_nm, at.y_nm) = rotate(at.x_nm, at.y_nm, turns);
        let mut degrees = (i32::from(*rotation) - 90 * i32::from(turns % 4)).rem_euclid(360);
        if (90..270).contains(&degrees) {
            degrees = (degrees + 180) % 360;
            *align = match align {
                TextAlign::Start => TextAlign::End,
                TextAlign::End => TextAlign::Start,
                TextAlign::Middle => TextAlign::Middle,
            };
        }
        *rotation = degrees as u16;
    }
    copy
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::{
        library_graphics::{Fill, Geometry},
        schematic::TextAlign,
    };
    #[test]
    fn a_filled_outline_joins_the_first_corner() {
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let corners = [point(0, 0), point(20, 10), point(0, 20)];
        let graphic = Graphic {
            geometry: Geometry::Polyline { points: [corners.as_slice(), &corners[..1]].concat(), closed: true },
            stroke_nm: 100_000,
            fill: Fill::Background,
        };
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            paint(ui.painter(), &graphic, |p| Pos2::new(p.x_nm as f32, p.y_nm as f32), 0.00001, Color32::WHITE, Color32::BLACK);
        });
        output.textures_delta.clear();
        let paths: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Path(path) => Some(path),
                _ => None,
            })
            .collect();
        assert_eq!(paths.len(), 1);
        assert!(paths[0].closed);
        assert_eq!(paths[0].points.len(), corners.len());
        assert_eq!(paths[0].fill, Color32::BLACK);
        assert!(paths[0].stroke.width > 0.);
    }

    /// A half-turn label stays readable and inside its rotated body edge without mutating native data.
    #[test]
    fn rotated_symbol_text_keeps_its_alignment_and_source() {
        let original = Graphic {
            geometry: Geometry::Text {
                at: Point { x_nm: 2_000_000, y_nm: 0 },
                text: "IN".into(),
                height_nm: 1_000_000,
                rotation: 0,
                align: TextAlign::Start,
            },
            stroke_nm: 100_000,
            fill: Fill::None,
        };
        let rotated = symbol_text(&original, 2, false);
        assert!(matches!(rotated.geometry, Geometry::Text { at: Point { x_nm: -2_000_000, y_nm: 0 }, rotation: 0, align: TextAlign::End, .. }));
        assert!(matches!(original.geometry, Geometry::Text { rotation: 0, align: TextAlign::Start, .. }));
        assert_eq!(symbol_text(&original, 4, false), original);
        let vertical = symbol_text(&original, 1, false);
        assert!(matches!(vertical.geometry, Geometry::Text { rotation: 270, align: TextAlign::Start, .. }));
        let other_vertical = symbol_text(&original, 3, false);
        assert!(matches!(other_vertical.geometry, Geometry::Text { rotation: 270, align: TextAlign::End, .. }));
    }

    /// Paint `graphic` through the real tessellation-free shape list and return the egui shapes.
    fn shapes(graphic: &Graphic) -> Vec<egui::Shape> {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            paint(ui.painter(), graphic, |p| Pos2::new(p.x_nm as f32, p.y_nm as f32), 1., Color32::WHITE, Color32::BLACK);
        });
        output.textures_delta.clear();
        output.shapes.into_iter().map(|clipped| clipped.shape).collect()
    }

    /// A one-glyph stub in lettering gets a round disc of half the stroke width at each end.
    #[test]
    fn lettering_paths_end_in_round_discs() {
        let graphic = Graphic {
            geometry: Geometry::Text { at: Point { x_nm: 0, y_nm: 0 }, text: "I".into(), height_nm: 1_000, rotation: 0, align: TextAlign::Start },
            stroke_nm: 10,
            fill: Fill::None,
        };
        let shapes = shapes(&graphic);
        let discs: Vec<_> = shapes.iter().filter_map(|s| if let egui::Shape::Circle(c) = s { Some(c) } else { None }).collect();
        assert!(!discs.is_empty(), "lettering must paint round stroke ends");
        assert!(discs.iter().all(|c| (c.radius - 5.).abs() < 1e-3), "discs must have half the stroke width as radius");
        assert!(!shapes.iter().any(|s| matches!(s, egui::Shape::Path(_))), "lettering must not use a mitred polyline");
    }

    /// Non-lettering graphics keep their single mitred polyline and add no round discs.
    #[test]
    fn other_graphics_keep_the_plain_polyline() {
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let graphic = Graphic { geometry: Geometry::Line { from: point(0, 0), to: point(100, 0) }, stroke_nm: 10, fill: Fill::None };
        let shapes = shapes(&graphic);
        assert_eq!(shapes.len(), 1);
        assert!(matches!(&shapes[0], egui::Shape::Path(path) if path.points.len() == 2));
    }
}
