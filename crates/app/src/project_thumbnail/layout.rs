//! Read-only board geometry fitted to a Home preview.

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, pos2};
use pcbcraft_chrome::{Tokens, board};
use pcbcraft_engine::{
    board::{
        arc::{ArcTrack, Direction, geometry::ArcGeometry},
        definition::GraphicPurpose,
        setup::{LayerPurpose, Side},
        view::{BoardView, CopperLayers, PadLand, PadView},
    },
    schematic::Point,
};

/// Bound rasterization work and retained geometry per Home card.
const MAX_POINTS: usize = 50_000;
const MM_PER_NM: f32 = 1.0e-6;
const OPENING_POINTS: usize = 34;

/// Explicit layer roles, resolved to the active board palette at paint time.
#[derive(Clone, Copy, Debug)]
enum Ink {
    /// Copper on a side, or (`None`) on the inner layer at this position from 0 for Inner 1.
    Copper(Option<Side>, usize),
    Through,
    /// A technical layer on the front (`true`) or back.
    Technical(board::GraphicStyle, bool),
    Outline,
}

impl Ink {
    /// Resolve the saved layer role in the current canvas scheme.
    fn color(self) -> Color32 {
        match self {
            Self::Copper(Some(side), _) => board::copper_color(Some(side == Side::Front)),
            Self::Copper(None, inner) => pcbcraft_chrome::canvas_scheme::active().inner(inner),
            Self::Through => pcbcraft_chrome::canvas_scheme::active().through_hole_pad,
            Self::Technical(style, front) => {
                let s = pcbcraft_chrome::canvas_scheme::active();
                match style {
                    board::GraphicStyle::Silkscreen => s.silkscreen.side(front),
                    board::GraphicStyle::Fabrication => s.fabrication.side(front),
                    board::GraphicStyle::Courtyard => s.courtyard.side(front),
                }
            }
            Self::Outline => pcbcraft_chrome::canvas_scheme::active().outline,
        }
    }
}

/// An authored path or area projected into board millimetres.
#[derive(Debug)]
struct Path {
    points: Vec<Pos2>,
    closed: bool,
    /// The shared painter uses hairline ink where an older drawing has no physical stroke.
    width: Option<f32>,
    /// An empty index list denotes a convex fill. None denotes a stroke-only path.
    fill: Option<Vec<[u32; 3]>>,
    ink: Ink,
}

impl Path {
    /// Include the physical width in framing; screen-space hairlines fit inside the card inset.
    fn bounds(&self) -> Rect {
        Rect::from_points(&self.points).expand(self.width.unwrap_or_default() / 2.0)
    }

    /// Paint authored paths and fills using the same primitives as the board editor.
    fn paint(&self, p: &Painter, scale: f32, screen: impl Fn(Pos2) -> Pos2) {
        let points: Vec<_> = self.points.iter().copied().map(screen).collect();
        let color = self.ink.color();
        if let Some(triangles) = &self.fill {
            if triangles.is_empty() {
                p.add(Shape::convex_polygon(points.clone(), color, Stroke::NONE));
            } else {
                board::GraphicDrawing::paint_physical(p, &points, triangles, self.closed, 0.0, color);
            }
        }
        if let Some(width) = self.width {
            let minimum = if matches!(self.ink, Ink::Copper(..)) { 0.7 } else { 0.5 };
            board::physical_stroke(p, &points, self.closed, (width * scale).max(minimum), color);
        } else if self.fill.is_none() {
            board::drawing(p, points, self.closed, None, false, false, color);
        }
    }
}

/// A circular or slotted opening, overlaid after board copper.
#[derive(Debug)]
struct Opening {
    ends: [Pos2; 2],
    radius: f32,
    via_radius: Option<f32>,
    /// A pad's plated drill or slot, filled like the board canvas's plated openings.
    plated: bool,
}

impl Opening {
    /// Fit the outer extent of the opening or via annulus.
    fn bounds(&self) -> Rect {
        Rect::from_two_pos(self.ends[0], self.ends[1]).expand(self.via_radius.unwrap_or(self.radius))
    }

