//! Vector fixture plots from the same ordered probe rows as the CSV and JSON exports.

use super::{probe_on_bottom, probe_on_top, purpose_name};
use crate::{
    CommandError, Session,
    board::{
        plot::{MARGIN, OUTLINE_WIDTH, PAPER, PageFrame, TITLE, TITLE_LINE},
        setup::Side,
    },
    library_graphics::Fill,
    schematic::TextAlign,
    schematic_pdf::{
        PdfError,
        pdf::{Bookmark, Document, Page},
    },
};
use base64::Engine as _;
use serde_json::{Value, json};

/// Generate a vector PDF of one board's marked probes for one purpose.
pub const EXPORT_TEST_POINT_PLOT: &str = "pcb.export_test_point_plot";

/// Fixed two-point radius in page space, independent of the land and board sizes.
fn dot(page: &mut Page, [x, y]: [f64; 2]) {
    const QUADRANT: [[f64; 2]; 4] = [[2., 0.], [1.84776, 0.76537], [std::f64::consts::SQRT_2; 2], [0.76537, 1.84776]];
    let vertices = (0..4).flat_map(|turn| {
        QUADRANT.map(|[a, b]| match turn {
            0 => [x + a, y + b],
            1 => [x - b, y + a],
            2 => [x - a, y - b],
            _ => [x + b, y - a],
        })
    });
    page.path(vertices, 0.1, true, Fill::Solid);
}

impl Session {
    pub(crate) fn test_point_plot(&self, params: &Value) -> Result<Value, CommandError> {
        let (view, report, prefix) = self.collect_test_points(params)?;
        let purpose = purpose_name(report.purpose);
        let points = &report.access.points;
        if points.is_empty() {
            return Err(CommandError::Unavailable(format!("Mark a test point for {purpose} before plotting.")));
        }
        let outline: Vec<_> = view.profile_drawings().map_err(CommandError::Unavailable)?.into_iter().filter(|drawing| drawing.closed).collect();
        // Fit in board coordinates before applying the viewing direction. The report's output
        // origin translates the rows, not the probes relative to the board outline.
        let geometry = outline.iter().flat_map(|drawing| &drawing.points).chain(points.iter().map(|p| &p.board_at));
        let frame = PageFrame::new_with_min_span(geometry, 5_000_000.);
        let heading = format!("{} — {}", view.project().name, view.name()).replace(['\r', '\n'], " ");
        let pdf = |error: PdfError| CommandError::Unavailable(error.to_string());
        let mut document = Document::new();
        let mut sides = Vec::new();
        let mut counts = Vec::new();
        let mut bookmarks = Vec::new();
        for (side, title) in [(Side::Front, "Top side"), (Side::Back, "Bottom side, viewed from below (mirrored)")] {
            let mirrored = side == Side::Back;
            let on_side = if mirrored { probe_on_bottom } else { probe_on_top };
            let mut rows = points.iter().filter(|p| on_side(p.sides)).peekable();
            if rows.peek().is_none() {
                continue;
            }
            let mut page = Page::new(PAPER);
            let title_y = PAPER[1] - MARGIN;
            page.text([MARGIN, title_y], TITLE, 0., TextAlign::Start, &format!("Test points ({purpose}), {title}")).map_err(pdf)?;
            let width = page.text_width(TITLE, &heading).map_err(pdf)?;
            let available = PAPER[0] - 2. * MARGIN;
            let size = if width > available { TITLE * available / width } else { TITLE };
            page.text([MARGIN, title_y - TITLE_LINE], size, 0., TextAlign::Start, &heading).map_err(pdf)?;
            for drawing in &outline {
                page.path(drawing.points.iter().map(|&point| frame.map(point, mirrored)), OUTLINE_WIDTH, true, Fill::None);
            }
            let mut count = 0usize;
            for row in rows {
                dot(&mut page, frame.map(row.board_at, mirrored));
                count += 1;
            }
            document.add_page(page);
            bookmarks.push(Bookmark { title, parent: None });
            sides.push(side);
            counts.push(count);
        }
        let bytes = document.finish(&bookmarks).map_err(pdf)?;
        let contents = base64::engine::general_purpose::STANDARD.encode(bytes);
        Ok(json!({
            "revision": self.revision,
            "file": {"name":format!("{prefix}-test-points.pdf"), "encoding":"base64", "contents":contents},
            "sides": sides, "points": counts,
        }))
    }
}
