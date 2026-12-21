//! Width and height edits of a closed chain with arcs, such as a board with rounded corners.
//!
//! Only straight edges along the axis change length. Everything between two of them, a corner
//! with its arc or a slanted run, moves as one piece, so every radius and tangent stays exact.
use super::{Drawing, corners::check_resized, dimensions::Anchor};
use crate::{
    CommandError,
    board::view::BoardView,
    schematic::{MAX_CENTER_NM, Point},
};
use uuid::Uuid;

/// How far an arc's rounded circle may pass its own end points without counting as wider.
const ROUNDING_NM: i64 = 2;

/// The point's X (`axis` 0) or Y (`axis` 1).
fn coordinate(point: Point, axis: usize) -> i64 {
    if axis == 0 { point.x_nm } else { point.y_nm }
}

/// Move the point along the axis, stopping at the integer range; callers check the board range.
fn shift(point: &mut Point, axis: usize, by: i64) {
    let value = if axis == 0 { &mut point.x_nm } else { &mut point.y_nm };
    *value = value.saturating_add(by);
}

/// Vertices between two edges that can stretch, in loop order, with their extent along the axis.
struct Piece {
    vertices: Vec<usize>,
    low: i64,
    high: i64,
}

impl Drawing {
    /// The drawing's extent along X (`axis` 0) or Y (`axis` 1) as `(min, max)`, with the bulge of
    /// its arcs; `None` without vertices.
    pub fn extent(&self, axis: usize) -> Option<(i64, i64)> {
        let (low, high) = super::dimensions::extent(&self.points, axis)?;
        Some((0..self.arcs.len()).fold((low, high), |range, index| self.with_arc(index, axis, range)))
    }

    /// `range` extended by how far the arc at `index` in `arcs` bulges past it.
    fn with_arc(&self, index: usize, axis: usize, (low, high): (i64, i64)) -> (i64, i64) {
        use std::f64::consts::{FRAC_PI_2, PI};
        let Ok(arc) = self.arc_geometry(&self.arcs[index]) else { return (low, high) };
        let center = coordinate(self.arcs[index].center, axis);
        let reach = arc.radius().round() as i64;
        let [least, most] = if axis == 0 { [PI, 0.] } else { [-FRAC_PI_2, FRAC_PI_2] };
        let below = center - reach;
        let above = center + reach;
        (
            if arc.contains_angle(least) && below < low - ROUNDING_NM { below } else { low },
            if arc.contains_angle(most) && above > high + ROUNDING_NM { above } else { high },
        )
    }

    /// Whether the straight edge from `vertex` to the next one runs along the axis.
    fn stretches(&self, vertex: usize, axis: usize) -> bool {
        let next = self.points[(vertex + 1) % self.points.len()];
        coordinate(self.points[vertex], 1 - axis) == coordinate(next, 1 - axis) && self.arcs.iter().all(|arc| arc.edge != vertex)
    }

    /// Split the chain at the edges that can stretch. Empty when it has none.
    fn pieces(&self, axis: usize) -> Vec<Piece> {
        let n = self.points.len();
        let Some(first) = (0..n).find(|&vertex| self.stretches(vertex, axis)) else { return Vec::new() };
        let mut pieces: Vec<Piece> = Vec::new();
        let mut split = true;
        for vertex in (1..=n).map(|step| (first + step) % n) {
            let at = coordinate(self.points[vertex], axis);
            if split {
                pieces.push(Piece { vertices: Vec::new(), low: at, high: at });
            }
            let Some(piece) = pieces.last_mut() else { break };
            piece.vertices.push(vertex);
            (piece.low, piece.high) = (piece.low.min(at), piece.high.max(at));
            split = self.stretches(vertex, axis);
            if let Some(index) = self.arcs.iter().position(|arc| arc.edge == vertex) {
                (piece.low, piece.high) = self.with_arc(index, axis, (piece.low, piece.high));
            }
        }
        pieces
    }

    /// Which pieces a size edit along `axis` moves, with `anchor` naming the side that stays: those
    /// on the other side of the middle. `None` when one piece reaches both sides, so nothing can
    /// stretch between them, as in a circle or across a slanted side.
    fn moving(&self, axis: usize, anchor: Anchor) -> Option<(Vec<Piece>, Vec<bool>)> {
        let (low, high) = self.extent(axis)?;
        let pieces = self.pieces(axis);
        let moving = pieces
            .iter()
            .map(|piece| {
                let (at_low, at_high) = (piece.low <= low + ROUNDING_NM, piece.high >= high - ROUNDING_NM);
                match (at_low, at_high) {
                    (true, true) => None,
                    (true, false) => Some(anchor == Anchor::End),
                    (false, true) => Some(anchor == Anchor::Start),
                    (false, false) => {
                        let (middle, whole) = (i128::from(piece.low) + i128::from(piece.high), i128::from(low) + i128::from(high));
                        Some(if anchor == Anchor::Start { middle > whole } else { middle < whole })
                    }
                }
            })
            .collect::<Option<Vec<_>>>()?;
        (!pieces.is_empty()).then_some((pieces, moving))
    }

