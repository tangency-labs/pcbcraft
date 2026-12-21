//! Project parameterized native artwork through the shared palette and physical coordinates.
use egui::{Color32, Painter, Pos2, Stroke};
use pcbcraft_chrome::preview_style::{self, PreviewState};
use pcbcraft_engine::{
    library_graphics::{Fill, Graphic},
    schematic::Point,
};

/// Paint editable geometry with its physical line width; chrome supplies colors rather than
/// storing theme-dependent ink in the definition. Open paths and text remain unfilled.
/// Fine lettering uses one antialiased path per pen stroke. At larger scales the
/// individual round caps and joins are large enough to resolve.
#[cfg(test)]
pub(super) fn paint(p: &Painter, graphic: &Graphic, at: impl Fn(Point) -> Pos2, scale: f32, ink: Color32, background: Color32) {
    paint_with_state(p, graphic, at, scale, ink, background, PreviewState::Solid);
}

/// Paint editable library artwork with an explicit [`PreviewState`].
pub(super) fn paint_with_state(
    p: &Painter,
    graphic: &Graphic,
    at: impl Fn(Point) -> Pos2,
    scale: f32,
    ink: Color32,
    background: Color32,
    state: PreviewState,
) {
    if state == PreviewState::DeferredDimmed {
        let dimmed = preview_style::deferred_painter(p);
        paint_with_state(&dimmed, graphic, at, scale, ink, background, PreviewState::Solid);
        return;
    }
    let stroke = Stroke::new((graphic.stroke_nm as f32 * scale).max(pcbcraft_chrome::authoring::MIN_DRAWING_STROKE), ink);
    let lettering = matches!(graphic.geometry, pcbcraft_engine::library_graphics::Geometry::Text { .. });
    let hatched = state == PreviewState::CommitHatched;
    let paths = graphic.paths();
    if lettering && hatched {
        paint_lettering_hatch_from_paths(p, &paths, &at, ink);
    }
    for path in paths {
        let mut points: Vec<_> = path.into_iter().map(&at).collect();
        if graphic.closed() && points.first() == points.last() {
            points.pop();
        }
        if graphic.closed() && points.len() >= 3 {
            if hatched {
                match graphic.fill {
                    Fill::None => preview_style::hatched_polyline(p, &points, true, stroke.width, ink),
                    Fill::Solid => preview_style::hatched_polygon_with_stroke(p, &points, &[], None, stroke),
                    Fill::Background => {
                        p.add(egui::Shape::convex_polygon(points.clone(), background.gamma_multiply(0.5), Stroke::NONE));
                        preview_style::hatched_polygon_with_stroke(p, &points, &[], None, stroke);
                    }
                }
            } else {
                let shape = match graphic.fill {
                    Fill::None => egui::Shape::closed_line(points, stroke),
                    Fill::Solid => egui::Shape::convex_polygon(points, ink, stroke),
                    Fill::Background => egui::Shape::convex_polygon(points, background, stroke),
                };
                p.add(shape);
            }
        } else if lettering && !points.is_empty() {
            // Separate discs at every sample of a small curve accumulate coverage
            // and turn thin letters into uneven bright blobs. Keep isolated dots.
            points.dedup();
            if stroke.width * p.pixels_per_point() < 4. && points.len() >= 2 {
                if points.len() > 3 && points.first() == points.last() {
                    points.pop();
                    p.add(egui::Shape::closed_line(points, stroke));
                } else {
                    p.add(egui::Shape::line(points, stroke));
                }
            } else {
                pcbcraft_chrome::board::physical_stroke(p, &points, false, stroke.width, ink);
            }
        } else if points.len() >= 2 {
            if hatched {
                preview_style::hatched_polyline(p, &points, false, stroke.width, ink);
            } else {
                p.add(egui::Shape::line(points, stroke));
            }
        }
    }
}

/// Paint a bounded diagonal hatch frame around native stroke lettering bounds for unconfirmed
/// click-to-place previews. Drawn once before fill-contrast lettering clips so the text stays crisp.
pub(super) fn paint_lettering_hatch(p: &Painter, graphic: &Graphic, at: impl Fn(Point) -> Pos2, ink: Color32) {
    let paths = graphic.paths();
    paint_lettering_hatch_from_paths(p, &paths, &at, ink);
}

