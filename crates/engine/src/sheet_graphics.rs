//! Standalone lines and rectangles drawn on schematic sheets and their shared revision-checked
//! commands.
//!
//! A drawing carries no electrical meaning. It joins no net, takes no wire and is skipped by
//! connectivity, checks, netlists, wire healing and the wire tool, so one that crosses or
//! touches a wire, pin or junction changes no connection. Its outline uses the library drawing
//! rules, so the canvas, extents and PDF export agree.
use crate::library_graphics::{Fill, Geometry, Graphic};
use crate::schematic::Point;
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Draw a line or rectangle on a sheet.
pub const ADD: &str = "schematic.place_graphic";
/// Change a drawing's shape, line width or line style.
pub const SET: &str = "schematic.set_graphic";
/// Remove a drawing.
pub const DELETE: &str = "schematic.delete_graphic";
/// Per-sheet limit independent of component, wire, label and text counts.
pub const MAX_GRAPHICS: usize = 1024;
/// Most points of one line; the library polyline limit.
pub const MAX_POINTS: usize = 64;
/// Line width of a new drawing: 0.1524 mm (6 mil), a common schematic graphic line width.
pub const DEFAULT_STROKE_NM: i64 = 152_400;
/// Thinnest and widest line; the upper bound is the library stroke limit.
pub const STROKE_RANGE_NM: std::ops::RangeInclusive<i64> = 10_000..=2_000_000;
/// Smallest dash and dot spacing unit, so thin lines still show a readable pattern.
const MIN_PATTERN_NM: i64 = 254_000;
/// Most dash or dot periods along one drawing's outline; a longer pattern is drawn solid.
const MAX_PIECES: usize = 20_000;

/// How a drawing's line is stroked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineStyle {
    #[default]
    Solid,
    Dashed,
    Dotted,
}

impl LineStyle {
    /// Whether the style is the default, which storage leaves out.
    pub fn is_solid(&self) -> bool {
        *self == Self::Solid
    }
}

/// The geometry of a drawing in sheet coordinates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Shape {
    /// Straight segments through 2 to [`MAX_POINTS`] points, open at both ends.
    Line { points: Vec<Point> },
    /// An unfilled axis-aligned rectangle. Stored with `start` as the top-left corner and `end`
    /// as the bottom-right one; commands accept any two opposite corners and normalize them.
    Rectangle { start: Point, end: Point },
}

impl Shape {
    /// The defining points: a line's points in order, or a rectangle's two stored corners.
    pub fn points(&self) -> Vec<Point> {
        match self {
            Self::Line { points } => points.clone(),
            Self::Rectangle { start, end } => vec![*start, *end],
        }
    }

    /// The drawn outline in order. A rectangle's outline returns to its first corner.
    pub fn outline(&self) -> Vec<Point> {
        match self {
            Self::Line { points } => points.clone(),
            Self::Rectangle { start, end } => {
                vec![*start, Point { x_nm: end.x_nm, y_nm: start.y_nm }, *end, Point { x_nm: start.x_nm, y_nm: end.y_nm }, *start]
            }
        }
    }

    /// Put a rectangle's top-left corner first; a line is returned unchanged.
    pub fn normalized(self) -> Self {
        match self {
            Self::Rectangle { start, end } => Self::Rectangle {
                start: Point { x_nm: start.x_nm.min(end.x_nm), y_nm: start.y_nm.min(end.y_nm) },
                end: Point { x_nm: start.x_nm.max(end.x_nm), y_nm: start.y_nm.max(end.y_nm) },
            },
            line => line,
        }
    }

    /// Map every defining point, stopping at the first error, and normalize the result so a
    /// rotated or mirrored rectangle keeps its top-left corner first.
    pub(crate) fn mapped<E>(&self, mut map: impl FnMut(Point) -> Result<Point, E>) -> Result<Self, E> {
        let shape = match self {
            Self::Line { points } => Self::Line { points: points.iter().map(|point| map(*point)).collect::<Result<_, _>>()? },
            Self::Rectangle { start, end } => Self::Rectangle { start: map(*start)?, end: map(*end)? },
        };
        Ok(shape.normalized())
    }
}