    /// Paint from the shared board hole, slot and via primitives.
    fn paint(&self, p: &Painter, scale: f32, screen: impl Fn(Pos2) -> Pos2) {
        let ends = self.ends.map(screen);
        let radius = self.radius * scale;
        if let Some(land_radius) = self.via_radius {
            board::via(p, ends[0], land_radius * scale, radius, false, false, None);
        } else if self.plated {
            board::plated_slot_opening(p, ends, radius);
        } else {
            board::non_plated_slot(p, ends, radius, false);
        }
    }
}

/// Disposable resolved artwork in millimetres, independent of the board session and camera.
#[derive(Debug)]
pub(crate) struct Thumbnail {
    bounds: Rect,
    paths: Vec<Path>,
    openings: Vec<Opening>,
    markers: Vec<(Pos2, Ink)>,
    points: usize,
}

/// Whether a board contains physical work that can serve as the project's preview.
/// An initialized board with only setup or an outline still leaves room for schematic fallback.
pub(super) fn has_content(view: BoardView<'_>) -> bool {
    view.footprint_ids().len() != 0 || !view.tracks().is_empty() || !view.arc_tracks().is_empty() || !view.vias().is_empty()
}

impl Thumbnail {
    /// Project one explicitly addressed, saved board. Oversized drawings yield no preview.
    pub(super) fn new(view: BoardView<'_>) -> Option<Self> {
        if !has_content(view) {
            return None;
        }
        let minimum = view.footprint_ids().len() + 2 * view.tracks().len() + 2 * view.arc_tracks().len() + OPENING_POINTS * view.vias().len();
        if minimum > MAX_POINTS {
            return None;
        }
        let mut thumb = Self { bounds: Rect::NOTHING, paths: Vec::new(), openings: Vec::new(), markers: Vec::new(), points: 0 };
        let layers = view.layers();
        let layer = |id| layers.iter().find(|layer| layer.id == id);
        let copper =
            |id| layer(id).map_or(Ink::Copper(None, 0), |layer| Ink::Copper(layer.side, crate::board_appearance::inner_position(view, layer)));
        let front = |layer: &pcbcraft_engine::board::setup::Layer| layer.side != Some(Side::Back);
        for drawing in view.drawings().into_iter().filter(|drawing| drawing.text.is_none()) {
            let Some(layer) = layer(drawing.layer) else { continue };
            let ink = match layer.purpose {
                LayerPurpose::Outline => Ink::Outline,
                LayerPurpose::Silkscreen => Ink::Technical(board::GraphicStyle::Silkscreen, front(layer)),
                _ => continue,
            };
            let fill = if drawing.filled {
                use pcbcraft_geometry::substrate::{BoardPoint, polygon_triangles};
                let points: Vec<_> = drawing.points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect();
                polygon_triangles(&points).ok().filter(|triangles| !triangles.is_empty())
            } else {
                None
            };
            thumb.push(Path {
                points: drawing.points.into_iter().map(mm).collect(),
                closed: drawing.closed,
                width: drawing.stroke_nm.map(length_mm).filter(|width| *width > 0.0),
                fill,
                ink,
            })?;
        }
        for track in view.tracks() {
            thumb.push(Path {
                points: [track.start, track.end].map(mm).to_vec(),
                closed: false,
                width: Some(length_mm(track.width_nm)),
                fill: None,
                ink: copper(track.layer),
            })?;
        }
        for arc in view.arc_tracks() {
            thumb.push(Path { points: arc_points(arc)?, closed: false, width: Some(length_mm(arc.width_nm)), fill: None, ink: copper(arc.layer) })?;
        }
        for footprint in view.footprints() {
            let start = thumb.points;
            for graphic in footprint.graphics.into_iter().filter(|graphic| !graphic.reference) {
                let style = match graphic.purpose {
                    GraphicPurpose::Silkscreen => board::GraphicStyle::Silkscreen,
                    GraphicPurpose::Fabrication => board::GraphicStyle::Fabrication,
                    GraphicPurpose::Courtyard => continue,
                };
                // Like a filled board drawing, filled silkscreen artwork may have no outline stroke.
                thumb.push(Path {
                    points: graphic.points.into_iter().map(mm).collect(),
                    closed: graphic.closed,
                    width: graphic.stroke_nm.map(length_mm).filter(|width| *width > 0.0),
                    fill: (!graphic.triangles.is_empty()).then_some(graphic.triangles),
                    ink: Ink::Technical(style, graphic.side == Side::Front),
                })?;
            }
            for graphic in footprint.user_graphics {
                let Some(layer) = layer(graphic.layer) else { continue };
                let ink = match layer.purpose {
                    LayerPurpose::Outline => Ink::Outline,
                    LayerPurpose::Silkscreen => Ink::Technical(board::GraphicStyle::Silkscreen, front(layer)),
                    LayerPurpose::Copper => copper(layer.id),
                    _ => continue,
                };
                thumb.push(Path {
                    points: graphic.points.into_iter().map(mm).collect(),
                    closed: graphic.closed,
                    width: (graphic.stroke_nm > 0).then(|| length_mm(graphic.stroke_nm)),
                    fill: (!graphic.triangles.is_empty()).then_some(graphic.triangles),
                    ink,
                })?;
            }
            let side = if footprint.bottom { Side::Back } else { Side::Front };
            for pad in footprint.pads {
                let (land, ink) = match &pad.copper_layers {
                    Some(CopperLayers::Resolved { layers, .. }) => layers
                        .iter()
                        .find_map(|&id| Some((pad.copper_land_on(id)?, copper(id))))
                        .map_or((None, Ink::Copper(Some(side), 0)), |(land, ink)| (Some(land), ink)),
                    _ => (pad.default_copper_land(), if pad.through_hole { Ink::Through } else { Ink::Copper(Some(side), 0) }),
                };
                if let Some(land) = land {
                    thumb.push(pad_path(&land, ink)?)?;
                } else if pad.copper_layers.is_none() {
                    thumb.mark(mm(pad.center), ink)?;
                }
                if let Some(opening) = pad_opening(&pad) {
                    thumb.open(opening)?;
                }
            }
            for hole in footprint.non_plated_holes {
                thumb.open(Opening { ends: [mm(hole.center); 2], radius: length_mm(hole.diameter_nm) / 2.0, via_radius: None, plated: false })?;
            }
            for slot in footprint.mechanical_slots {
                thumb.open(Opening {
                    ends: slot.cap_centres().map(mm),
                    radius: length_mm(slot.width_nm()) / 2.0,
                    via_radius: None,
                    plated: false,
                })?;
            }
            if thumb.points == start {
                thumb.mark(mm(footprint.position), Ink::Copper(Some(side), 0))?;
            }
        }
        for via in view.vias() {
            thumb.open(Opening {
                ends: [mm(via.at); 2],
                radius: length_mm(via.drill_nm) / 2.0,
                via_radius: Some(length_mm(via.diameter_nm) / 2.0),
                plated: true,
            })?;
        }
        thumb.bounds.is_finite().then_some(thumb)
    }

