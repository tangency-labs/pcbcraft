//! The outline view of one fabrication export: the board's closed outline contours and their
//! overall dimensions, in the same output frame as the files.

use super::{Drawing, Frame, mm};
use crate::{
    board::geometry::{ArcEdge, arc_bounds},
    schematic::Point,
};
use serde::Serialize;

/// Overall dimensions are written to 0.01 mm, the usual precision of a fabrication drawing.
const DIMENSION_DECIMALS: usize = 2;

/// The closed Board Outline drawings of one export and the box that encloses them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutlineView {
    /// Every closed outline drawing as its vertices in the output frame, in drawing order; the
    /// last vertex joins the first. Cut-outs are contours too.
    pub contours: Vec<Vec<Point>>,
    /// The lower-left corner of the enclosing box in the output frame.
    pub min: Point,
    /// The upper-right corner of the enclosing box in the output frame.
    pub max: Point,
    /// Overall width, `max.x_nm - min.x_nm`.
    pub width_nm: i64,
    /// Overall height, `max.y_nm - min.y_nm`.
    pub height_nm: i64,
    /// The overall width in millimeters, rounded to 0.01 mm.
    pub width_mm: String,
    /// The overall height in millimeters, rounded to 0.01 mm.
    pub height_mm: String,
}

impl OutlineView {
    /// Describe the closed contours among `drawings`, including circular-arc extrema transformed
    /// into `frame` (matching [`crate::board::BoardView::outline_bounds`]). Open drawings are
    /// legacy artwork, not the board edge, and are left out, as the profile file leaves them out.
    /// Returns `None` without a closed contour.
    pub(super) fn new<'a>(frame: Frame, drawings: impl IntoIterator<Item = &'a Drawing>) -> Option<Self> {
        let mut contours = Vec::new();
        let mut bounds: Option<(Point, Point)> = None;
        let mut include = |point: Point| {
            bounds = Some(match bounds {
                Some((min, max)) => (
                    Point { x_nm: min.x_nm.min(point.x_nm), y_nm: min.y_nm.min(point.y_nm) },
                    Point { x_nm: max.x_nm.max(point.x_nm), y_nm: max.y_nm.max(point.y_nm) },
                ),
                None => (point, point),
            });
        };
        for drawing in drawings {
            if !drawing.closed || drawing.points.is_empty() {
                continue;
            }
            let contour: Vec<Point> = drawing.points.iter().map(|point| frame.to_output(*point)).collect();
            for &point in &contour {
                include(point);
            }
            for arc in &drawing.arcs {
                if let Some(&start) = drawing.points.get(arc.edge)
                    && let Some(&end) = drawing.points.get((arc.edge + 1) % drawing.points.len())
                {
                    let arc_box = arc_bounds(ArcEdge { center: arc.center, start, end, direction: arc.direction });
                    include(frame.to_output(Point { x_nm: arc_box[0], y_nm: arc_box[1] }));
                    include(frame.to_output(Point { x_nm: arc_box[2], y_nm: arc_box[3] }));
                }
            }
            contours.push(contour);
        }
        let (min, max) = bounds?;
        let (width_nm, height_nm) = (max.x_nm - min.x_nm, max.y_nm - min.y_nm);
        Some(Self {
            contours,
            min,
            max,
            width_nm,
            height_nm,
            width_mm: mm(width_nm, DIMENSION_DECIMALS),
            height_mm: mm(height_nm, DIMENSION_DECIMALS),
        })
    }
}