fn paint_lettering_hatch_from_paths(p: &Painter, paths: &[Vec<Point>], at: &impl Fn(Point) -> Pos2, ink: Color32) {
    let mut text_bounds = egui::Rect::NOTHING;
    for path in paths {
        for &pt in path {
            text_bounds = text_bounds.union(egui::Rect::from_pos(at(pt)));
        }
    }
    if text_bounds.is_finite() {
        preview_style::hatched_rect(p, text_bounds.expand(3.0), ink, false);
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

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::{
        library_graphics::{Fill, Geometry},
        schematic::TextAlign,
    };
    #[test]
    fn filled_preview_preserves_projected_stroke() {
        let ctx = egui::Context::default();
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        for fill in [Fill::Solid, Fill::Background] {
            let graphic =
                Graphic { geometry: Geometry::Polyline { points: vec![p(10, 10), p(90, 10), p(90, 90)], closed: true }, stroke_nm: 8, fill };
            let mut output = ctx.run_ui(Default::default(), |ui| {
                paint_with_state(
                    ui.painter(),
                    &graphic,
                    |point| Pos2::new(point.x_nm as f32, point.y_nm as f32),
                    1.,
                    Color32::WHITE,
                    Color32::BLACK,
                    PreviewState::CommitHatched,
                );
            });
            output.textures_delta.clear();
            assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Path(path) if path.closed && path.stroke.width == 8.)));
        }
    }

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
        let rotated = original.in_pose(2, false);
        assert!(matches!(rotated.geometry, Geometry::Text { at: Point { x_nm: -2_000_000, y_nm: 0 }, rotation: 0, align: TextAlign::End, .. }));
        assert!(matches!(original.geometry, Geometry::Text { rotation: 0, align: TextAlign::Start, .. }));
        assert_eq!(original.in_pose(4, false), original);
        let vertical = original.in_pose(1, false);
        assert!(matches!(vertical.geometry, Geometry::Text { rotation: 270, align: TextAlign::Start, .. }));
        let other_vertical = original.in_pose(3, false);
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

    /// Tiny curved glyphs need a single stroke without overdraw at every vertex.
    #[test]
    fn small_lettering_uses_connected_paths() {
        let graphic = Graphic {
            geometry: Geometry::Text { at: Point { x_nm: 0, y_nm: 0 }, text: "O".into(), height_nm: 12, rotation: 0, align: TextAlign::Start },
            stroke_nm: 1,
            fill: Fill::None,
        };
        let shapes = shapes(&graphic);
        assert!(shapes.iter().any(|s| matches!(s, egui::Shape::Path(path) if path.points.len() > 2)));
        assert!(!shapes.iter().any(|s| matches!(s, egui::Shape::Circle(_))));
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

    /// Native `Geometry::Text` emits bounded hatch strokes only in `CommitHatched` (including single-stroke glyphs).
    #[test]
    fn lettering_commit_hatched_draws_hatched_rect_and_keeps_solid_and_dimmed_unhatched() {
        let graphic = Graphic {
            geometry: Geometry::Text { at: Point { x_nm: 20, y_nm: 20 }, text: "I".into(), height_nm: 40, rotation: 0, align: TextAlign::Start },
            stroke_nm: 4,
            fill: Fill::None,
        };
        let count_hatches = |state: PreviewState| {
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(Default::default(), |ui| {
                paint_with_state(ui.painter(), &graphic, |p| Pos2::new(p.x_nm as f32, p.y_nm as f32), 1., Color32::WHITE, Color32::BLACK, state);
            });
            output.textures_delta.clear();
            let is_hatch = |shape: &egui::Shape| matches!(shape, egui::Shape::LineSegment { stroke, .. } if (stroke.width - preview_style::HATCH_STROKE_WIDTH).abs() < 0.05);
            output.shapes.iter().filter(|clipped| is_hatch(&clipped.shape)).count()
        };
        assert_eq!(count_hatches(PreviewState::Solid), 0, "Solid text must not emit hatch strokes");
        assert_eq!(count_hatches(PreviewState::DeferredDimmed), 0, "DeferredDimmed text must not emit hatch strokes");
        let hatched = count_hatches(PreviewState::CommitHatched);
        assert!(
            (1..=preview_style::MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&hatched),
            "CommitHatched text must emit bounded hatch strokes, got {hatched}"
        );
    }
}
