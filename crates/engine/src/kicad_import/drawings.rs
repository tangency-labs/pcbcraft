//! A KiCad sheet's graphic lines and rectangles as native drawings.
//!
//! The published schematic format draws standalone lines as `polyline` and boxes as
//! `rectangle`, each with a `stroke` of a width (0 for the default) and a type. Both become
//! native drawings at the same coordinates, which have no electrical meaning. Circles, arcs and
//! Bézier curves have no native drawing yet and are left out and counted.
use super::Report;
use crate::schematic::Point;
use crate::sheet_graphics::{DEFAULT_STROKE_NM, LineStyle, MAX_POINTS, STROKE_RANGE_NM, Shape, SheetGraphic};
use pcbcraft_kicad::schematic::{Fill, Graphic, Shape as Source, StrokeType};

/// The drawings, still without IDs, for a sheet's graphics in file order. At most `room` are
/// returned. Repeated points are dropped, a polyline longer than [`MAX_POINTS`] is split into
/// lines that share their end points, and a zero width takes the native default. What can't be
/// kept, or is kept changed, is counted in `report`.
pub(super) fn drawings(graphics: &[Graphic], room: usize, report: &mut Report) -> Vec<SheetGraphic> {
    let mut out = Vec::new();
    let mut curves = 0;
    let mut filled = 0;
    let mut dash_dot = 0;
    let mut resized = 0;
    let mut split = 0;
    let mut invalid = 0;
    let mut past = 0;
    for graphic in graphics {
        let shapes = match &graphic.shape {
            Source::Polyline(points) => {
                let lines = lines(points);
                split += usize::from(lines.len() > 1);
                lines
            }
            Source::Rectangle { start, end } => vec![Shape::Rectangle { start: at(*start), end: at(*end) }.normalized()],
            Source::Circle { .. } | Source::Arc { .. } | Source::Bezier(_) => {
                curves += 1;
                continue;
            }
        };
        let style = match graphic.stroke_type {
            StrokeType::Dash => LineStyle::Dashed,
            StrokeType::Dot => LineStyle::Dotted,
            StrokeType::DashDot | StrokeType::DashDotDot => {
                dash_dot += 1;
                LineStyle::Dashed
            }
            StrokeType::Default | StrokeType::Solid => LineStyle::Solid,
        };
        let stroke_width_nm = match graphic.stroke_nm {
            0 => DEFAULT_STROKE_NM,
            width => {
                let kept = width.clamp(*STROKE_RANGE_NM.start(), *STROKE_RANGE_NM.end());
                resized += usize::from(kept != width);
                kept
            }
        };
        filled += usize::from(graphic.fill != Fill::None);
        for shape in shapes {
            let drawing = SheetGraphic { id: 0, shape, stroke_width_nm, style };
            if drawing.validate().is_err() {
                invalid += 1;
            } else if out.len() >= room {
                past += 1;
            } else {
                out.push(drawing);
            }
        }
    }
    report.add("sheet circles, arcs and curves left out", curves);
    report.add("filled sheet drawings imported as outlines", filled);
    report.add("dash-dot sheet lines imported as dashed", dash_dot);
    report.add("sheet line widths outside 0.01–2 mm resized", resized);
    report.add("sheet polylines over 64 points split into several lines", split);
    report.add("sheet lines and rectangles without length, width or height, or beyond the schematic area, left out", invalid);
    report.add("sheet lines and rectangles past a sheet's 1024 drawings left out", past);
    out
}