    /// Whether the width (`axis` 0) or height (`axis` 1) of this closed chain with arcs can be set.
    pub fn can_stretch(&self, axis: usize) -> bool {
        self.closed && !self.arcs.is_empty() && !self.is_anchored() && self.moving(axis, Anchor::Start).is_some()
    }

    /// The side of the outline that the straight edge from `vertex` lies on, as the axis across it
    /// and the anchor of the opposite side: dragging the edge sets the size along that axis. `None`
    /// for an arc, a slanted edge and an edge inside the extent.
    pub fn outer_edge(&self, vertex: usize) -> Option<(usize, Anchor)> {
        if vertex >= self.points.len() {
            return None;
        }
        let axis = (0..2).find(|&axis| self.stretches(vertex, 1 - axis))?;
        let (low, high) = self.extent(axis)?;
        let at = coordinate(self.points[vertex], axis);
        let anchor = if at == high && low != high {
            Anchor::Start
        } else if at == low && low != high {
            Anchor::End
        } else {
            return None;
        };
        self.can_stretch(axis).then_some((axis, anchor))
    }

    /// Set the extent along `axis` to `size_nm` while the side named by `anchor` stays. Refuses a
    /// shape that can't stretch, a size its corners don't fit in or that a part which stays reaches
    /// past, and a result outside the board range. The result is not compared with other outlines.
    fn stretched(&self, axis: usize, size_nm: i64, anchor: Anchor) -> Result<Self, CommandError> {
        let name = if axis == 0 { "Width" } else { "Height" };
        let refuse = |message: String| Err(CommandError::InvalidParams(message));
        let Some(((low, high), (pieces, moving))) = self.extent(axis).zip(self.moving(axis, anchor)) else {
            return refuse(format!("{name} can't be set: no straight edge joins the two sides of this outline."));
        };
        let by = match anchor {
            Anchor::Start => size_nm - (high - low),
            Anchor::End => (high - low) - size_nm,
        };
        let mut next = self.clone();
        for (piece, _) in pieces.iter().zip(&moving).filter(|(_, moves)| **moves) {
            for &vertex in &piece.vertices {
                shift(&mut next.points[vertex], axis, by);
                if let Some(arc) = next.arcs.iter_mut().find(|arc| arc.edge == vertex) {
                    shift(&mut arc.center, axis, by);
                }
            }
        }
        if next.points.iter().any(|point| coordinate(*point, axis).abs() > MAX_CENTER_NM) {
            return refuse(format!("{name} {size_nm} nm would leave the board coordinate range."));
        }
        // An edge that shrinks to nothing or turns around leaves no room for the corners beside it.
        let n = self.points.len();
        let length = |points: &[Point], vertex: usize| coordinate(points[(vertex + 1) % n], axis) - coordinate(points[vertex], axis);
        let shortest = (0..n)
            .filter(|&vertex| self.stretches(vertex, axis))
            .filter(|&vertex| length(&next.points, vertex).signum() != length(&self.points, vertex).signum())
            .map(|vertex| length(&self.points, vertex).abs())
            .min();
        if let Some(room) = shortest {
            let least = (high - low - room) as f64 / 1e6;
            return refuse(format!("{name} must be more than {least} mm to fit the corners of this outline."));
        }
        // A piece that stayed can reach past the new side, beside the edges that stretched.
        let wanted = match anchor {
            Anchor::Start => (low, high + by),
            Anchor::End => (low + by, high),
        };
        let reached = next.extent(axis).unwrap_or(wanted);
        if (reached.0 - wanted.0).abs() > ROUNDING_NM || (reached.1 - wanted.1).abs() > ROUNDING_NM {
            return refuse(format!("{name} can't be set to {} mm: another part of the outline reaches farther.", size_nm as f64 / 1e6));
        }
        Ok(next)
    }
}

impl BoardView<'_> {
    /// Set the width (`axis` 0) or height (`axis` 1) of a closed outline with arcs, keeping every
    /// radius, and check the result against the board's other outlines and cutouts. Returns the new
    /// drawing without changing the project.
    pub fn preview_outline_size(self, id: Uuid, axis: usize, size_nm: i64, anchor: Anchor) -> Result<Drawing, CommandError> {
        let items = self.drawings();
        let old = items.iter().find(|drawing| drawing.id == id).ok_or_else(|| CommandError::NotFound(format!("Unknown board drawing {id}.")))?;
        if !(1..=super::dimensions::MAX_DIMENSION_NM).contains(&size_nm) {
            return Err(CommandError::InvalidParams("Enter a positive size within the board coordinate range.".into()));
        }
        if !old.closed {
            return Err(CommandError::InvalidParams(format!(
                "Outline drawing {id} is not a closed chain; close the outline before setting its dimensions."
            )));
        }
        let next = old.stretched(axis, size_nm, anchor)?;
        next.validate().map_err(CommandError::InvalidParams)?;
        check_resized(self, &items, old, &next)?;
        Ok(next)
    }
}
