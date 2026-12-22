//! Repeated-board output recipes. Only the recipe owns a board ID; all derived
//! positions are rebuilt from the current closed profile for each invocation.
use super::Point;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const LIMIT: i64 = 1_000_000_000;
const COPIES: usize = 256;

/// Row-major clockwise rotations; missing trailing entries mean zero. Rail widths
/// are top, right, bottom, left. Features are [x, y, diameter] in nm measured
/// right and down from the outer top-left of the panel.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Panel {
    pub rows: u16,
    pub columns: u16,
    pub spacing_nm: i64,
    /// Required routing or scoring clearance between envelopes and to rails.
    #[serde(default)]
    pub min_gap_nm: i64,
    #[serde(default)]
    pub rotations: Vec<u16>,
    #[serde(default)]
    pub rails_nm: [i64; 4],
    #[serde(default)]
    pub fiducials: Vec<[i64; 3]>,
    #[serde(default)]
    pub tooling_holes: Vec<[i64; 3]>,
}

/// Require grid dimensions and signed spacing. Bound quarter-turn lists and registration
/// triples here; validation also checks the grid product and rotation count together.
pub(super) fn schema() -> Value {
    let dimension = json!({"type":"integer","minimum":0,"maximum":LIMIT});
    let count = json!({"type":"integer","minimum":1,"maximum":COPIES});
    let features = json!({"type":"array","maxItems":COPIES,"items":{"type":"array","minItems":3,"maxItems":3,"items":dimension}});
    json!({"type":"object","additionalProperties":false,"required":["rows","columns","spacing_nm"],"properties":{
        "rows":count,"columns":count,"spacing_nm":{"type":"integer","minimum":-LIMIT,"maximum":LIMIT},
        "min_gap_nm":dimension,"rotations":{"type":"array","maxItems":COPIES,"items":{"enum":[0,90,180,270]}},
        "rails_nm":{"type":"array","minItems":4,"maxItems":4,"items":dimension},
        "fiducials":features,"tooling_holes":features
    }})
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Placement {
    pub rotation: u16,
    offset: [i64; 2],
}

impl Placement {
    /// Rotate a displacement without translating it to the copy origin.
    pub fn vector(self, x: i64, y: i64) -> (i64, i64) {
        match self.rotation {
            90 => (-y, x),
            180 => (-x, -y),
            270 => (y, -x),
            _ => (x, y),
        }
    }

    /// Place drawing vertices and arc centers together, preserving sweep direction.
    pub fn drawing(self, source: &super::drawing::Drawing) -> super::drawing::Drawing {
        let mut drawing = source.clone();
        for point in &mut drawing.points {
            *point = self.point(*point);
        }
        for arc in &mut drawing.arcs {
            arc.center = self.point(arc.center);
        }
        drawing
    }

    /// Rotate a board point and translate it into panel coordinates.
    pub fn point(self, p: Point) -> Point {
        let (x, y) = self.vector(p.x_nm, p.y_nm);
        Point { x_nm: x + self.offset[0], y_nm: y + self.offset[1] }
    }
}

#[derive(Default)]
pub(super) struct Layout {
    pub copies: Vec<Placement>,
    pub rails: Vec<Vec<Point>>,
    pub marks: Vec<(Point, i64)>,
    pub holes: Vec<(Point, i64)>,
    pub findings: Vec<String>,
    pub invalid: bool,
}

#[derive(Clone, Copy)]
struct Rect(i64, i64, i64, i64);

impl Rect {
    fn gap(self, b: Self) -> (i64, i64) {
        ((self.0 - b.2).max(b.0 - self.2), (self.1 - b.3).max(b.1 - self.3))
    }

    fn too_close(dx: i64, dy: i64, required: i64) -> bool {
        i128::from(dx.max(0)).pow(2) + i128::from(dy.max(0)).pow(2) < i128::from(required).pow(2)
    }

    /// The full disk must fit inside the rectangle; touching an edge is allowed.
    fn contains(self, x: i64, y: i64, r: i64) -> bool {
        x - r >= self.0 && x + r <= self.2 && y - r >= self.1 && y + r <= self.3
    }
}

/// Scoped to one board in an Output Setup dialog. Reuse its profile across edits
/// and its messages across repaints, including invalid profiles and recipes.
#[derive(Debug, Default)]
pub struct PanelPreview {
    revision: u64,
    profile: Option<Result<(Point, Point), String>>,
    panel: Option<Panel>,
    messages: Vec<String>,
}

impl PanelPreview {
    /// Cache one board's profile until the revision changes; draft edits reuse the profile
    /// but recompute findings. Start a fresh preview when switching boards.
    pub fn messages(&mut self, revision: u64, board: super::view::BoardView<'_>, panel: &Panel) -> &[String] {
        if self.revision != revision {
            *self = Self { revision, ..Self::default() };
        }
        if self.panel.as_ref() != Some(panel) {
            let profile = self.profile.get_or_insert_with(|| Panel::profile(board));
            self.messages = match profile.clone().and_then(|bounds| panel.arrange(bounds, 8)) {
                Ok(layout) => layout.findings,
                Err(error) => vec![error],
            };
            self.panel = Some(panel.clone());
        }
        &self.messages
    }
}

impl Panel {
    /// Full diagnostics for callers that need one finding per conflicting pair.
    pub fn findings(&self, board: super::view::BoardView<'_>) -> Result<Vec<String>, String> {
        Ok(self.layout(board)?.findings)
    }

    /// Check copy count, quarter turns and dimensions independently of the board profile.
    pub(super) fn validate(&self) -> Result<(), String> {
        let count = usize::from(self.rows) * usize::from(self.columns);
        if !(1..=COPIES).contains(&count) || self.rotations.len() > count || self.rotations.iter().any(|r| !matches!(r, 0 | 90 | 180 | 270)) {
            return Err("Choose 1–256 panel copies with rotations of 0, 90, 180 or 270 degrees.".into());
        }
        if !(-LIMIT..=LIMIT).contains(&self.spacing_nm)
            || !(0..=LIMIT).contains(&self.min_gap_nm)
            || self.rails_nm.iter().any(|v| !(0..=LIMIT).contains(v))
            || [&self.fiducials, &self.tooling_holes].iter().any(|features| {
                features.len() > COPIES
                    || features.iter().any(|&[x, y, d]| !(0..=LIMIT).contains(&x) || !(0..=LIMIT).contains(&y) || !(1000..=LIMIT).contains(&d))
            })
        {
            return Err("Use panel dimensions up to 1 m and at most 256 features of each kind, diameter at least 1 µm.".into());
        }
        Ok(())
    }

    /// Build the export layout with the complete set of findings.
    pub(super) fn layout(&self, board: super::view::BoardView<'_>) -> Result<Layout, String> {
        self.arrange(Self::profile(board)?, usize::MAX)
    }

    /// Bound the closed profile drawings, including their arc extrema.
    fn profile(board: super::view::BoardView<'_>) -> Result<(Point, Point), String> {
        let mut profile = board.profile_drawings()?;
        profile.retain(|drawing| drawing.closed);
        super::view::BoardView::drawing_bounds(&profile).ok_or_else(|| "Panel generation needs a closed board profile.".into())
    }

    /// Place rotated copies and registration features; limit retained diagnostics, not checks.
    fn arrange(&self, bounds: (Point, Point), limit: usize) -> Result<Layout, String> {
        self.validate()?;
        let (Point { x_nm: x, y_nm: y }, Point { x_nm: right, y_nm: bottom }) = bounds;
        if x >= right || y >= bottom || right.abs_diff(x) > LIMIT as u64 || bottom.abs_diff(y) > LIMIT as u64 {
            return Err("Panel generation needs a closed board profile up to 1 m across.".into());
        }
        let (w, h) = (right - x, bottom - y);
        let (rows, cols) = (usize::from(self.rows), usize::from(self.columns));
        let mut widths = vec![0; cols];
        let mut heights = vec![0; rows];
        let dimensions = |i: usize| {
            let angle = self.rotations.get(i).copied().unwrap_or_default();
            if matches!(angle, 90 | 270) { (angle, h, w) } else { (angle, w, h) }
        };
        for i in 0..rows * cols {
            let (_, cw, ch) = dimensions(i);
            widths[i % cols] = widths[i % cols].max(cw);
            heights[i / cols] = heights[i / cols].max(ch);
        }
        let [t, r, b, l] = self.rails_nm;
        let mut layout = Layout::default();
        let mut omitted = 0;
        let mut report = |message: std::fmt::Arguments<'_>| {
            if layout.findings.len() < limit {
                layout.findings.push(message.to_string());
            } else {
                omitted += 1;
            }
        };
        let mut boxes = Vec::<Rect>::new();
        let mut min_gap = f64::INFINITY;
        let required = self.min_gap_nm;
        let setback = |rail| if rail > 0 { required } else { 0 };
        let mut top = t + setback(t);
        for (row, height) in heights.into_iter().enumerate() {
            let mut left = l + setback(l);
            for (col, width) in widths.iter().enumerate() {
                let i = row * cols + col;
                let (rotation, cw, ch) = dimensions(i);
                let rect = Rect(left, top, left + cw, top + ch);
                for (j, prior) in boxes.iter().enumerate() {
                    let (dx, dy) = rect.gap(*prior);
                    if dx < 0 && dy < 0 {
                        report(format_args!("Copies {} and {} overlap.", j + 1, i + 1));
                    } else if Rect::too_close(dx, dy, required) {
                        report(format_args!("Copies {} and {} are closer than the required {required} nm gap.", j + 1, i + 1));
                    }
                    min_gap = min_gap.min((dx.max(0) as f64).hypot(dy.max(0) as f64));
                }
                boxes.push(rect);
                let (ox, oy) = match rotation {
                    90 => (bottom, -x),
                    180 => (right, bottom),
                    270 => (-y, right),
                    _ => (-x, -y),
                };
                layout.copies.push(Placement { rotation, offset: [x + left + ox, y + top + oy] });
                left += width + self.spacing_nm;
            }
            top += height + self.spacing_nm;
        }
        let end_x = boxes.iter().map(|v| v.2).max().ok_or("Panel needs at least one copy.")? + r + setback(r);
        let end_y = boxes.iter().map(|v| v.3).max().ok_or("Panel needs at least one copy.")? + b + setback(b);
        let at = |dx, dy| Point { x_nm: x + dx, y_nm: y + dy };
        let rails = [Rect(0, 0, end_x, t), Rect(end_x - r, t, end_x, end_y - b), Rect(0, end_y - b, end_x, end_y), Rect(0, t, l, end_y - b)];
        for rail in rails {
            let Rect(a, b, c, d) = rail;
            if a == c || b == d {
                continue;
            }
            for (i, copy) in boxes.iter().enumerate() {
                let (dx, dy) = copy.gap(rail);
                if dx < 0 && dy < 0 {
                    report(format_args!("Copy {} overlaps a rail.", i + 1));
                } else if Rect::too_close(dx, dy, required) {
                    report(format_args!("Copy {} is closer to a rail than the required {required} nm gap.", i + 1));
                }
            }
            layout.rails.push(vec![at(a, b), at(c, b), at(c, d), at(a, d)]);
        }
        if end_x > LIMIT || end_y > LIMIT || boxes.iter().any(|v| v.0 < l || v.1 < t) {
            report(format_args!("Panel exceeds 1 m or extends before its origin."));
        }
        let mut feature = |fx, fy, diameter| {
            if !rails.iter().any(|rail| rail.contains(fx, fy, (diameter + 1) / 2)) {
                report(format_args!("Feature at {fx}, {fy} nm is not wholly on a rail."));
            }
            (at(fx, fy), diameter)
        };
        for &[fx, fy, d] in &self.fiducials {
            layout.marks.push(feature(fx, fy, d));
        }
        // Check the actual Excellon tool, which can be wider than the requested hole.
        for &[fx, fy, d] in &self.tooling_holes {
            layout.holes.push(feature(fx, fy, super::fabrication::written_drill_nm(d)));
        }
        if omitted > 0 {
            layout.findings.push(format!("{omitted} more panel findings"));
        }
        layout.invalid = !layout.findings.is_empty();
        if min_gap.is_finite() {
            layout.findings.push(format!("Minimum copy gap: {min_gap:.0} nm."));
        }
        Ok(layout)
    }
}