/// A polyline's points without repeats, as one line or, past [`MAX_POINTS`], several lines
/// each starting where the one before ends. A polyline of one distinct point stays one line,
/// which the caller refuses as zero-length.
fn lines(points: &[pcbcraft_kicad::Point]) -> Vec<Shape> {
    let mut kept: Vec<Point> = Vec::with_capacity(points.len());
    for point in points.iter().map(|p| at(*p)) {
        if kept.last() != Some(&point) {
            kept.push(point);
        }
    }
    if kept.len() <= MAX_POINTS {
        return vec![Shape::Line { points: kept }];
    }
    let mut lines = Vec::new();
    let mut start = 0;
    while start + 1 < kept.len() {
        let end = (start + MAX_POINTS).min(kept.len());
        lines.push(Shape::Line { points: kept[start..end].to_vec() });
        start = end - 1;
    }
    lines
}

fn at(p: pcbcraft_kicad::Point) -> Point {
    Point { x_nm: p.x_nm, y_nm: p.y_nm }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x_nm: i64, y_nm: i64) -> pcbcraft_kicad::Point {
        pcbcraft_kicad::Point { x_nm, y_nm }
    }

    fn graphic(shape: Source, stroke_nm: i64, stroke_type: StrokeType) -> Graphic {
        Graphic { shape, stroke_nm, fill: Fill::None, stroke_type }
    }

    /// Lines and rectangles keep their geometry, width and pattern; curves, degenerate shapes
    /// and repeats are counted, and a long polyline is split without losing a segment.
    #[test]
    fn lines_and_rectangles_become_drawings_and_the_rest_is_counted() {
        let mm = 1_000_000;
        let long: Vec<_> = (0..100).map(|i| point(i * mm, (i % 2) * mm)).collect();
        let graphics = [
            graphic(Source::Polyline(vec![point(0, 0), point(0, 0), point(10 * mm, 0)]), 0, StrokeType::Default),
            graphic(Source::Rectangle { start: point(20 * mm, 20 * mm), end: point(0, 0) }, 300_000, StrokeType::Dash),
            graphic(Source::Rectangle { start: point(0, 0), end: point(0, 5 * mm) }, 0, StrokeType::Dot),
            graphic(Source::Polyline(vec![point(mm, mm), point(mm, mm)]), 0, StrokeType::Solid),
            graphic(Source::Circle { center: point(0, 0), radius_nm: mm }, 0, StrokeType::Default),
            graphic(Source::Polyline(long), 5_000_000, StrokeType::DashDot),
        ];
        let mut report = Report::default();
        let drawings = drawings(&graphics, 1024, &mut report);
        assert_eq!(drawings[0].shape, Shape::Line { points: vec![Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 10 * mm, y_nm: 0 }] });
        assert_eq!(drawings[0].stroke_width_nm, DEFAULT_STROKE_NM);
        assert_eq!(
            (drawings[1].shape.clone(), drawings[1].style),
            (Shape::Rectangle { start: Point { x_nm: 0, y_nm: 0 }, end: Point { x_nm: 20 * mm, y_nm: 20 * mm } }, LineStyle::Dashed)
        );
        // 100 points split into 64 and 37 sharing point 63, all dashed at the widest width.
        let split: Vec<_> = drawings[2..].iter().map(|d| d.shape.points().len()).collect();
        assert_eq!(split, [64, 37]);
        assert_eq!(drawings[2].shape.points()[63], drawings[3].shape.points()[0]);
        assert!(drawings[2..].iter().all(|d| d.style == LineStyle::Dashed && d.stroke_width_nm == 2_000_000));
        let mut notes: Vec<_> = report.notes().collect();
        notes.sort();
        assert_eq!(
            notes,
            [
                ("dash-dot sheet lines imported as dashed", 1),
                ("sheet circles, arcs and curves left out", 1),
                ("sheet line widths outside 0.01–2 mm resized", 1),
                ("sheet lines and rectangles without length, width or height, or beyond the schematic area, left out", 2),
                ("sheet polylines over 64 points split into several lines", 1),
            ]
        );
        let mut report = Report::default();
        assert_eq!(super::drawings(&graphics, 1, &mut report).len(), 1);
        assert!(report.notes().any(|note| note == ("sheet lines and rectangles past a sheet's 1024 drawings left out", 3)));
    }
}
