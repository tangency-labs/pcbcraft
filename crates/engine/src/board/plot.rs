//! Shared vector-PDF page framing for board drawings and plots.
//!
//! Fixed A4 landscape paper, margins, title band and board-to-page transform ensure that
//! assembly drawings and test-point plots stay deterministic and align across top and
//! mirrored bottom pages.

use crate::schematic::Point;

/// A4 landscape, in PDF points.
pub(crate) const PAPER: [f64; 2] = [841.89, 595.28];
pub(crate) const MARGIN: f64 = 36.;
pub(crate) const TITLE: f64 = 12.;
/// Room above the board for the drawing title and project name.
pub(crate) const TITLE_BAND: f64 = 33.;
/// From the first title line to the second.
pub(crate) const TITLE_LINE: f64 = 17.;
pub(crate) const OUTLINE_WIDTH: f64 = 1.;

/// Map board nanometres to page points at one scale for every page, so both sides line up.
pub(crate) struct PageFrame {
    min: [f64; 2],
    max: [f64; 2],
    pub(crate) scale: f64,
    offset: [f64; 2],
}

impl PageFrame {
    /// Fit the box around `points` into the paper below the title band, centred.
    pub(crate) fn new<'a>(points: impl IntoIterator<Item = &'a Point>) -> Self {
        let (min, max) = Self::bounds(points);
        Self::from_bounds(min, max)
    }

    /// Fit the box around `points`, symmetrically expanding any axis narrower than `min_span_nm`
    /// so degenerate point sets (such as a single point without an outline) keep a sane scale.
    pub(crate) fn new_with_min_span<'a>(points: impl IntoIterator<Item = &'a Point>, min_span_nm: f64) -> Self {
        let (mut min, mut max) = Self::bounds(points);
        for axis in 0..2 {
            let span = max[axis] - min[axis];
            if span < min_span_nm {
                let pad = (min_span_nm - span) / 2.;
                min[axis] -= pad;
                max[axis] += pad;
            }
        }
        Self::from_bounds(min, max)
    }

    fn bounds<'a>(points: impl IntoIterator<Item = &'a Point>) -> ([f64; 2], [f64; 2]) {
        points.into_iter().fold(([f64::MAX; 2], [f64::MIN; 2]), |(min, max), p| {
            let [x, y] = [p.x_nm as f64, p.y_nm as f64];
            ([min[0].min(x), min[1].min(y)], [max[0].max(x), max[1].max(y)])
        })
    }

    fn from_bounds(min: [f64; 2], max: [f64; 2]) -> Self {
        let size = [(max[0] - min[0]).max(1.), (max[1] - min[1]).max(1.)];
        let area = [PAPER[0] - 2. * MARGIN, PAPER[1] - 2. * MARGIN - TITLE_BAND];
        let scale = (area[0] / size[0]).min(area[1] / size[1]);
        let offset = [MARGIN + (area[0] - size[0] * scale) / 2., MARGIN + (area[1] - size[1] * scale) / 2.];
        Self { min, max, scale, offset }
    }

    /// Page point of a board point; a mirrored page reverses X, as seen from below.
    pub(crate) fn map(&self, point: Point, mirrored: bool) -> [f64; 2] {
        let x = if mirrored { self.max[0] - point.x_nm as f64 } else { point.x_nm as f64 - self.min[0] };
        [self.offset[0] + x * self.scale, self.offset[1] + (self.max[1] - point.y_nm as f64) * self.scale]
    }
}
