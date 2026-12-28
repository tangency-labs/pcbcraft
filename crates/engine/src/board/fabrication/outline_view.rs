//! The closed outline contours and their dimensions in the fabrication output frame.

use super::{Drawing, Frame, mm};
use crate::{
    board::{
        drawing::DrawingArc,
        geometry::{ArcEdge, arc_bounds},
    },
    schematic::Point,
};
use serde::Serialize;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Overall dimensions are written to 0.01 mm, the usual precision of a fabrication drawing.
const DIMENSION_DECIMALS: usize = 2;

/// The closed Board Outline drawings of one export and the box that encloses them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutlineView {
    /// Vertices in the output frame, in drawing order; the last joins the first.
    pub contours: Vec<Vec<Point>>,
    /// Circular edges by contour index. Centres use the output frame; winding is physical.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub arcs: BTreeMap<usize, Vec<DrawingArc>>,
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
    /// Profile drawing layer for each contour. After a footprint join this may be
    /// synthetic; print sets resolve the original layers by edge before filtering.
    #[serde(skip)]
    pub(super) contour_layers: Vec<Uuid>,
    /// Output-frame bounding box `[min, max]` for each contour in `contours`.
    #[serde(skip)]
    pub(super) contour_bounds: Vec<[Point; 2]>,
}

impl OutlineView {
    /// Describe the same selected closed outlines as the profile file, including arc extrema.
    pub(super) fn new(frame: Frame, closed: &[Drawing]) -> Option<Self> {
        let first = frame.to_output(*closed.first()?.points.first()?);
        let (mut min, mut max) = (first, first);
        let mut include = |point: Point| {
            min = Point { x_nm: min.x_nm.min(point.x_nm), y_nm: min.y_nm.min(point.y_nm) };
            max = Point { x_nm: max.x_nm.max(point.x_nm), y_nm: max.y_nm.max(point.y_nm) };
        };
        let mut arcs = BTreeMap::new();
        let mut contours = Vec::with_capacity(closed.len());
        let mut contour_layers = Vec::with_capacity(closed.len());
        let mut contour_bounds = Vec::with_capacity(closed.len());
        for (index, drawing) in closed.iter().enumerate() {
            let contour_first = frame.to_output(*drawing.points.first()?);
            let (mut c_min, mut c_max) = (contour_first, contour_first);
            let mut include_contour = |point: Point| {
                c_min = Point { x_nm: c_min.x_nm.min(point.x_nm), y_nm: c_min.y_nm.min(point.y_nm) };
                c_max = Point { x_nm: c_max.x_nm.max(point.x_nm), y_nm: c_max.y_nm.max(point.y_nm) };
                include(point);
            };
            contours.push(drawing.points.iter().map(|p| frame.to_output(*p)).inspect(|p| include_contour(*p)).collect());
            if !drawing.arcs.is_empty() {
                let edges = drawing
                    .arcs
                    .iter()
                    .map(|arc| {
                        let start = drawing.points[arc.edge];
                        let end = drawing.points[(arc.edge + 1) % drawing.points.len()];
                        let [left, top, right, bottom] = arc_bounds(ArcEdge { center: arc.center, start, end, direction: arc.direction });
                        include_contour(frame.to_output(Point { x_nm: left, y_nm: top }));
                        include_contour(frame.to_output(Point { x_nm: right, y_nm: bottom }));
                        DrawingArc { center: frame.to_output(arc.center), ..*arc }
                    })
                    .collect();
                arcs.insert(index, edges);
            }
            contour_layers.push(drawing.layer);
            contour_bounds.push([c_min, c_max]);
        }
        let (width_nm, height_nm) = (max.x_nm - min.x_nm, max.y_nm - min.y_nm);
        Some(Self {
            contours,
            arcs,
            min,
            max,
            width_nm,
            height_nm,
            width_mm: mm(width_nm, DIMENSION_DECIMALS),
            height_mm: mm(height_nm, DIMENSION_DECIMALS),
            contour_layers,
            contour_bounds,
        })
    }
}