    /// Fit the prepared geometry within the available card, preserving its aspect and board palette.
    pub(super) fn paint(&self, painter: &Painter, rect: Rect, _appearance: pcbcraft_chrome::paper::Appearance) {
        let t = Tokens::get();
        let target = rect.shrink(t.space_8);
        if !target.is_positive() {
            return;
        }
        let bounds = self.bounds.expand(0.5);
        let scale = (target.width() / bounds.width()).min(target.height() / bounds.height());
        let screen = |at: Pos2| target.center() + scale * (at - bounds.center());
        let painter = painter.with_clip_rect(painter.clip_rect().intersect(rect));
        painter.rect_filled(rect, 0, pcbcraft_chrome::canvas_scheme::active().background);
        for path in &self.paths {
            path.paint(&painter, scale, screen);
        }
        for &(center, ink) in &self.markers {
            painter.circle_filled(screen(center), 1.4, ink.color());
        }
        for opening in &self.openings {
            opening.paint(&painter, scale, screen);
        }
    }

    /// Account for tessellated output and stroke vertices before retaining a projected path.
    fn push(&mut self, path: Path) -> Option<()> {
        if !path.points.is_empty() {
            self.include(path.bounds(), path.points.len() + path.fill.as_ref().map_or(0, |faces| 3 * faces.len()))?;
            self.paths.push(path);
        }
        Some(())
    }