/// One standalone drawing on a sheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SheetGraphic {
    pub id: u64,
    pub shape: Shape,
    pub stroke_width_nm: i64,
    /// Solid unless set; storage omits a solid style.
    #[serde(default, skip_serializing_if = "LineStyle::is_solid")]
    pub style: LineStyle,
}

impl SheetGraphic {
    /// Stable command identity independent of the shape.
    pub fn object_id(&self) -> String {
        format!("graphic-{}", self.id)
    }

    /// Editable properties in the shared command format.
    pub fn inspect(&self) -> Value {
        json!({"id":self.object_id(),"shape":self.shape,"stroke_width_nm":self.stroke_width_nm,"style":self.style})
    }

    /// The library drawing with the same outline and width, for validation and extents.
    pub fn graphic(&self) -> Graphic {
        let geometry = match &self.shape {
            Shape::Line { points } => Geometry::Polyline { points: points.clone(), closed: false },
            Shape::Rectangle { start, end } => Geometry::Rectangle { min: *start, max: *end },
        };
        Graphic { geometry, stroke_nm: self.stroke_width_nm, fill: Fill::None }
    }

    /// Check the width, the point count, zero-length segments, a rectangle's size and the
    /// schematic coordinate bounds. A zero-length line or a rectangle without width or height
    /// is refused rather than stored as an invisible drawing. Messages say what to change.
    pub fn validate(&self) -> Result<(), String> {
        if !STROKE_RANGE_NM.contains(&self.stroke_width_nm) {
            return Err("Line width must be from 0.01 mm to 2 mm.".into());
        }
        match &self.shape {
            Shape::Line { points } => {
                if !(2..=MAX_POINTS).contains(&points.len()) {
                    return Err(format!("A line needs 2 to {MAX_POINTS} points."));
                }
                if points.windows(2).any(|pair| pair[0] == pair[1]) {
                    return Err("A line needs a nonzero length between each pair of points.".into());
                }
            }
            Shape::Rectangle { start, end } => {
                if start.x_nm >= end.x_nm || start.y_nm >= end.y_nm {
                    return Err("A rectangle needs a nonzero width and height.".into());
                }
            }
        }
        if !self.shape.points().iter().all(wire::valid_point) || self.graphic().validate(schematic::SHEET_EDGE_NM).is_err() {
            return Err("The drawing extends outside the schematic area.".into());
        }
        Ok(())
    }

    /// Model corners of the drawn outline, widened by half the line width.
    pub fn extent(&self) -> [Point; 2] {
        let points = self.shape.points();
        let half = self.stroke_width_nm / 2;
        let min = |f: fn(&Point) -> i64| points.iter().map(f).min().unwrap_or(0);
        let max = |f: fn(&Point) -> i64| points.iter().map(f).max().unwrap_or(0);
        [Point { x_nm: min(|p| p.x_nm) - half, y_nm: min(|p| p.y_nm) - half }, Point { x_nm: max(|p| p.x_nm) + half, y_nm: max(|p| p.y_nm) + half }]
    }

    /// The pieces the line is stroked as, with round ends. Solid gives the whole outline;
    /// dashed and dotted split it into dashes or dots that continue around corners. A dot is a
    /// piece whose two points coincide or lie 1 nm apart, which round caps draw as a disc. A
    /// pattern of more than 20000 periods is drawn solid instead.
    pub fn strokes(&self) -> Vec<Vec<Point>> {
        self.pieces(None)
    }

    /// The model length of one dash or dot period, or `None` for a solid line or a pattern long
    /// enough to be drawn solid. A view can draw the outline solid when this is too small to see.
    pub fn pattern_period_nm(&self) -> Option<f64> {
        let (on, off) = self.pattern()?;
        let outline = self.shape.outline();
        let length: f64 = outline.windows(2).map(|pair| ((pair[1].x_nm - pair[0].x_nm) as f64).hypot((pair[1].y_nm - pair[0].y_nm) as f64)).sum();
        (length / (on + off) <= MAX_PIECES as f64).then_some(on + off)
    }

