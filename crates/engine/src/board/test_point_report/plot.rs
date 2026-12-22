//! Vector fixture plots from the same ordered probe rows as the CSV and JSON exports.

use super::{probe_on_bottom, probe_on_top, purpose_name};
use crate::{
    CommandError, Session,
    board::{
        drawing::Drawing,
        plot::{MARGIN, OUTLINE_WIDTH, PAPER, PageFrame, TITLE, TITLE_LINE},
        setup::Side,
    },
    library_graphics::Fill,
    schematic::{Point, TextAlign},
    schematic_pdf::{
        PdfError,
        pdf::{Bookmark, Document, Page},
    },
};
use base64::Engine as _;
use serde_json::{Value, json};

/// Generate a vector PDF of one board's marked probes for one purpose.
pub const EXPORT_TEST_POINT_PLOT: &str = "pcb.export_test_point_plot";

/// Largest distance between an arc edge of the Board Outline and the straight pieces that draw it.
const ARC_TOLERANCE_NM: f64 = 1_000.;

/// One closed contour of the Board Outline as it is drawn and fitted.
struct Contour {
    /// The vertices in order, with every arc edge followed to [`ARC_TOLERANCE_NM`].
    path: Vec<Point>,
    /// The vertices and the points where an arc edge reaches furthest along X or Y, so the
    /// fitted page bounds include the curves and not just their chords.
    extremes: Vec<Point>,
}

impl Contour {
    /// Follow the edges of a closed outline drawing, leaving straight edges unchanged and
    /// tessellating circular-arc edges. Refuses an arc edge whose geometry is not valid, rather
    /// than drawing its chord.
    fn new(drawing: &Drawing) -> Result<Self, String> {
        if let Some(arc) = drawing.arcs.iter().find(|arc| arc.edge >= drawing.points.len()) {
            drawing.arc_geometry(arc)?;
        }
        let mut path = Vec::with_capacity(drawing.points.len());
        let mut extremes = drawing.points.clone();
        for (index, point) in drawing.points.iter().enumerate() {
            path.push(*point);
            let Some(arc) = drawing.arcs.iter().find(|arc| arc.edge == index) else { continue };
            let geometry = drawing.arc_geometry(arc)?;
            let samples = geometry.display_points(ARC_TOLERANCE_NM);
            // The first sample is this vertex and the last is the next one.
            path.extend(samples.iter().skip(1).take(samples.len().saturating_sub(2)));
            let quarter = std::f64::consts::FRAC_PI_2;
            for angle in [0., quarter, std::f64::consts::PI, -quarter] {
                if geometry.contains_angle(angle) {
                    let (x, y) = geometry.point_at_angle(angle);
                    extremes.push(Point { x_nm: x.round() as i64, y_nm: y.round() as i64 });
                }
            }
        }
        Ok(Self { path, extremes })
    }
}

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
    /// Answer [`EXPORT_TEST_POINT_PLOT`] for one board and test purpose without editing the
    /// project. Refuses missing or invalid parameters, boards with no marked points for the
    /// selected purpose, invalid Board Outline profiles, and PDF encoding errors.
    pub(crate) fn test_point_plot(&self, params: &Value) -> Result<Value, CommandError> {
        let (view, report, prefix) = self.collect_test_points(params)?;
        let purpose = purpose_name(report.purpose);
        let points = &report.access.points;
        if points.is_empty() {
            return Err(CommandError::Unavailable(format!("Mark a test point for {purpose} before plotting.")));
        }
        let outline: Vec<_> = view
            .profile_drawings()
            .map_err(CommandError::Unavailable)?
            .into_iter()
            .filter(|drawing| drawing.closed)
            .map(|drawing| Contour::new(&drawing))
            .collect::<Result<_, _>>()
            .map_err(CommandError::Unavailable)?;
        // Fit in board coordinates before applying the viewing direction. The report's output
        // origin translates the rows, not the probes relative to the board outline.
        let geometry = outline.iter().flat_map(|contour| &contour.extremes).chain(points.iter().map(|p| &p.board_at));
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
            for contour in &outline {
                page.path(contour.path.iter().map(|&point| frame.map(point, mirrored)), OUTLINE_WIDTH, true, Fill::None);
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