    /// Account for a projected hole or slot including its bounded circular contour.
    fn open(&mut self, opening: Opening) -> Option<()> {
        self.include(opening.bounds(), OPENING_POINTS)?;
        self.openings.push(opening);
        Some(())
    }

    /// Keep legacy landing points and placements that have no projected artwork recognizable.
    fn mark(&mut self, center: Pos2, ink: Ink) -> Option<()> {
        self.include(Rect::from_pos(center), 1)?;
        self.markers.push((center, ink));
        Some(())
    }

    /// Accumulate framed geometry only while the thumbnail stays within its work budget.
    fn include(&mut self, bounds: Rect, points: usize) -> Option<()> {
        self.points += points;
        if self.points > MAX_POINTS {
            return None;
        }
        self.bounds = self.bounds.union(bounds);
        Some(())
    }
}

/// Convert one pad's saved copper land with the same contour projection as the layout canvas.
fn pad_path(land: &PadLand, ink: Ink) -> Option<Path> {
    let contour = crate::board_canvas::pad_ink(&land.shape, land.analytic_material(), land.corner_radius_nm, MM_PER_NM, mm);
    let (points, triangles) = match contour {
        board::PadContour::Mesh { points, triangles } | board::PadContour::Polygon { points, triangles: Some(triangles), .. } => {
            if triangles.is_empty() {
                return None;
            }
            (points, triangles)
        }
        contour => {
            let drawing = board::PadDrawing {
                number: String::new(),
                center: mm(land.center),
                copper: Some(land.corners.map(mm)),
                color: None,
                contour,
                drill_radius: None,
                plated_slot: None,
                through_hole: false,
                net: None,
            };
            (board::pad_contour(&drawing), Vec::new())
        }
    };
    Some(Path { points, closed: true, width: None, fill: Some(triangles), ink })
}

/// Keep the resolved plated slot or circular drilling separate from the land.
fn pad_opening(pad: &PadView) -> Option<Opening> {
    if let Some(slot) = pad.plated_slot {
        Some(Opening { ends: slot.cap_centres().map(mm), radius: length_mm(slot.width_nm()) / 2.0, via_radius: None, plated: true })
    } else {
        Some(Opening { ends: [mm(pad.center); 2], radius: length_mm(pad.drill_nm?) / 2.0, via_radius: None, plated: true })
    }
}

/// Sample the engine's exact circular geometry at card scale, retaining the saved endpoints.
fn arc_points(arc: &ArcTrack) -> Option<Vec<Pos2>> {
    let geometry = ArcGeometry::from_track(arc).ok()?;
    let segments = (geometry.sweep() * 8.0).ceil() as usize;
    let delta = if geometry.direction() == Direction::Clockwise { geometry.sweep() } else { -geometry.sweep() };
    Some(
        std::iter::once(mm(arc.start))
            .chain((1..segments).map(|i| {
                let (x, y) = geometry.point_at_angle(geometry.start_angle() + delta * i as f64 / segments as f64);
                pos2(x as f32 * MM_PER_NM, y as f32 * MM_PER_NM)
            }))
            .chain(std::iter::once(mm(arc.end)))
            .collect(),
    )
}

/// Convert board lengths to the thumbnail's working unit.
fn length_mm(nm: i64) -> f32 {
    nm as f32 * MM_PER_NM
}