    /// The pieces of [`Self::strokes`] that can reach the model rectangle `window` (its minimum
    /// and maximum corners), with the same pattern phase. Work is proportional to the pieces
    /// near the window, not the outline's length. A piece crossing a corner whose previous
    /// segment lies outside the window starts again at the corner.
    pub fn strokes_within(&self, window: [Point; 2]) -> Vec<Vec<Point>> {
        self.pieces(Some(window))
    }

    /// An upper bound on the number of pieces [`Self::strokes_within`] returns for `window`,
    /// from each segment's clipped length alone, without splitting the outline; `None` when the
    /// line is stroked as one solid outline. Each clipped segment counts its periods, rounded up,
    /// plus two: the pattern starts up to one period before the clipped span and may end inside
    /// another, so the bound never falls below the real count.
    /// A view uses it to share one piece budget among the drawings of a frame.
    pub fn pieces_within_bound(&self, window: [Point; 2]) -> Option<usize> {
        let period = self.pattern_period_nm()?;
        let margin = self.window_margin(period);
        let outline = self.shape.outline();
        Some(
            outline
                .windows(2)
                .map(|pair| {
                    let (a, b) = (pair[0], pair[1]);
                    let length = ((b.x_nm - a.x_nm) as f64).hypot((b.y_nm - a.y_nm) as f64);
                    match clip(a, b, length, window, margin) {
                        Some((from, to)) if length > 0. => ((to - from) / period).ceil() as usize + 2,
                        _ => 0,
                    }
                })
                .sum(),
        )
    }

    /// How far beyond a window a piece can start and still reach it: one period plus half the
    /// line width.
    fn window_margin(&self, period: f64) -> f64 {
        period + self.stroke_width_nm as f64 / 2.
    }

    /// Dash and gap lengths, or `None` when the line is solid.
    fn pattern(&self) -> Option<(f64, f64)> {
        let unit = self.stroke_width_nm.max(MIN_PATTERN_NM) as f64;
        match self.style {
            LineStyle::Solid => None,
            LineStyle::Dashed => Some((4. * unit, 2.5 * unit)),
            LineStyle::Dotted => Some((1., 2. * unit)),
        }
    }

    /// Split the outline into pattern pieces, keeping only the parts of each segment within
    /// `window` widened by one period and half the line width when a window is given.
    fn pieces(&self, window: Option<[Point; 2]>) -> Vec<Vec<Point>> {
        let outline = self.shape.outline();
        let Some(period) = self.pattern_period_nm() else {
            return vec![outline];
        };
        let Some((on, _)) = self.pattern() else {
            return vec![outline];
        };
        let margin = self.window_margin(period);
        let mut pieces: Vec<Vec<Point>> = Vec::new();
        // Whether the last piece continues into the next segment.
        let mut open = false;
        let mut travelled = 0.;
        for pair in outline.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
            let length = dx.hypot(dy);
            if length == 0. {
                continue;
            }
            let (mut s, stop) = match window {
                None => (0., length),
                Some(window) => match clip(a, b, length, window, margin) {
                    Some((from, to)) => ((from - (travelled + from) % period).max(0.), to),
                    None => (length, length),
                },
            };
            if s > 0. {
                open = false;
            }
            let at = |s: f64| Point { x_nm: a.x_nm + (dx * s / length).round() as i64, y_nm: a.y_nm + (dy * s / length).round() as i64 };
            while s < stop {
                let phase = (travelled + s) % period;
                if phase + 0.5 < on {
                    let end = (s + on - phase).min(length);
                    if !open {
                        pieces.push(vec![at(s)]);
                    }
                    if let Some(piece) = pieces.last_mut() {
                        piece.push(at(end));
                    }
                    open = end >= length;
                    s = end;
                } else {
                    open = false;
                    s += period - phase;
                }
            }
            if stop < length {
                open = false;
            }
            travelled += length;
        }
        pieces
    }
}