/// Project the native downward-Y board point in millimetres.
fn mm(point: Point) -> Pos2 {
    pos2(length_mm(point.x_nm), length_mm(point.y_nm))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::Session;
    use serde_json::json;

    /// A blank initialized board leaves room for a schematic. A track gives the preview its
    /// full physical bounds, and both the copper and background respect the parent's clip.
    #[test]
    fn track_preview_is_fitted_and_clipped() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let original = session.snapshot().unwrap();
        let board = original.boards().next().unwrap();
        assert!(!has_content(board));
        assert!(Thumbnail::new(board).is_none());
        let layer = board.setup().unwrap().copper_stack().next().unwrap().layer;
        session
            .apply(
                pcbcraft_engine::ADD_TRACKS,
                &json!({
                    "board":board.target.board,"layer":layer,"width_nm":500_000,
                    "points":[{"x_nm":10_000_000,"y_nm":20_000_000},{"x_nm":18_000_000,"y_nm":20_000_000}],
                    "expected_revision":session.revision()
                }),
            )
            .unwrap();
        let project = session.snapshot().unwrap();
        let preview = Thumbnail::new(project.boards().next().unwrap()).unwrap();
        assert_eq!(preview.bounds, Rect::from_min_max(pos2(9.75, 19.75), pos2(18.25, 20.25)));

        let screen = Rect::from_min_max(Pos2::ZERO, pos2(320., 240.));
        let card = Rect::from_min_max(pos2(40., 50.), pos2(240., 150.));
        let parent_clip = Rect::from_min_max(pos2(60., 40.), pos2(260., 160.));
        let context = egui::Context::default();
        let mut output = context.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            preview.paint(&ui.painter().with_clip_rect(parent_clip), card, Default::default());
        });
        // This test inspects shapes without a renderer to consume its texture updates.
        output.textures_delta.clear();
        let clipped: Vec<_> = output.shapes.iter().filter(|shape| shape.clip_rect == card.intersect(parent_clip)).collect();
        assert_eq!(clipped.len(), 4);
        assert!(matches!(&clipped[0].shape, Shape::Rect(background) if background.rect == card));
        let Shape::LineSegment { points: ends, stroke } = &clipped[1].shape else { panic!("expected projected track") };
        assert!(stroke.width > 0.7);
        assert!(ends[0].x < card.center().x && ends[1].x > card.center().x);
        assert_eq!(ends[0].y, card.center().y);
        assert_eq!(ends[1].y, card.center().y);
    }

    /// Pad drills and plated slots take the scheme's plated hole colour, as on the board canvas;
    /// mounting holes and mechanical slots take its non-plated one.
    #[test]
    fn plated_and_non_plated_openings_take_their_own_hole_colours() {
        let mut scheme = pcbcraft_chrome::canvas_scheme::classic().clone();
        scheme.plated_hole = Color32::from_rgb(0x10, 0x20, 0x30);
        scheme.non_plated_hole = Color32::from_rgb(0x40, 0x50, 0x60);
        pcbcraft_chrome::canvas_scheme::apply(Some(&scheme));
        let fills = |plated: bool, ends: [Pos2; 2]| {
            let context = egui::Context::default();
            let mut output = context.run_ui(egui::RawInput::default(), |ui| {
                Opening { ends, radius: 1.0, via_radius: None, plated }.paint(ui.painter(), 10.0, |point| point);
            });
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Circle(circle) => Some(circle.fill),
                    Shape::Path(path) => Some(path.fill),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        for ends in [[pos2(50., 50.); 2], [pos2(50., 50.), pos2(90., 50.)]] {
            assert!(fills(true, ends).contains(&scheme.plated_hole), "plated {ends:?}");
            assert!(fills(false, ends).contains(&scheme.non_plated_hole), "non-plated {ends:?}");
            assert!(!fills(true, ends).contains(&scheme.non_plated_hole));
        }
        pcbcraft_chrome::canvas_scheme::apply(None);
    }
}