/// The distances along segment `a`–`b` of the given `length` between which it lies within
/// `window` widened by `margin`, or `None` when it misses the window.
fn clip(a: Point, b: Point, length: f64, [min, max]: [Point; 2], margin: f64) -> Option<(f64, f64)> {
    let (mut from, mut to) = (0f64, 1f64);
    for (start, delta, low, high) in [
        (a.x_nm as f64, (b.x_nm - a.x_nm) as f64, min.x_nm as f64 - margin, max.x_nm as f64 + margin),
        (a.y_nm as f64, (b.y_nm - a.y_nm) as f64, min.y_nm as f64 - margin, max.y_nm as f64 + margin),
    ] {
        if delta == 0. {
            if start < low || start > high {
                return None;
            }
            continue;
        }
        let (t0, t1) = ((low - start) / delta, (high - start) / delta);
        from = from.max(t0.min(t1));
        to = to.min(t0.max(t1));
    }
    (from <= to).then_some((from * length, to * length))
}

impl Project {
    /// Drawings on the addressed schematic sheet, in ascending identity order.
    pub fn graphics(&self) -> &[SheetGraphic] {
        &self.graphics
    }

    /// Validate every sheet's drawings before adoption; codecs also check IDs against other objects.
    pub(crate) fn validate_graphics(&self) -> Result<(), String> {
        for sheet in self.sheets.iter() {
            if sheet.graphics.len() > MAX_GRAPHICS {
                return Err(format!("a sheet holds at most {MAX_GRAPHICS} drawings"));
            }
            let mut ids = BTreeSet::new();
            for graphic in sheet.graphics.iter() {
                persistence::validate_id(&mut ids, graphic.id)?;
                graphic.validate()?;
            }
        }
        Ok(())
    }
}

/// Read an optional parameter, keeping the current value when it is omitted.
fn optional<T: serde::de::DeserializeOwned>(params: &Value, key: &str, current: T) -> Result<T, CommandError> {
    match params.get(key) {
        Some(value) => serde_json::from_value(value.clone()).map_err(|_| CommandError::InvalidParams(format!("invalid drawing {key}"))),
        None => Ok(current),
    }
}

impl Session {
    /// Draw, edit or delete one drawing as a single undo step. Unknown or foreign IDs, invalid
    /// shapes and stale revisions leave the snapshot intact; an unchanged edit records nothing.
    /// A new drawing needs a shape; an edit keeps each omitted property.
    pub(crate) fn edit_graphic(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let mut project = self.open_project()?.clone();
        let index = if command == ADD {
            None
        } else {
            let id = params["id"].as_str().and_then(|id| schematic::wiring::parse_id(id, "graphic-"));
            Some(
                project
                    .graphics
                    .iter()
                    .position(|graphic| Some(graphic.id) == id)
                    .ok_or_else(|| CommandError::NotFound("unknown drawing on this sheet".into()))?,
            )
        };
        match index {
            Some(index) if command == DELETE => {
                Arc::make_mut(&mut project.sheet_mut().graphics).remove(index);
            }
            _ => {
                if index.is_none() && project.graphics.len() >= MAX_GRAPHICS {
                    return Err(CommandError::CapExceeded(format!("sheet already has {MAX_GRAPHICS} drawings")));
                }
                let current = index.map(|index| project.graphics[index].clone());
                let shape = match (params.get("shape"), &current) {
                    (Some(_), _) => optional::<Shape>(params, "shape", Shape::Line { points: Vec::new() })?.normalized(),
                    (None, Some(graphic)) => graphic.shape.clone(),
                    (None, None) => return Err(CommandError::InvalidParams("a new drawing needs a shape".into())),
                };
                let graphic = SheetGraphic {
                    id: match &current {
                        Some(graphic) => graphic.id,
                        None => self.next_object_id()?,
                    },
                    shape,
                    stroke_width_nm: optional(params, "stroke_width_nm", current.as_ref().map_or(DEFAULT_STROKE_NM, |g| g.stroke_width_nm))?,
                    style: optional(params, "style", current.as_ref().map_or(LineStyle::Solid, |g| g.style))?,
                };
                graphic.validate().map_err(CommandError::InvalidParams)?;
                match index {
                    Some(index) if project.graphics[index] == graphic => return Ok(()),
                    Some(index) => Arc::make_mut(&mut project.sheet_mut().graphics)[index] = graphic,
                    None => Arc::make_mut(&mut project.sheet_mut().graphics).push(graphic),
                }
            }
        }
        self.change(project)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
