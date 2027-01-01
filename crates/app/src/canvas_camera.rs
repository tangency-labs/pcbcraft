use std::ops::RangeInclusive;

use egui::{Event, Modifiers, MouseWheelUnit, PointerButton, Pos2, Rect, Response, Vec2, pos2, vec2};
use pcbcraft_chrome::{grid, theme};
use pcbcraft_engine::{
    Project,
    schematic::{GRID_NM, MAX_CENTER_NM, MAX_PIN_OFFSET_NM, Point},
    selection::Selection,
};

use crate::preferences::{Navigation, ScrollAction, ZoomAround};
use crate::schematic_canvas::grid_bounds;

const MIN_ZOOM: f32 = 0.005;
/// The farthest a corner of a picture's region may lie from the origin along either axis. Nothing
/// on a sheet or a board reaches farther, and the camera keeps its precision up to there.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const REGION_LIMIT_NM: i64 = MAX_CENTER_NM + MAX_PIN_OFFSET_NM;
/// The smallest zoom of a picture, which shows all that was asked for however small the image is.
#[cfg(not(target_arch = "wasm32"))]
const PICTURE_MIN_ZOOM: f32 = f32::MIN_POSITIVE;
/// One manual navigation range for project and definition editors.
pub(super) const MAX_ZOOM: f32 = 1024.0;
/// Whole-board automatic framing retains its useful overview scale.
const BOARD_FIT_MAX_ZOOM: f32 = 8.0;
/// Closest zoom Zoom to selection reaches, so one small or point-like object stays in context.
const SELECTION_MAX_ZOOM: f32 = 8.0;
/// Scale change of one Zoom in or Zoom out step.
pub(crate) const ZOOM_STEP: f32 = 1.25;
/// Start empty boards at 32 logical points/mm so ordinary copper widths are visible.
const INITIAL_BOARD_ZOOM: f32 = 4.0;
/// A wheel notch settles within this interval; live pinch gestures remain immediate.
const WHEEL_ZOOM_SECONDS: f32 = 0.14;
/// How much a point of vertical middle-button drag zooms when that drag is set to zoom.
const MIDDLE_DRAG_ZOOM_PER_POINT: f32 = 0.01;

/// Get the active button's first release position in canvas coordinates. Later motion
/// in the same frame must not change where an already-held gesture ends.
pub(super) fn pointer_release(response: &Response, button: PointerButton) -> Option<Pos2> {
    pointer_release_with_modifiers(response, button).map(|(position, _)| position)
}

/// Capture the active button's first release and the modifiers carried by that event.
pub(super) fn pointer_release_with_modifiers(response: &Response, button: PointerButton) -> Option<(Pos2, Modifiers)> {
    let (position, modifiers) = response.ctx.input(|input| {
        if !input.pointer.button_released(button) {
            return None;
        }
        input.events.iter().find_map(|event| match event {
            Event::PointerButton { pos, button: released, pressed: false, modifiers } if *released == button => Some((*pos, *modifiers)),
            _ => None,
        })
    })?;
    Some((response.ctx.layer_transform_from_global(response.layer_id).map_or(position, |transform| transform * position), modifiers))
}

/// Transient wheel motion belongs to one camera and is never saved in an arrangement.
#[derive(Clone, Debug)]
struct WheelZoom {
    from: f32,
    target: f32,
    elapsed: f32,
    anchor: Vec2,
    navigation: Navigation,
}

/// Persistent navigation excludes viewport geometry and pending input.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CameraState {
    zoom: f32,
    center_nm: [f64; 2],
    snap_nm: i64,
    /// Absent in arrangements saved before snapping could be turned off, and omitted while on,
    /// so an arrangement with snapping on keeps its earlier bytes.
    #[serde(default = "snap_on", skip_serializing_if = "is_on")]
    snap_enabled: bool,
    /// A PCB opened from disk can still be waiting for its first canvas.
    #[serde(default, skip_serializing_if = "is_off")]
    initial_fit: bool,
}

/// Whether an optional flag can be omitted from an arrangement.
fn is_off(enabled: &bool) -> bool {
    !enabled
}

/// Snapping is on unless a view turned it off.
fn snap_on() -> bool {
    true
}

/// Whether a saved snap setting is the default, which arrangements leave out.
fn is_on(enabled: &bool) -> bool {
    *enabled
}

impl CameraState {
    /// Take a live camera's spacing and snapping, so a retained view restores the latest choice.
    pub(super) fn keep_grid(&mut self, camera: &Camera) {
        self.snap_nm = camera.snap_nm;
        self.snap_enabled = camera.snap_enabled;
    }

    /// Validate navigation against the shared editor range before restoring it.
    pub(super) fn valid(&self) -> bool {
        (MIN_ZOOM..=MAX_ZOOM).contains(&self.zoom)
            && grid::SPACING_RANGE_NM.contains(&self.snap_nm)
            && self.center_nm.iter().all(|n| n.is_finite() && n.abs() <= (MAX_CENTER_NM + MAX_PIN_OFFSET_NM) as f64 + 1.0)
    }
}

/// Initial framing survives a copy before first paint. Explicit Fit applies to the current view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FitRequest {
    Initial,
    Explicit,
    /// For a picture, which shows the whole board however small the image is.
    #[cfg(not(target_arch = "wasm32"))]
    Picture,
}

impl FitRequest {
    /// The smallest zoom this fit may choose.
    fn min_zoom(self) -> f32 {
        match self {
            Self::Initial | Self::Explicit => MIN_ZOOM,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Picture => PICTURE_MIN_ZOOM,
        }
    }
}

/// Screen-space clearance required so a framed target's highlight stroke and optional marker stay
/// completely inside the uncovered canvas rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameClearance {
    /// Half-width in points of the outer highlight stroke drawn around the target bounds.
    pub(crate) edge_pad: f32,
    /// Optional model-space marker point and its outer screen-space radius in points.
    pub(crate) marker: Option<(Point, f32)>,
}

#[derive(Clone, Copy, Debug)]
enum CenterRequest {
    NextLayout(Point),
    GeometryChange(Point),
    /// Frame these opposite model-space corners once the canvas has settled its geometry.
    Frame {
        corners: [Point; 2],
        token: u64,
        /// Remaining `set_uncovered` layout passes to skip before attempting to frame, so any
        /// post-selection panel resize (opening/expanding Pour Inspector, adding or resizing
        /// details/cues, or repositioning DRC) enters `covered` before framing settles or reports
        /// a narrow pane.
        wait_layouts: u8,
        /// When set, verify that the achievable projected bounds (including highlight and marker
        /// clearance) fit inside the actual uncovered rectangle before consuming the request.
        clearance: Option<FrameClearance>,
        /// True once a post-layout framing attempt could not fit the target inside `uncovered`.
        cannot_fit: bool,
    },
}

/// Viewport and snapping state in egui points. Navigation and the snap grid stay outside the
/// project and its undo history. Clones retain pending navigation and host geometry; independent
/// views are seeded with `fork_navigation` instead.
#[derive(Clone, Debug)]
pub(crate) struct Camera {
    zoom: f32,
    wheel_zoom: Option<WheelZoom>,
    navigation_frame: Option<(egui::ViewportId, u64)>,
    schematic_rect: Option<Rect>,
    /// Last painted canvas of any kind: schematic, board, definition, or fabrication.
    painted_rect: Option<Rect>,
    #[cfg(feature = "performance-harness")]
    pub(super) performance_rect: Option<Rect>,
    offset: Vec2,
    fit_requested: Option<FitRequest>,
    /// Deferred centering uses this canvas's own panel geometry.
    center_requested: Option<CenterRequest>,
    /// Monotonic token distinguishing ownership of deferred frame requests.
    next_frame_token: u64,
    /// Usable canvas rectangle relative to its center, clear of floating cards.
    uncovered: Option<Rect>,
    /// Spacing of the points the pointer snaps to, in nanometres. It never changes the scale:
    /// drawing is always in [`GRID_NM`] units, so a new spacing leaves everything where it is.
    snap_nm: i64,
    /// Whether placement and drags snap to the grid. Off places at the pointer's exact position
    /// and keeps the spacing for when snapping is turned on again; contacts such as pins and pads
    /// still attract. Like the spacing it is view state, never project data or history.
    snap_enabled: bool,
    /// View the board from below: model X is drawn right-to-left. Only board views set this; it
    /// changes presentation and picking, never the model, and is not saved with the arrangement.
    mirrored: bool,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            wheel_zoom: None,
            navigation_frame: None,
            schematic_rect: None,
            painted_rect: None,
            #[cfg(feature = "performance-harness")]
            performance_rect: None,
            offset: Vec2::ZERO,
            fit_requested: None,
            center_requested: None,
            next_frame_token: 0,
            uncovered: None,
            snap_nm: grid::SCHEMATIC_SPACING_DEFAULT_NM,
            snap_enabled: true,
            mirrored: false,
        }
    }
}

impl Camera {
    /// Fresh PCB navigation uses a closer physical scale than the schematic. Restored camera
    /// state and deliberate navigation keep their own scale; this is not a minimum zoom.
    pub(super) fn board() -> Self {
        Self { zoom: INITIAL_BOARD_ZOOM, snap_nm: grid::BOARD_SPACING_DEFAULT_NM, ..Self::default() }
    }

    /// Last painted schematic bounds, for prioritizing hovered-object shortcuts before layout.
    /// This disposable rectangle never enters saved camera state or document identity.
    pub(crate) fn schematic_rect(&self) -> Option<Rect> {
        self.schematic_rect
    }

    /// Last painted canvas bounds for any workspace, which `screen` maps model points into.
    /// Like `schematic_rect`, this disposable rectangle is never saved.
    pub(crate) fn painted_rect(&self) -> Option<Rect> {
        self.painted_rect
    }

    /// Current display zoom and screen-space pan offset (transient presentation only).
    pub(crate) fn view_transform(&self) -> (f32, Vec2) {
        (self.zoom, self.offset)
    }

    /// Whether a deferred [`Self::request_frame`] is still waiting for usable canvas geometry.
    pub(crate) fn has_pending_frame(&self) -> bool {
        matches!(self.center_requested, Some(CenterRequest::Frame { .. }))
    }

    /// Monotonic ownership token of the active deferred frame request, if any.
    pub(crate) fn pending_frame_token(&self) -> Option<u64> {
        match self.center_requested {
            Some(CenterRequest::Frame { token, .. }) => Some(token),
            _ => None,
        }
    }

    /// Whether the active deferred frame failed to fit in the current uncovered canvas rectangle
    /// (and is waiting for more usable canvas space rather than initial panel layout).
    pub(crate) fn pending_frame_cannot_fit(&self) -> bool {
        matches!(self.center_requested, Some(CenterRequest::Frame { cannot_fit: true, .. }))
    }

    /// Cancel a pending deferred [`Self::request_frame`] without disturbing fit or other
    /// centering requests.
    pub(crate) fn cancel_pending_frame(&mut self) {
        if matches!(self.center_requested, Some(CenterRequest::Frame { .. })) {
            self.center_requested = None;
        }
    }

    /// Cancel the pending deferred frame only if it still matches `token`, leaving any newer
    /// camera request from another caller untouched.
    pub(crate) fn cancel_pending_frame_if(&mut self, token: u64) -> bool {
        if matches!(self.center_requested, Some(CenterRequest::Frame { token: active, .. }) if active == token) {
            self.center_requested = None;
            true
        } else {
            false
        }
    }

    /// Whether the next paint still needs to apply a Fit or a deferred center request.
    pub(super) fn navigation_pending(&self) -> bool {
        self.fit_requested.is_some() || self.center_requested.is_some()
    }

    /// Capture world-space navigation and any first-open framing independently of pane size.
    pub(super) fn saved_state(&self) -> CameraState {
        let scale = f64::from(self.unit_step()) / GRID_NM as f64;
        // The runtime offset is f32; rounding at the navigation boundary must not invalidate
        // an otherwise valid snapshot when converted back to nanometres.
        let limit = (MAX_CENTER_NM + MAX_PIN_OFFSET_NM) as f64;
        let mut center_nm = [self.offset.x, self.offset.y].map(|offset| (-f64::from(offset) / scale).clamp(-limit, limit));
        center_nm[0] *= self.sign() as f64;
        CameraState {
            zoom: self.zoom,
            center_nm,
            snap_nm: self.snap_nm,
            snap_enabled: self.snap_enabled,
            initial_fit: self.fit_requested == Some(FitRequest::Initial),
        }
    }

    /// Restore validated navigation with fresh host geometry, including any first-open framing.
    pub(super) fn from_state(state: &CameraState) -> Self {
        let mut camera = Self {
            zoom: state.zoom,
            snap_nm: state.snap_nm,
            snap_enabled: state.snap_enabled,
            fit_requested: state.initial_fit.then_some(FitRequest::Initial),
            ..Self::default()
        };
        let scale = f64::from(camera.unit_step()) / GRID_NM as f64;
        camera.offset = vec2((-state.center_nm[0] * scale) as f32, (-state.center_nm[1] * scale) as f32);
        camera
    }

    /// Seed another view from the currently displayed transform and grid, leaving its host
    /// geometry unset. Splitting cancels wheel motion, explicit Fit and centering. If the
    /// document has yet to be framed, each copy fits to its own canvas on first paint.
    pub(crate) fn fork_navigation(&mut self) -> Self {
        self.cancel_zoom();
        self.fit_requested = self.fit_requested.filter(|fit| *fit == FitRequest::Initial);
        self.center_requested = None;
        Self {
            fit_requested: self.fit_requested,
            zoom: self.zoom,
            offset: self.offset,
            snap_nm: self.snap_nm,
            snap_enabled: self.snap_enabled,
            mirrored: self.mirrored,
            ..Self::default()
        }
    }

    /// Take navigation forked from another view into this existing view, keeping this view's own
    /// snapping; a new view takes the forked camera whole instead.
    pub(crate) fn adopt_navigation(&mut self, forked: Self) {
        *self = Self { snap_enabled: self.snap_enabled, ..forked };
    }

    /// Whether this view shows the board from below.
    pub(crate) fn mirrored(&self) -> bool {
        self.mirrored
    }

    /// Convert a counterclockwise on-screen rotation in degrees into model rotation, normalized
    /// to 0..360. Reflection reverses the model angle so user controls keep their visible direction.
    pub(crate) fn model_rotation(&self, degrees: u16) -> u16 {
        let degrees = degrees % 360;
        if self.mirrored { (360 - degrees) % 360 } else { degrees }
    }

    /// Show the board from below or above, keeping the same model point at the center of the
    /// uncovered canvas and the zoom unchanged. Only presentation and picking change.
    pub(crate) fn set_mirrored(&mut self, mirrored: bool) {
        if self.mirrored != mirrored {
            self.cancel_zoom();
            self.mirrored = mirrored;
            self.offset.x = 2.0 * self.uncovered_center().x - self.offset.x;
        }
    }

    /// -1 when model X is drawn right-to-left, otherwise 1.
    fn sign(&self) -> f32 {
        if self.mirrored { -1.0 } else { 1.0 }
    }

    /// The snap spacing in nanometres.
    pub(crate) fn snap_nm(&self) -> i64 {
        self.snap_nm
    }

    /// Snap to points `spacing_nm` apart from now on. Values outside [`grid::SPACING_RANGE_NM`]
    /// are ignored and return false; nothing moves, and the zoom and pan stay as they are.
    pub(crate) fn set_snap_nm(&mut self, spacing_nm: i64) -> bool {
        let valid = grid::SPACING_RANGE_NM.contains(&spacing_nm);
        if valid {
            self.snap_nm = spacing_nm;
        }
        valid
    }

    /// Whether placement and drags snap to the grid.
    pub(crate) fn snap_enabled(&self) -> bool {
        self.snap_enabled
    }

    /// Turn grid snapping on or off. Nothing moves and the spacing stays as it is.
    pub(crate) fn set_snap_enabled(&mut self, enabled: bool) {
        self.snap_enabled = enabled;
    }

    /// Take another camera's spacing and snapping, which survive rebuilding a view.
    pub(crate) fn keep_grid(&mut self, from: &Self) {
        self.snap_nm = from.snap_nm;
        self.snap_enabled = from.snap_enabled;
    }

    /// The on-screen distance between snap points, before the grid thins its dots out.
    pub(crate) fn snap_step(&self) -> f32 {
        (f64::from(self.unit_step()) * self.snap_nm as f64 / GRID_NM as f64) as f32
    }

    /// Reveal the selected symbols and wire paths, and the exact `pins` positions, if they extend
    /// outside the usable canvas. Zoom remains unchanged; oversized groups are centered even
    /// when they cannot fully fit. Empty selections, stale IDs and unavailable host geometry do
    /// not move the camera.
    pub(crate) fn reveal_selection(&mut self, project: &Project, selection: &Selection, pins: &[Point]) {
        let bounds =
            pins.iter().fold(self.selection_bounds(project, selection), |bounds, &pin| bounds.union(Rect::from_pos(self.screen(pin, Rect::ZERO))));
        self.reveal_bounds(bounds);
    }

    /// Zoom and pan so the selected board objects fill the usable canvas, including track and
    /// graphic widths and via lands. Returns false and leaves the camera alone when nothing
    /// selected is on this board or the canvas has no geometry yet.
    pub(crate) fn zoom_to_board_selection(
        &mut self,
        board: pcbcraft_engine::board::view::BoardView<'_>,
        selection: &pcbcraft_engine::board::clipboard::BoardSelection,
    ) -> bool {
        self.frame_bounds(self.board_selection_bounds(board, selection))
    }

    /// Canvas-relative bounds of the selected board objects at the current zoom, including
    /// track and graphic widths, via lands and circular arc copper. Nothing when no selected object is on this board.
    pub(crate) fn board_selection_bounds(
        &self,
        board: pcbcraft_engine::board::view::BoardView<'_>,
        selection: &pcbcraft_engine::board::clipboard::BoardSelection,
    ) -> Rect {
        // Only the selected placements are resolved and only selected drawings are copied.
        let footprints = board.footprints_for_ids(&selection.footprints).flat_map(board_extent);
        let tracks = board
            .tracks()
            .iter()
            .filter(|track| selection.tracks.contains(&track.id))
            .flat_map(|track| [track.start, track.end].into_iter().flat_map(|end| extents(end, (track.width_nm + 1) / 2)));
        let vias = board.vias().iter().filter(|via| selection.vias.contains(&via.id)).flat_map(|via| extents(via.at, (via.diameter_nm + 1) / 2));
        let zones = board.zones().iter().filter(|zone| selection.zones.contains(&zone.id)).flat_map(|zone| zone.points.iter().copied());
        let drawings = board.drawings_for_ids(&selection.drawings).into_iter().flat_map(|drawing| {
            let half = (drawing.stroke_nm.unwrap_or(0) + 1) / 2;
            drawing_extent(board.resolved_drawing(&drawing).into_owned()).flat_map(move |point| extents(point, half))
        });
        // Selected circular arcs contribute their swept copper bounds.
        let arcs = board.arc_tracks().iter().filter(|arc| selection.arcs.contains(&arc.id)).flat_map(|arc| {
            let bounds = pcbcraft_engine::board::arc::geometry::ArcGeometry::from_track(arc).ok().map(|geometry| geometry.bounds());
            bounds.into_iter().flat_map(|[left, top, right, bottom]| {
                [Point { x_nm: left.floor() as i64, y_nm: top.floor() as i64 }, Point { x_nm: right.ceil() as i64, y_nm: bottom.ceil() as i64 }]
            })
        });
        footprints
            .chain(tracks)
            .chain(vias)
            .chain(arcs)
            .chain(zones)
            .chain(drawings)
            .fold(Rect::NOTHING, |bounds, point| bounds.union(Rect::from_pos(self.screen(point, Rect::ZERO))))
    }

    /// Canvas-relative bounds for a DRC finding's reported item addresses at the current zoom.
    /// Individual pads (`owner:pad`) and 1-based mechanical openings (`owner:slot:N`, `owner:hole:N`,
    /// `owner:np_slot:N`, `owner:npth:N[:diameter]`) frame only the referenced sub-feature, falling
    /// back to the whole footprint only when the sub-feature does not exist on `owner`. Bare
    /// footprint IDs frame the whole footprint, and arc-track UUIDs contribute their copper extent
    /// for framing without entering editable selection. Unknown or malformed addresses are ignored.
    pub(crate) fn board_finding_bounds(&self, board: pcbcraft_engine::board::view::BoardView<'_>, items: &[String]) -> Rect {
        use std::collections::{BTreeMap, BTreeSet};
        use uuid::Uuid;

        let mut owner_ids = BTreeSet::new();
        let mut owner_targets: BTreeMap<&str, Vec<Option<&str>>> = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for item in items {
            let (owner, suffix) = match item.split_once(':') {
                Some((owner, suffix)) => (owner, Some(suffix)),
                None => (item.as_str(), None),
            };
            if board.footprint_locked(owner).is_some() {
                owner_ids.insert(owner.to_owned());
                owner_targets.entry(owner).or_default().push(suffix);
            } else if let Ok(id) = Uuid::parse_str(item) {
                ids.insert(id);
            }
        }
        let mut bounds = Rect::NOTHING;
        let mut include = |point: Point| bounds = bounds.union(Rect::from_pos(self.screen(point, Rect::ZERO)));
        if !owner_ids.is_empty() {
            for footprint in board.footprints_for_ids(&owner_ids) {
                for suffix in owner_targets.get(footprint.id.as_str()).into_iter().flatten() {
                    extend_footprint_target_points(&footprint, *suffix, &mut include);
                }
            }
        }
        if !ids.is_empty() {
            for track in board.tracks().iter().filter(|track| ids.contains(&track.id)) {
                let half = (track.width_nm + 1) / 2;
                for end in [track.start, track.end] {
                    for point in extents(end, half) {
                        include(point);
                    }
                }
            }
            for arc in board.arc_tracks().iter().filter(|arc| ids.contains(&arc.id)) {
                extend_arc_track_points(arc, &mut include);
            }
            for via in board.vias().iter().filter(|via| ids.contains(&via.id)) {
                for point in extents(via.at, (via.diameter_nm + 1) / 2) {
                    include(point);
                }
            }
            for zone in board.zones().iter().filter(|zone| ids.contains(&zone.id)) {
                for &point in &zone.points {
                    include(point);
                }
            }
            for drawing in board.drawings_for_ids(&ids) {
                let half = (drawing.stroke_nm.unwrap_or(0) + 1) / 2;
                for point in drawing_extent(board.resolved_drawing(&drawing).into_owned()) {
                    for corner in extents(point, half) {
                        include(corner);
                    }
                }
            }
        }
        bounds
    }

    /// Zoom in (positive steps) or out (negative steps) about the middle of the usable canvas,
    /// within the shared editor range. Cancels pending Fit and centering, as other explicit
    /// navigation does.
    pub(crate) fn zoom_step(&mut self, steps: i32) {
        self.cancel_zoom();
        self.center_requested = None;
        self.fit_requested = None;
        self.zoom_at(self.zoom * ZOOM_STEP.powi(steps), self.uncovered_center());
    }

    /// Apply a navigation bar step or Fit. Zoom to selection depends on the caller's selection,
    /// so it leaves the camera alone here.
    pub(crate) fn navigate_bar(&mut self, command: pcbcraft_chrome::canvas_navigation::Command) {
        use pcbcraft_chrome::canvas_navigation::Command;
        match command {
            Command::ZoomIn => self.zoom_step(1),
            Command::ZoomOut => self.zoom_step(-1),
            Command::Fit => self.request_fit(),
            Command::ZoomToSelection => {}
        }
    }

    /// Canvas-relative bounds of the selected symbols, wire paths, named-net anchors, no-connect
    /// markers, text notes, drawings, buses, bus entries, sheet symbol outlines, hierarchical label
    /// anchors and sheet pin anchors at the current zoom. Nothing for an empty selection or stale IDs.
    /// Label names need a painter to measure, so callers that frame them add those bounds.
    pub(crate) fn selection_bounds(&self, project: &Project, selection: &Selection) -> Rect {
        let mut bounds = Rect::NOTHING;
        let rect = Rect::from_center_size(Pos2::ZERO, Vec2::ZERO);
        for symbol in project.symbols().iter().filter(|symbol| selection.symbols.contains(&symbol.id())) {
            let center = self.screen(symbol.position, rect).to_vec2();
            let extent = grid_bounds(symbol.unit_definition(), symbol.turns(), symbol.is_mirrored());
            let step = self.unit_step();
            bounds = bounds.union(
                Rect::from_min_max(pos2(extent.min.x * step, extent.min.y * step), pos2(extent.max.x * step, extent.max.y * step)).translate(center),
            );
        }
        for point in project.wires().iter().filter(|wire| selection.wires.contains(&wire.id())).flat_map(|wire| project.wire_path(wire)) {
            bounds = bounds.union(Rect::from_pos(self.screen(point, rect)));
        }
        for (_, at) in project.no_connect_appearances().filter(|(target, _)| selection.no_connects.contains(target)) {
            let radius = crate::no_connect::radius(self.unit_step());
            bounds = bounds.union(Rect::from_center_size(self.screen(at, rect), Vec2::splat(2. * radius)));
        }
        for label in project.net_labels().iter().filter(|label| selection.net_labels.contains(&label.object_id())) {
            bounds = bounds.union(Rect::from_pos(self.screen(label.at, rect)));
        }
        for [min, max] in project
            .texts()
            .iter()
            .filter(|text| selection.texts.contains(&text.object_id()))
            .map(|text| crate::sheet_text::extent(&text.resolved(project)))
        {
            bounds = bounds.union(Rect::from_two_pos(self.screen(min, rect), self.screen(max, rect)));
        }
        for [min, max] in
            project.graphics().iter().filter(|graphic| selection.graphics.contains(&graphic.object_id())).map(|graphic| graphic.extent())
        {
            bounds = bounds.union(Rect::from_two_pos(self.screen(min, rect), self.screen(max, rect)));
        }
        let buses = project.buses().iter().filter(|bus| selection.buses.contains(&bus.object_id())).flat_map(|bus| bus.points.iter().copied());
        let entries = project
            .bus_entries()
            .iter()
            .filter(|entry| selection.bus_entries.contains(&entry.object_id()))
            .flat_map(|entry| [entry.at, entry.wire_end()]);
        for point in buses.chain(entries) {
            bounds = bounds.union(Rect::from_pos(self.screen(point, rect)));
        }
        for block in project.sheet_symbols().iter().filter(|block| selection.sheets.contains(&format!("sheet-symbol-{}", block.id))) {
            let size = project.sheet_symbol_size(block);
            let corner =
                pcbcraft_engine::schematic::Point { x_nm: block.at.x_nm.saturating_add(size.x_nm), y_nm: block.at.y_nm.saturating_add(size.y_nm) };
            bounds = bounds.union(Rect::from_two_pos(self.screen(block.at, rect), self.screen(corner, rect)));
        }
        for label in project.hierarchical_labels().iter().filter(|label| selection.hierarchical_labels.contains(&format!("label-{}", label.id))) {
            bounds = bounds.union(Rect::from_pos(self.screen(label.at, rect)));
        }
        if !selection.sheet_pins.is_empty() {
            for pin in project.sheet_symbols().iter().flat_map(|block| project.sheet_pins(block)) {
                if selection.sheet_pins.contains(&format!("label-{}", pin.label.id)) {
                    bounds = bounds.union(Rect::from_pos(self.screen(pin.at, rect)));
                }
            }
        }
        bounds
    }

    /// Zoom and pan so already projected bounds fill the usable canvas inside the Fit margin,
    /// never closer than [`SELECTION_MAX_ZOOM`]. Returns false, leaving the camera alone, for
    /// empty bounds or before the canvas has supplied its geometry. Cancels pending Fit and
    /// centering, as other explicit navigation does.
    pub(crate) fn frame_bounds(&mut self, bounds: Rect) -> bool {
        let Some(uncovered) = self.uncovered.filter(|rect| rect.is_positive() && bounds.is_finite()) else {
            return false;
        };
        self.cancel_zoom();
        self.center_requested = None;
        self.fit_requested = None;
        let available = (uncovered.size() - Vec2::splat(2.0 * theme::SCHEMATIC_FIT_MARGIN)).max(Vec2::splat(1.0));
        // A point-like selection has no extent, so the ratio is infinite and the limit applies.
        let zoom = (self.zoom * (available.x / bounds.width()).min(available.y / bounds.height())).clamp(MIN_ZOOM, SELECTION_MAX_ZOOM);
        let center = (bounds.center().to_vec2() - self.offset) / self.zoom;
        self.zoom = zoom;
        self.offset = uncovered.center().to_vec2() - center * zoom;
        true
    }

    /// Screen-space patch and painted (highlight + optional marker) rectangles relative to
    /// `offset = Vec2::ZERO` at `zoom`.
    fn painted_extent_at(&self, corners: [Point; 2], zoom: f32, clearance: FrameClearance) -> Option<(Rect, Rect)> {
        let scale = (theme::SCHEMATIC_GRID_SPACING * zoom) / GRID_NM as f32;
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        let sign = self.sign();
        let a = pos2(sign * corners[0].x_nm as f32 * scale, corners[0].y_nm as f32 * scale);
        let b = pos2(sign * corners[1].x_nm as f32 * scale, corners[1].y_nm as f32 * scale);
        let patch = Rect::from_two_pos(a, b);
        let edge_pad = clearance.edge_pad.max(0.0);
        let mut painted = patch.expand(edge_pad);
        if let Some((marker, radius)) = clearance.marker {
            let at = pos2(sign * marker.x_nm as f32 * scale, marker.y_nm as f32 * scale);
            painted = painted.union(Rect::from_center_size(at, Vec2::splat(2.0 * radius.max(0.0))));
        }
        (patch.is_finite() && painted.is_finite()).then_some((patch, painted))
    }

    /// Zoom and pan so `corners` together with `clearance` (highlight stroke and optional marker)
    /// fit strictly inside the actual uncovered canvas rectangle without touching covering cards.
    /// Returns `false`, leaving the camera unchanged, when the uncovered rectangle is missing,
    /// non-positive, or too small to contain the projected bounds and clearance even at
    /// [`MIN_ZOOM`].
    pub(crate) fn frame_model_bounds_fitting(&mut self, corners: [Point; 2], clearance: FrameClearance) -> bool {
        // Require a small strict separation from card edges so float rounding and inclusive
        // rectangle intersection checks never clip copper or marker pixels under a card.
        const CARD_GAP: f32 = 0.5;
        let Some(uncovered) = self.uncovered.filter(|rect| rect.is_positive()) else {
            return false;
        };
        let safe = uncovered.shrink(CARD_GAP);
        if !safe.is_positive() {
            return false;
        }
        let scale_unit = theme::SCHEMATIC_GRID_SPACING / GRID_NM as f32;
        let width_unit = (corners[1].x_nm as f64 - corners[0].x_nm as f64).abs() as f32 * scale_unit;
        let height_unit = (corners[1].y_nm as f64 - corners[0].y_nm as f64).abs() as f32 * scale_unit;
        if !width_unit.is_finite() || !height_unit.is_finite() {
            return false;
        }
        let available = (uncovered.size() - Vec2::splat(2.0 * theme::SCHEMATIC_FIT_MARGIN)).max(Vec2::splat(1.0));
        let mut zoom = (available.x / width_unit).min(available.y / height_unit).clamp(MIN_ZOOM, SELECTION_MAX_ZOOM);

        let fits = |rect: Rect| rect.width() <= safe.width() && rect.height() <= safe.height();
        let Some((mut patch, mut painted)) = self.painted_extent_at(corners, zoom, clearance) else {
            return false;
        };
        if !fits(painted) {
            let Some((min_patch, min_painted)) = self.painted_extent_at(corners, MIN_ZOOM, clearance).filter(|(_, rect)| fits(*rect)) else {
                return false;
            };
            let max_pad = clearance.edge_pad.max(0.0).max(clearance.marker.map_or(0.0, |(_, r)| r.max(0.0)));
            let inner = safe.size() - Vec2::splat(2.0 * max_pad);
            let reduced =
                if inner.x > 0.0 && inner.y > 0.0 { (inner.x / width_unit).min(inner.y / height_unit).clamp(MIN_ZOOM, zoom) } else { MIN_ZOOM };
            if let Some((cand_patch, cand_painted)) = self.painted_extent_at(corners, reduced, clearance).filter(|(_, rect)| fits(*rect)) {
                zoom = reduced;
                patch = cand_patch;
                painted = cand_painted;
            } else {
                zoom = MIN_ZOOM;
                patch = min_patch;
                painted = min_painted;
            }
        }

        // Prefer centering the patch itself when that already keeps highlight + marker strictly
        // inside `safe`; otherwise center the combined painted extent so neither edge nor marker
        // touches a covering card.
        let patch_offset = safe.center().to_vec2() - patch.center().to_vec2();
        let offset = if safe.contains_rect(painted.translate(patch_offset)) {
            patch_offset
        } else {
            let painted_offset = safe.center().to_vec2() - painted.center().to_vec2();
            if !safe.contains_rect(painted.translate(painted_offset)) {
                return false;
            }
            painted_offset
        };

        self.cancel_zoom();
        self.center_requested = None;
        self.fit_requested = None;
        self.zoom = zoom;
        self.offset = offset;
        true
    }

    /// Whether canvas-relative bounds lie inside the usable region. False before the canvas
    /// has geometry or for non-finite bounds.
    pub(crate) fn shows(&self, bounds: Rect) -> bool {
        self.uncovered.is_some_and(|uncovered| bounds.is_finite() && uncovered.contains_rect(bounds))
    }

    /// Center already projected bounds only when they are outside the usable region. Keep a
    /// label margin where space permits; a visible selection never nudges the camera.
    pub(crate) fn reveal_bounds(&mut self, bounds: Rect) {
        if let Some(uncovered) = self.uncovered
            && uncovered.is_positive()
            && bounds.is_finite()
        {
            let margin = theme::SCHEMATIC_FIT_MARGIN.min(uncovered.width() / 4.0).min(uncovered.height() / 4.0);
            if !uncovered.shrink(margin).contains_rect(bounds) {
                self.cancel_zoom();
                self.offset += uncovered.center() - bounds.center();
                self.fit_requested = None;
            }
        }
    }

    /// Bring the nearest probed segment into the usable area if the whole net is off-screen.
    /// Point-like pads, labels and pins use degenerate segments. Preserve zoom and any view
    /// already showing part of the net.
    pub(super) fn reveal_net_segments(&mut self, segments: impl IntoIterator<Item = [Point; 2]>) {
        let Some(uncovered) = self.uncovered.filter(|rect| rect.is_positive()) else { return };
        let center = uncovered.center();
        let mut closest = None;
        for [from, to] in segments {
            let [a, b] = [from, to].map(|point| self.screen(point, Rect::ZERO));
            let direction = b - a;
            if uncovered.contains(a)
                || uncovered.contains(b)
                || (a != b && uncovered.intersects(Rect::from_two_pos(a, b)) && {
                    let unit = direction.normalized();
                    uncovered.intersects_ray(a, unit) && uncovered.intersects_ray(b, -unit)
                })
            {
                return;
            }
            let point = if a == b { a } else { a + direction * ((center - a).dot(direction) / direction.length_sq()).clamp(0., 1.) };
            let distance = point.distance_sq(center);
            if closest.is_none_or(|(_, best)| distance < best) {
                closest = Some((point, distance));
            }
        }
        if let Some((point, _)) = closest {
            self.reveal_bounds(Rect::from_pos(point));
        }
    }

    /// Bring a report anchor into view, even if this canvas has yet to supply its geometry.
    /// If a center is still pending, follow the latest anchor through geometry changes without
    /// nudging an already visible anchor when the geometry stays the same.
    pub(crate) fn reveal_report_anchor(&mut self, at: Point) {
        if self.uncovered.is_some_and(|rect| rect.is_positive()) {
            if self.center_requested.is_some() {
                self.center_requested = Some(CenterRequest::GeometryChange(at));
            }
            self.reveal_bounds(Rect::from_pos(self.screen(at, Rect::ZERO)));
        } else {
            self.request_center(at);
        }
    }

    /// Fit after the menu closes using the next canvas rectangle, superseding pending centering.
    pub(crate) fn request_fit(&mut self) {
        self.cancel_zoom();
        self.center_requested = None;
        self.fit_requested = Some(FitRequest::Explicit);
    }

    /// Fit the whole board into a picture, at any scale that takes.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn request_picture_fit(&mut self) {
        self.request_fit();
        self.fit_requested = Some(FitRequest::Picture);
    }

    /// Fit a freshly opened document when its canvas is shown, even after switching or splitting.
    pub(super) fn request_initial_fit(&mut self) {
        self.request_fit();
        self.fit_requested = Some(FitRequest::Initial);
    }

    /// Center a Browser pick once the destination workspace has supplied its panel geometry.
    /// This supersedes Fit while retaining zoom, including for a newly created document view.
    pub(crate) fn request_center(&mut self, point: Point) {
        self.cancel_zoom();
        self.fit_requested = None;
        self.center_requested = Some(CenterRequest::NextLayout(point));
    }

    /// Frame canvas-relative bounds, projected at the current zoom, once the canvas has settled
    /// its panel geometry, like a deferred Browser center. The bounds are kept in model space, so
    /// a newly opened document or a resized pane frames them against its own new geometry.
    /// Explicit navigation before then cancels the request. Returns false, requesting nothing,
    /// for empty bounds.
    pub(crate) fn request_frame(&mut self, bounds: Rect) -> bool {
        if !bounds.is_finite() {
            return false;
        }
        let corners = [bounds.min, bounds.max].map(|corner| self.unsnapped(corner, Rect::ZERO));
        self.queue_frame(corners, 0, None);
        true
    }

    /// Queue a deferred model-space frame request carrying an ownership token and required
    /// screen-space clearance. `wait_layouts` skips that many `set_uncovered` passes so newly
    /// opened, expanded, resized, or repositioned panels enter `uncovered` before checking whether
    /// the projected target and clearance fit.
    pub(crate) fn request_frame_model_tracked(&mut self, corners: [Point; 2], wait_layouts: u8, clearance: FrameClearance) -> u64 {
        self.queue_frame(corners, wait_layouts, Some(clearance))
    }

    /// Allocate the next nonzero framing token, cancel any active zoom or pending fit request, and
    /// replace `center_requested` with a deferred `CenterRequest::Frame` for `corners`.
    ///
    /// `wait_layouts` delays framing across that many `set_uncovered` passes so newly opened or
    /// resized panels can settle first. When a screen-space `clearance` is required and no layout
    /// wait remains (`wait_layouts == 0`), `cannot_fit` starts `true` until a subsequent
    /// `set_uncovered` pass confirms the projected target fits; otherwise it starts `false`.
    fn queue_frame(&mut self, corners: [Point; 2], wait_layouts: u8, clearance: Option<FrameClearance>) -> u64 {
        self.next_frame_token = self.next_frame_token.wrapping_add(1);
        if self.next_frame_token == 0 {
            self.next_frame_token = 1;
        }
        let token = self.next_frame_token;
        self.cancel_zoom();
        self.fit_requested = None;
        let cannot_fit = clearance.is_some() && wait_layouts == 0;
        self.center_requested = Some(CenterRequest::Frame { corners, token, wait_layouts, clearance, cannot_fit });
        token
    }

    /// Set the rectangle available to Fit and centering, relative to the full canvas. Opening
    /// or moving a card changes this target without moving the camera unless centering is pending.
    /// A center request is consumed only after panel geometry settles; true requests another
    /// frame. Explicit navigation cancels that pending authority.
    pub(crate) fn set_uncovered(&mut self, canvas: Rect, uncovered: Rect) -> bool {
        let next = Some(uncovered.translate(-canvas.center().to_vec2()));
        let stable = self.uncovered == next;
        self.uncovered = next;
        if let Some(request) = self.center_requested.take() {
            let point = match request {
                CenterRequest::NextLayout(point) => point,
                CenterRequest::GeometryChange(point) if !stable => point,
                CenterRequest::GeometryChange(_) => return false,
                CenterRequest::Frame { corners, token, wait_layouts, clearance, .. } => {
                    if wait_layouts > 0 {
                        self.center_requested =
                            Some(CenterRequest::Frame { corners, token, wait_layouts: wait_layouts - 1, clearance, cannot_fit: false });
                        return true;
                    }
                    // A canvas without sufficient usable area cannot frame yet; keep the request
                    // for the first paint that has one, without requesting more frames.
                    let framed = match clearance {
                        Some(clearance) => self.frame_model_bounds_fitting(corners, clearance),
                        None => {
                            let [min, max] = corners.map(|corner| self.screen(corner, Rect::ZERO));
                            self.frame_bounds(Rect::from_two_pos(min, max))
                        }
                    };
                    if !framed || !stable {
                        self.center_requested = Some(CenterRequest::Frame { corners, token, wait_layouts: 0, clearance, cannot_fit: !framed });
                    }
                    return !stable;
                }
            };
            self.center_on(point);
            if !stable {
                self.center_requested = Some(request);
                return true;
            }
        }
        false
    }

    /// The canvas offset that puts the drawing's origin at the middle of the uncovered part.
    fn uncovered_center(&self) -> Vec2 {
        self.uncovered.map_or(Vec2::ZERO, |rect| rect.center().to_vec2())
    }

    /// Pan so a model point sits at the center of the uncovered canvas, keeping the zoom.
    /// Cancels pending fit and centering requests, which would otherwise move the view away again.
    pub(crate) fn center_on(&mut self, point: Point) {
        self.cancel_zoom();
        self.center_requested = None;
        let scale = self.unit_step() / GRID_NM as f32;
        self.offset = self.uncovered_center() - vec2(self.sign() * point.x_nm as f32, point.y_nm as f32) * scale;
        self.fit_requested = None;
    }

    /// The current zoom factor, where 1 shows one 50 mil drawing unit at its default size.
    pub(crate) fn zoom(&self) -> f32 {
        self.zoom
    }

    /// The model point at the center of the uncovered canvas, to the nearest nanometre. Before
    /// the view has been painted this is relative to the whole canvas.
    #[cfg(any(not(target_arch = "wasm32"), feature = "performance-harness"))]
    pub(crate) fn center(&self) -> Point {
        let scale = self.unit_step() / GRID_NM as f32;
        let center = (self.uncovered_center() - self.offset) / scale;
        Point { x_nm: (self.sign() * center.x).round() as i64, y_nm: center.y.round() as i64 }
    }

    /// Zoom about the uncovered canvas center within the shared editor range.
    /// Cancels pending Fit and centering, as other explicit navigation does.
    #[cfg(any(not(target_arch = "wasm32"), feature = "performance-harness"))]
    pub(crate) fn set_zoom(&mut self, zoom: f32) {
        let center = self.center();
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.center_on(center);
    }

    /// The on-screen size of one [`GRID_NM`] drawing unit (50 mil), which symbol geometry is
    /// measured in. It depends on zoom only, never on the snap spacing.
    pub(crate) fn unit_step(&self) -> f32 {
        theme::SCHEMATIC_GRID_SPACING * self.zoom
    }

    /// Convert a model point to a point on the canvas.
    pub(crate) fn screen(&self, point: Point, rect: Rect) -> Pos2 {
        let scale = self.unit_step() / GRID_NM as f32;
        rect.center() + self.offset + vec2(self.sign() * point.x_nm as f32, point.y_nm as f32) * scale
    }

    /// Snap the pointer to the nearest multiple of the snap spacing in schematic coordinates,
    /// even when the displayed grid is coarser. The division is in `f64`, so points far from
    /// the origin still land exactly on the grid. With snapping off this is [`Self::unsnapped`],
    /// so every placement and drag that snaps through here follows the view's setting.
    pub(crate) fn snap(&self, pointer: Pos2, rect: Rect) -> Point {
        self.point_at_spacing(pointer, rect, if self.snap_enabled { self.snap_nm.max(1) } else { 1 })
    }

    /// Convert a pointer to integer nanometres without applying the view's placement grid.
    /// Callers still validate model bounds and resolve explicit connection targets.
    pub(crate) fn unsnapped(&self, pointer: Pos2, rect: Rect) -> Point {
        self.point_at_spacing(pointer, rect, 1)
    }

    /// Model-space `[min, max]` bounds currently visible in the usable canvas, if painted.
    pub(crate) fn visible_bounds_nm(&self) -> Option<[Point; 2]> {
        let uncovered = self.uncovered.filter(|rect| rect.is_positive())?;
        let step = self.unit_step();
        if !step.is_finite() || step <= 0.0 {
            return None;
        }
        let a = self.unsnapped(uncovered.min, Rect::ZERO);
        let b = self.unsnapped(uncovered.max, Rect::ZERO);
        Some([Point { x_nm: a.x_nm.min(b.x_nm), y_nm: a.y_nm.min(b.y_nm) }, Point { x_nm: a.x_nm.max(b.x_nm), y_nm: a.y_nm.max(b.y_nm) }])
    }

    /// Convert screen coordinates at a positive spacing, using f64 before rounding.
    fn point_at_spacing(&self, pointer: Pos2, rect: Rect, spacing: i64) -> Point {
        let relative = pointer - rect.center() - self.offset;
        let nm_per_point = GRID_NM as f64 / f64::from(self.unit_step());
        let snap = |points: f32| (f64::from(points) * nm_per_point / spacing as f64).round() as i64 * spacing;
        Point { x_nm: snap(self.sign() * relative.x), y_nm: snap(relative.y) }
    }

    /// Apply navigation only when the canvas owns input, following the person's settings.
    /// The zoom anchor (the pointer, or the view center) stays fixed while zooming. When
    /// scrolling pans, Ctrl or ⌘ with the wheel still zooms, and a pinch always zooms.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn navigate(
        &mut self,
        response: &Response,
        rect: Rect,
        project: &Project,
        enabled: bool,
        navigation: Navigation,
        nav_toggle: &mut crate::nav_mode::NavToggleState,
        nav_enabled: bool,
    ) {
        self.schematic_rect = Some(rect);
        if self.fit_requested.take().is_some() {
            self.fit(project, rect);
        }
        // After Fit, which resets the camera.
        self.painted_rect = Some(rect);
        self.interact(response, rect, enabled, navigation, nav_toggle, nav_enabled);
    }

    /// Navigate and fit resolved board copper/graphics, independently of schematic geometry.
    /// Wheel and pinch can magnify beyond the whole-board Fit range to inspect fine copper.
    /// Fit includes the authored board boundary independently of layer visibility.
    /// An empty board returns to its initial drawing scale, centered in the uncovered canvas.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn navigate_board(
        &mut self,
        response: &Response,
        rect: Rect,
        project: pcbcraft_engine::board::view::BoardView<'_>,
        enabled: bool,
        navigation: Navigation,
        nav_toggle: &mut crate::nav_mode::NavToggleState,
        nav_enabled: bool,
    ) {
        #[cfg(feature = "performance-harness")]
        {
            self.performance_rect = Some(rect);
        }
        if let Some(request) = self.fit_requested.take() {
            *self = Self {
                uncovered: self.uncovered,
                snap_nm: self.snap_nm,
                snap_enabled: self.snap_enabled,
                mirrored: self.mirrored,
                ..Self::default()
            };
            // Copper counts with its width, so a track or via at the edge of the board is not cut.
            let tracks = project.tracks().iter().flat_map(|track| [track.start, track.end].map(|end| extents(end, (track.width_nm + 1) / 2)));
            let vias = project.vias().iter().map(|via| extents(via.at, (via.diameter_nm + 1) / 2));
            let copper = tracks.chain(vias).flatten();
            let arcs = project.arc_tracks().iter().filter_map(|arc| {
                let geometry = pcbcraft_engine::board::arc::geometry::ArcGeometry::from_track(arc).ok()?;
                let [left, top, right, bottom] = geometry.bounds();
                Some([Point { x_nm: left.floor() as i64, y_nm: top.floor() as i64 }, Point { x_nm: right.ceil() as i64, y_nm: bottom.ceil() as i64 }])
            });
            let bounds = project
                .footprints()
                .flat_map(board_extent)
                .chain(project.drawings().into_iter().flat_map(|drawing| {
                    let half = if drawing.text.is_some() { (drawing.stroke_nm.unwrap_or(0) + 1) / 2 } else { 0 };
                    drawing_extent(project.resolved_drawing(&drawing).into_owned()).flat_map(move |point| extents(point, half))
                }))
                .chain(project.zones().iter().flat_map(|zone| zone.points.iter().copied()))
                .chain(copper)
                .chain(arcs.flatten())
                .fold(Rect::NOTHING, |bounds, point| {
                    bounds.union(Rect::from_pos((self.screen(point, rect) - rect.center()).to_pos2()).expand(theme::SCHEMATIC_FIT_MARGIN))
                });
            if bounds.is_finite() {
                self.fit_bounds(bounds, rect, request.min_zoom()..=BOARD_FIT_MAX_ZOOM);
            } else {
                self.zoom = INITIAL_BOARD_ZOOM;
                self.offset = self.uncovered_center();
            }
        }
        // After Fit, which resets the camera.
        self.painted_rect = Some(rect);
        self.interact(response, rect, enabled, navigation, nav_toggle, nav_enabled);
    }

    /// Fit native library primitives and navigate without a project, sheet or placed board.
    /// Caller-provided extents use integer nanometres in the definition's local coordinates.
    /// Fit reserves its margin in screen space, so tiny artwork can fill the usable canvas;
    /// wheel and pinch use the same manual range as the project editors.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn navigate_definition(
        &mut self,
        response: &Response,
        rect: Rect,
        points: impl Iterator<Item = Point>,
        enabled: bool,
        navigation: Navigation,
        nav_toggle: &mut crate::nav_mode::NavToggleState,
        nav_enabled: bool,
    ) {
        self.schematic_rect = Some(rect);
        if self.fit_requested.take().is_some() {
            *self = Self {
                uncovered: self.uncovered,
                snap_nm: self.snap_nm,
                snap_enabled: self.snap_enabled,
                mirrored: self.mirrored,
                ..Self::default()
            };
            let bounds =
                points.fold(Rect::NOTHING, |bounds, point| bounds.union(Rect::from_pos((self.screen(point, rect) - rect.center()).to_pos2())));
            self.fit_bounds(bounds, rect, MIN_ZOOM..=MAX_ZOOM);
        }
        // After Fit, which resets the camera.
        self.painted_rect = Some(rect);
        self.interact(response, rect, enabled, navigation, nav_toggle, nav_enabled);
    }

    /// Bounds of the counterpart lands addressed as `footprint:pad`, as a board view with the
    /// layers in `hidden` turned off shows them: copper lands on shown copper layers and plated
    /// openings. A pad with no land on a shown copper layer frames all of its lands, as DRC
    /// framing does. Unknown footprints and pads are ignored.
    pub(crate) fn counterpart_pad_bounds(
        &self,
        board: pcbcraft_engine::board::view::BoardView<'_>,
        pads: &[String],
        hidden: &std::collections::BTreeSet<String>,
    ) -> Rect {
        let owners: std::collections::BTreeSet<String> =
            pads.iter().filter_map(|address| address.split_once(':')).map(|(owner, _)| owner.to_owned()).collect();
        let mut bounds = Rect::NOTHING;
        let mut include = |point: Point| bounds = bounds.union(Rect::from_pos(self.screen(point, Rect::ZERO)));
        for footprint in board.footprints_for_ids(&owners) {
            let addressed = |pad: &&pcbcraft_engine::board::view::PadView| {
                pads.iter().any(|address| address.split_once(':') == Some((footprint.id.as_str(), pad.number.as_str())))
            };
            for pad in footprint.pads.iter().filter(addressed) {
                extend_shown_pad_points(pad, hidden, &mut include);
            }
        }
        bounds
    }

    /// Reveal selected board placements, and the exact lands addressed as `footprint:pad` in
    /// `pads` on the copper layers not in `hidden`, in their own coordinate space without
    /// changing zoom.
    pub(crate) fn reveal_board(
        &mut self,
        project: pcbcraft_engine::board::view::BoardView<'_>,
        selected: &std::collections::BTreeSet<String>,
        pads: &[String],
        hidden: &std::collections::BTreeSet<String>,
    ) {
        let lands =
            if pads.is_empty() { Rect::NOTHING } else { self.counterpart_pad_bounds(project, pads, hidden).expand(theme::SCHEMATIC_FIT_MARGIN) };
        let bounds = project
            .footprints()
            .filter(|footprint| selected.contains(&footprint.id))
            .flat_map(board_extent)
            .fold(lands, |bounds, point| bounds.union(Rect::from_pos(self.screen(point, Rect::ZERO)).expand(theme::SCHEMATIC_FIT_MARGIN)));
        self.reveal_bounds(bounds);
    }

    /// Stop transient wheel motion at its displayed transform, without changing saved navigation.
    pub(crate) fn cancel_zoom(&mut self) {
        self.wheel_zoom = None;
    }

    /// Apply a scale about a canvas-relative anchor, preserving its model point even in a mirrored view.
    fn zoom_at(&mut self, zoom: f32, anchor: Vec2) {
        let before = (anchor - self.offset) / self.zoom;
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.offset = anchor - before * self.zoom;
    }

    /// Accumulate wheel notches toward a bounded target. Reversal or changed settings replace
    /// outstanding motion so the camera responds immediately in the new direction.
    fn wheel_target(&mut self, delta: f32, anchor: Vec2, navigation: Navigation) {
        let base = self
            .wheel_zoom
            .as_ref()
            .filter(|motion| motion.navigation == navigation && (motion.target - self.zoom).signum() == delta.signum())
            .map_or(self.zoom, |motion| motion.target);
        let target = (base * delta.clamp(-2.0, 2.0).exp()).clamp(MIN_ZOOM, MAX_ZOOM);
        self.wheel_zoom = (target != self.zoom).then_some(WheelZoom { from: self.zoom, target, elapsed: 0.0, anchor, navigation });
    }

    /// Pan a split peer while another canvas retains the primary drag response.
    /// Cancels pending fit and centering requests so explicit panning supersedes them.
    pub(super) fn pan_by(&mut self, delta: Vec2) {
        self.cancel_zoom();
        self.center_requested = None;
        self.fit_requested = None;
        let limit = Vec2::splat((MAX_CENTER_NM + MAX_PIN_OFFSET_NM) as f32 / GRID_NM as f32 * self.unit_step());
        self.offset = (self.offset + delta).clamp(-limit, limit);
    }

    /// Advance a finite, eased transition in logarithmic scale. Return whether another frame
    /// is needed, and land exactly on the target rather than leaving an endless animation tail.
    fn advance_zoom(&mut self, dt: f32) -> bool {
        let Some(mut motion) = self.wheel_zoom.take() else { return false };
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.05) } else { 1.0 / 60.0 };
        motion.elapsed += dt;
        let progress = (motion.elapsed / WHEEL_ZOOM_SECONDS).min(1.0);
        let zoom = if progress == 1.0 {
            motion.target
        } else {
            let eased = 1.0 - (1.0 - progress).powi(3);
            (motion.from.ln() + (motion.target.ln() - motion.from.ln()) * eased).exp()
        };
        self.zoom_at(zoom, motion.anchor);
        if progress < 1.0 {
            self.wheel_zoom = Some(motion);
            true
        } else {
            false
        }
    }

    /// Apply navigation once per native viewport frame. Wheel motion eases while this canvas
    /// owns input; pinch and pan stay direct. Middle-button drag pans or zooms as configured,
    /// and right-button drag pans when enabled. A click, focus loss, blocked input or leaving
    /// the canvas stops the transition, so motion cannot leak into another pane or an editing
    /// click.
    fn interact(
        &mut self,
        response: &Response,
        rect: Rect,
        enabled: bool,
        navigation: Navigation,
        nav_toggle: &mut crate::nav_mode::NavToggleState,
        nav_enabled: bool,
    ) {
        let frame = (response.ctx.viewport_id(), response.ctx.cumulative_frame_nr());
        if self.navigation_frame == Some(frame) {
            return;
        }
        self.navigation_frame = Some(frame);
        let focused = response.ctx.input(|input| input.focused);
        let start = self.offset;
        if enabled && focused {
            if response.ctx.input(|input| input.pointer.any_pressed()) {
                self.cancel_zoom();
            }
            let middle_drag = response.dragged_by(PointerButton::Middle);
            let right_drag = !middle_drag && navigation.right_drag_pan && response.dragged_by(PointerButton::Secondary);
            if middle_drag || right_drag {
                self.cancel_zoom();
                self.center_requested = None;
            }
            if middle_drag {
                if navigation.middle_drag_zoom {
                    // Zoom about the point where the drag began, so the target stays under the
                    // pointer while it moves up or down. Up zooms in, following the wheel direction.
                    if let Some(start) = response.ctx.input(|input| input.pointer.press_origin()) {
                        let direction = if navigation.reverse_zoom { -1.0 } else { 1.0 };
                        let amount = -response.drag_delta().y * MIDDLE_DRAG_ZOOM_PER_POINT * navigation.zoom_speed() * direction;
                        self.zoom_at(self.zoom * amount.exp(), start - rect.center());
                    }
                } else {
                    self.offset += response.drag_delta();
                }
            } else if right_drag {
                self.offset += response.drag_delta();
            }
            if response.contains_pointer()
                && let Some(pointer) = response.ctx.input(|i| i.pointer.hover_pos())
            {
                let Wheel { zoom, pinch, pan } = response.ctx.input(|input| wheel(&input.events, rect.height(), navigation));
                if pan != Vec2::ZERO || zoom != 0.0 || pinch != 0.0 {
                    self.center_requested = None;
                }
                if pan != Vec2::ZERO {
                    self.offset += pan;
                    // The overview sampled the viewport before canvas input this frame.
                    response.ctx.request_repaint();
                }
                if pan != Vec2::ZERO || self.wheel_zoom.as_ref().is_some_and(|motion| motion.navigation != navigation) {
                    self.cancel_zoom();
                }
                let anchor = match navigation.zoom_around {
                    ZoomAround::Pointer => pointer - rect.center(),
                    ZoomAround::Center => Vec2::ZERO,
                };
                if pinch != 0.0 {
                    self.cancel_zoom();
                    self.zoom_at(self.zoom * (zoom + pinch).clamp(-2.0, 2.0).exp(), anchor);
                } else if zoom != 0.0 {
                    self.wheel_target(zoom, anchor, navigation);
                }
                if self.advance_zoom(response.ctx.input(|input| input.stable_dt)) {
                    response.ctx.request_repaint();
                }
            } else {
                self.cancel_zoom();
            }
        } else {
            self.cancel_zoom();
        }
        let hover = response.ctx.input(|input| input.pointer.hover_pos());
        if let Some((mode, delta)) = nav_toggle.step_motion(&response.ctx, nav_enabled && focused, hover, false) {
            match mode {
                crate::nav_mode::NavMode::Pan if delta != Vec2::ZERO => {
                    self.cancel_zoom();
                    self.center_requested = None;
                    self.fit_requested = None;
                    self.offset += delta;
                    response.ctx.request_repaint();
                }
                crate::nav_mode::NavMode::Zoom if delta.y != 0.0 => {
                    self.cancel_zoom();
                    self.center_requested = None;
                    self.fit_requested = None;
                    let direction = if navigation.reverse_zoom { -1.0 } else { 1.0 };
                    let amount = -delta.y * MIDDLE_DRAG_ZOOM_PER_POINT * navigation.zoom_speed() * direction;
                    let anchor = match navigation.zoom_around {
                        ZoomAround::Pointer => nav_toggle.anchor.or(hover).unwrap_or(rect.center()) - rect.center(),
                        ZoomAround::Center => Vec2::ZERO,
                    };
                    self.zoom_at(self.zoom * amount.exp(), anchor);
                    response.ctx.request_repaint();
                }
                _ => {}
            }
        }
        // Keep navigation within reach of the full schematic coordinate range. A frame without
        // pan or zoom leaves the camera alone, so hovering never moves a programmatic center.
        if self.offset != start {
            let limit = Vec2::splat((MAX_CENTER_NM + MAX_PIN_OFFSET_NM) as f32 / GRID_NM as f32 * self.unit_step());
            self.offset = self.offset.clamp(-limit, limit);
        }
    }

    /// Center the sheet's paper together with symbol, wire, text-note and drawing bounds, including free
    /// routes and a margin for labels, in the part of the canvas left uncovered by all visible
    /// floating cards.
    /// Drawing that lies off the paper stays in view too.
    fn fit(&mut self, project: &Project, rect: Rect) {
        self.fit_within(project, rect, MIN_ZOOM..=1.0);
    }

    /// Frame `region` at the largest scale that shows all of it in `rect`, or the whole sheet as
    /// Fit does, for a picture without an editor. The caller keeps the region within the sheet's
    /// coordinate range. A small sheet is enlarged up to `zoom_limit`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn frame_sheet(&mut self, project: &Project, region: Option<[Point; 2]>, rect: Rect, zoom_limit: f32) {
        match region {
            Some(region) => self.frame_region(region, rect),
            None => self.fit_within(project, rect, PICTURE_MIN_ZOOM..=zoom_limit),
        }
    }

    /// Frame `region`, whose sides must not be empty, at the largest scale that shows all of it in
    /// `rect`. The caller keeps its corners within [`REGION_LIMIT_NM`].
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn frame_region(&mut self, [min, max]: [Point; 2], rect: Rect) {
        let points = |from: i64, to: i64| (to - from) as f32 / GRID_NM as f32 * theme::SCHEMATIC_GRID_SPACING;
        let size = vec2(points(min.x_nm, max.x_nm), points(min.y_nm, max.y_nm));
        self.zoom = (rect.width() / size.x).min(rect.height() / size.y).clamp(PICTURE_MIN_ZOOM, MAX_ZOOM);
        self.center_on(Point { x_nm: min.x_nm.midpoint(max.x_nm), y_nm: min.y_nm.midpoint(max.y_nm) });
    }

    /// [`Self::fit`] with the range of zoom it may choose from.
    fn fit_within(&mut self, project: &Project, rect: Rect, zooms: RangeInclusive<f32>) {
        *self =
            Self { uncovered: self.uncovered, snap_nm: self.snap_nm, snap_enabled: self.snap_enabled, mirrored: self.mirrored, ..Self::default() };
        let mut bounds = Rect::NOTHING;
        if let Some([min, max]) = project.page().map(|page| page.corners()) {
            bounds = Rect::from_two_pos(self.screen(min, rect), self.screen(max, rect)).translate(-rect.center().to_vec2());
        }
        for symbol in project.symbols() {
            let center = self.screen(symbol.position, rect) - rect.center();
            let extent = grid_bounds(symbol.unit_definition(), symbol.turns(), symbol.is_mirrored());
            let step = self.unit_step();
            let symbol_bounds = Rect::from_min_max(pos2(extent.min.x * step, extent.min.y * step), pos2(extent.max.x * step, extent.max.y * step))
                .translate(center)
                .expand(theme::SCHEMATIC_FIT_MARGIN);
            bounds = bounds.union(symbol_bounds);
        }
        let buses = project.buses().iter().flat_map(|bus| bus.points.iter().copied());
        let entries = project.bus_entries().iter().flat_map(|entry| [entry.at, entry.wire_end()]);
        for point in project.wires().iter().flat_map(|wire| project.wire_path(wire)).chain(buses).chain(entries) {
            bounds = bounds.union(Rect::from_pos((self.screen(point, rect) - rect.center()).to_pos2()).expand(theme::SCHEMATIC_FIT_MARGIN));
        }
        for point in project.net_labels().iter().map(|l| l.at).chain(project.hierarchical_labels().iter().map(|l| l.at)).chain(
            project.sheet_symbols().iter().flat_map(|block| {
                let size = project.sheet_symbol_size(block);
                [block.at, Point { x_nm: block.at.x_nm + size.x_nm, y_nm: block.at.y_nm + size.y_nm }]
            }),
        ) {
            bounds = bounds.union(Rect::from_pos((self.screen(point, rect) - rect.center()).to_pos2()).expand(theme::SCHEMATIC_FIT_MARGIN));
        }
        for [min, max] in project
            .texts()
            .iter()
            .map(|text| crate::sheet_text::extent(&text.resolved(project)))
            .chain(project.graphics().iter().map(|graphic| graphic.extent()))
            .chain(moved_names(project))
        {
            let drawn = Rect::from_two_pos(self.screen(min, rect), self.screen(max, rect)).translate(-rect.center().to_vec2());
            bounds = bounds.union(drawn.expand(theme::SCHEMATIC_FIT_MARGIN));
        }
        self.fit_bounds(bounds, rect, zooms);
    }

    /// Fit resolved document bounds in the unobscured viewport at a zoom within `zooms`, retaining
    /// the grid spacing.
    fn fit_bounds(&mut self, bounds: Rect, rect: Rect, zooms: RangeInclusive<f32>) {
        if bounds.is_finite() {
            let size = self.uncovered.map_or(rect.size(), |clear| clear.size());
            let available = (size - Vec2::splat(2.0 * theme::SCHEMATIC_FIT_MARGIN)).max(Vec2::splat(1.0));
            self.zoom = (available.x / bounds.width()).min(available.y / bounds.height()).clamp(*zooms.start(), *zooms.end());
            self.offset = self.uncovered_center() - bounds.center().to_vec2() * self.zoom;
        }
    }
}

/// Model corners of every visible label name and symbol field with a position of its own, which may
/// be far from its label or symbol. Text in its automatic place is within the fit margin. The
/// sheet's stroke font stands in for the canvas font, as Fit has no context to measure with.
fn moved_names(project: &Project) -> Vec<[Point; 2]> {
    fn moved(owner: Point, offset: Point, text: String, rotation: u16, height_nm: i64, align: pcbcraft_engine::schematic::TextAlign) -> [Point; 2] {
        let at = Point { x_nm: owner.x_nm.saturating_add(offset.x_nm), y_nm: owner.y_nm.saturating_add(offset.y_nm) };
        crate::sheet_text::extent(&pcbcraft_engine::sheet_text::Text { id: 0, text, at, rotation, height_nm, align })
    }
    let labels = project.net_labels().iter().filter_map(|label| {
        let text = label.text.as_ref().filter(|text| text.visible)?;
        let Point { x_nm, y_nm } = text.offset?;
        let offset = match label.rotation {
            90 => Point { x_nm: y_nm, y_nm: -x_nm },
            180 => Point { x_nm: -x_nm, y_nm: -y_nm },
            270 => Point { x_nm: -y_nm, y_nm: x_nm },
            _ => Point { x_nm, y_nm },
        };
        let shown = project.resolved_net_name(&label.name);
        let name = if text.show_name { format!("Net name: {shown}") } else { shown.to_string() };
        Some(moved(label.at, offset, name, text.rotation, text.height_nm, text.align))
    });
    let placed = |symbol: &&pcbcraft_engine::schematic::SymbolPlacement| symbol.field_layout.values().any(|layout| layout.offset.is_some());
    let fields = project.symbols().iter().filter(placed).flat_map(|symbol| {
        let drawn = project.component(symbol).map(|component| {
            let reference = symbol.display_reference(component.reference());
            pcbcraft_engine::schematic::fields::drawn_resolved(project, symbol, &reference, &component.display_value(), &component.metadata)
        });
        let own = drawn.into_iter().flatten().filter(|field| field.layout.offset.is_some());
        own.map(|field| moved(symbol.position, field.offset, field.text, field.layout.rotation, field.layout.height_nm, field.align))
    });
    labels.chain(fields).collect()
}

/// This frame's separate logarithmic wheel/pinch deltas and direct pan in points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Wheel {
    zoom: f32,
    pinch: f32,
    pan: Vec2,
}

/// Normalize mouse-wheel units and pinch gestures, then apply the navigation settings.
/// Speed and direction change wheel zoom only; a pinch follows the fingers.
fn wheel(events: &[Event], viewport_height: f32, navigation: Navigation) -> Wheel {
    let direction = if navigation.reverse_zoom { -1.0 } else { 1.0 };
    let mut out = Wheel::default();
    for event in events {
        match event {
            Event::MouseWheel { unit, delta, modifiers, .. } if delta.is_finite() => {
                let scale = match unit {
                    MouseWheelUnit::Point => 1.0,
                    MouseWheelUnit::Line => 40.0,
                    MouseWheelUnit::Page => viewport_height,
                };
                if navigation.scroll == ScrollAction::Pan && !modifiers.command {
                    out.pan += *delta * scale;
                } else {
                    out.zoom += (delta.y * scale * 0.004 * navigation.zoom_speed()).clamp(-1.5, 1.5) * direction;
                }
            }
            Event::Zoom(factor) if factor.is_finite() && *factor > 0.0 => out.pinch += factor.ln().clamp(-1.5, 1.5),
            _ => {}
        }
    }
    out
}

/// Frame text by its glyph strokes, codes by their clear margin and full circles by their analytic centerline extrema.
/// Callers add stroke padding when fitting these bounds to the viewport.
fn drawing_extent(drawing: pcbcraft_engine::board::drawing::Drawing) -> impl Iterator<Item = Point> {
    let paths = drawing.text_paths();
    let circle = pcbcraft_engine::board::circular_guide::drawing_geometry(&drawing);
    let code = drawing.code_bounds();
    let mut points = if drawing.is_anchored() { Vec::new() } else { drawing.points };
    points.extend(code.into_iter().flat_map(|area| area.corners()));
    if let Some((c, r)) = circle {
        points.extend(
            [(r, 0.), (0., r), (-r, 0.), (0., -r)]
                .map(|(x, y)| Point { x_nm: (c.x_nm as f64 + x).round() as i64, y_nm: (c.y_nm as f64 + y).round() as i64 }),
        );
    }
    points.into_iter().chain(paths.into_iter().flatten())
}

/// Emit framing points for one footprint reference (`None` for the whole footprint, `Some(rest)`
/// for a pad number or 1-based mechanical opening). Falls back to the whole footprint when a
/// referenced pad or opening index does not exist on `footprint`.
fn extend_footprint_target_points(footprint: &pcbcraft_engine::board::view::FootprintView<'_>, suffix: Option<&str>, push: &mut impl FnMut(Point)) {
    let Some(rest) = suffix else {
        extend_footprint_points(footprint, push);
        return;
    };
    if let Some(slot_str) = rest.strip_prefix("slot:").or_else(|| rest.strip_prefix("np_slot:")) {
        if let Some(slot) = slot_str.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|index| footprint.mechanical_slots.get(index)) {
            for point in slot.extents() {
                push(point);
            }
        } else {
            extend_footprint_points(footprint, push);
        }
        return;
    }
    if let Some(hole_str) = rest.strip_prefix("hole:") {
        if let Some(hole) = hole_str.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|index| footprint.non_plated_holes.get(index)) {
            for point in extents(hole.center, (hole.diameter_nm + 1) / 2) {
                push(point);
            }
        } else {
            extend_footprint_points(footprint, push);
        }
        return;
    }
    if let Some(npth_str) = rest.strip_prefix("npth:") {
        let parsed = match npth_str.split_once(':') {
            Some((index_str, diameter_str)) => {
                index_str.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).zip(diameter_str.parse::<i64>().ok().filter(|&d| d > 0).map(Some))
            }
            None => npth_str.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).map(|index| (index, None)),
        };
        if let Some((index, diameter_override)) = parsed
            && let Some(hole) = footprint.non_plated_holes.get(index)
        {
            let diameter = diameter_override.map_or(hole.diameter_nm, |override_nm| override_nm.max(hole.diameter_nm));
            for point in extents(hole.center, (diameter + 1) / 2) {
                push(point);
            }
        } else {
            extend_footprint_points(footprint, push);
        }
        return;
    }
    let mut matched = false;
    for pad in footprint.pads.iter().filter(|pad| pad.number == rest) {
        matched = true;
        extend_pad_points(pad, push);
    }
    if !matched {
        extend_footprint_points(footprint, push);
    }
}

/// Emit physical framing points for one resolved pad: effective copper lands across layers
/// (omitting a fully overridden default), plated slot caps, finished drill opening, or
/// `pad.center` when none exists.
fn extend_pad_points(pad: &pcbcraft_engine::board::view::PadView, push: &mut impl FnMut(Point)) {
    extend_land_points(pad, pad.copper_lands(), push);
}

/// Emit framing points for the lands of `pad` a board view shows with the layers in `hidden`
/// off: copper lands on shown copper layers, plated slot caps and the finished drill opening.
/// A pad without resolved copper layers, or with no land on a shown one, emits every land as
/// [`extend_pad_points`] does.
fn extend_shown_pad_points(pad: &pcbcraft_engine::board::view::PadView, hidden: &std::collections::BTreeSet<String>, push: &mut impl FnMut(Point)) {
    let shown: Vec<_> = match &pad.copper_layers {
        Some(pcbcraft_engine::board::view::CopperLayers::Resolved { layers, .. }) => {
            layers.iter().filter(|layer| !hidden.contains(&layer.to_string())).filter_map(|&layer| pad.copper_land_on(layer)).collect()
        }
        _ => Vec::new(),
    };
    if shown.is_empty() { extend_pad_points(pad, push) } else { extend_land_points(pad, shown, push) }
}

/// Emit `lands`, the plated slot caps and the finished drill opening of `pad`, or `pad.center`
/// when none exists.
fn extend_land_points(
    pad: &pcbcraft_engine::board::view::PadView,
    lands: impl IntoIterator<Item = pcbcraft_engine::board::view::PadLand>,
    push: &mut impl FnMut(Point),
) {
    let mut any = false;
    let mut add = |point| {
        any = true;
        push(point);
    };
    for land in lands {
        for point in land.bounds_points() {
            add(point);
        }
    }
    if let Some(slot) = pad.plated_slot {
        for point in slot.extents() {
            add(point);
        }
    }
    if let Some(drill_nm) = pad.drill_nm.filter(|&diameter| diameter > 0) {
        for point in extents(pad.center, (drill_nm + 1) / 2) {
            add(point);
        }
    }
    if !any {
        push(pad.center);
    }
}

/// Emit whole-footprint copper, graphic and mechanical-opening extent points.
fn extend_footprint_points(footprint: &pcbcraft_engine::board::view::FootprintView<'_>, push: &mut impl FnMut(Point)) {
    for pad in &footprint.pads {
        push(pad.center);
        extend_pad_points(pad, push);
    }
    for graphic in &footprint.graphics {
        let half = (graphic.stroke_nm.unwrap_or(0) + 1) / 2;
        for &point in &graphic.points {
            for corner in extents(point, half) {
                push(corner);
            }
        }
    }
    for graphic in &footprint.user_graphics {
        let half = (graphic.stroke_nm.max(0) + 1) / 2;
        for &point in &graphic.points {
            for corner in extents(point, half) {
                push(corner);
            }
        }
    }
    for hole in &footprint.non_plated_holes {
        for corner in extents(hole.center, (hole.diameter_nm + 1) / 2) {
            push(corner);
        }
    }
    for slot in &footprint.mechanical_slots {
        for corner in slot.extents() {
            push(corner);
        }
    }
}

/// Emit copper extent corners for one arc track. `ArcGeometry::bounds` already expands the
/// centerline box by `half_width + 1 nm`; if geometry derivation fails, fall back to endpoints
/// expanded by `(arc.width_nm + 1) / 2`.
fn extend_arc_track_points(arc: &pcbcraft_engine::board::arc::ArcTrack, push: &mut impl FnMut(Point)) {
    if let Ok(geometry) = pcbcraft_engine::board::arc::geometry::ArcGeometry::from_track(arc) {
        let [left, top, right, bottom] = geometry.bounds();
        push(Point { x_nm: left.floor() as i64, y_nm: top.floor() as i64 });
        push(Point { x_nm: right.ceil() as i64, y_nm: bottom.ceil() as i64 });
    } else {
        let half = (arc.width_nm + 1) / 2;
        for end in [arc.start, arc.end] {
            for corner in extents(end, half) {
                push(corner);
            }
        }
    }
}

/// Fit/reveal includes real copper, mechanical openings and technical extents.
fn board_extent(footprint: pcbcraft_engine::board::view::FootprintView<'_>) -> impl Iterator<Item = Point> {
    footprint
        .pads
        .into_iter()
        .flat_map(|pad| {
            let default = pad.default_copper_land();
            let overrides = pad.stack.into_iter().flat_map(|stack| stack.copper).filter_map(|(_, land)| land);
            std::iter::once(pad.center).chain(default.into_iter().chain(overrides).flat_map(|land| land.bounds_points()))
        })
        .chain(footprint.graphics.into_iter().flat_map(|g| {
            let half = (g.stroke_nm.unwrap_or(0) + 1) / 2;
            g.points.into_iter().flat_map(move |p| extents(p, half))
        }))
        .chain(footprint.non_plated_holes.into_iter().flat_map(|hole| extents(hole.center, (hole.diameter_nm + 1) / 2)))
        .chain(footprint.mechanical_slots.into_iter().flat_map(|slot| slot.extents()))
}

/// The low and high corners of the box around a placed footprint's copper, artwork and holes;
/// its position twice when it has none.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn footprint_box(footprint: &pcbcraft_engine::board::view::FootprintView<'_>) -> [Point; 2] {
    let mut bounds: Option<[Point; 2]> = None;
    extend_footprint_points(footprint, &mut |point| {
        let [low, high] = bounds.unwrap_or([point; 2]);
        bounds = Some([
            Point { x_nm: low.x_nm.min(point.x_nm), y_nm: low.y_nm.min(point.y_nm) },
            Point { x_nm: high.x_nm.max(point.x_nm), y_nm: high.y_nm.max(point.y_nm) },
        ]);
    });
    bounds.unwrap_or([footprint.position; 2])
}

/// Opposite corners of a square enclosing a round opening or stroke cap.
fn extents(p: Point, half: i64) -> [Point; 2] {
    [Point { x_nm: p.x_nm - half, y_nm: p.y_nm - half }, Point { x_nm: p.x_nm + half, y_nm: p.y_nm + half }]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Visible targets do not move, while out-of-view and oversized bounds center in the
    /// uncovered region without zooming. Missing or invalid geometry cannot move the view.
    #[test]
    fn reveal_respects_uncovered_geometry_without_changing_zoom() {
        let mut camera = Camera { zoom: 2.0, offset: vec2(12.0, 30.0), ..Camera::default() };
        let canvas = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let clear = Rect::from_min_size(pos2(300.0, 0.0), vec2(500.0, 600.0));
        camera.set_uncovered(canvas, clear);
        let usable = camera.uncovered.unwrap();
        let visible = Rect::from_center_size(usable.center(), vec2(40.0, 40.0));
        camera.reveal_bounds(visible);
        assert_eq!(camera.offset, vec2(12.0, 30.0));
        let outside = visible.translate(vec2(-600.0, 800.0));
        camera.reveal_bounds(outside);
        assert_eq!(camera.offset, vec2(612.0, -770.0));
        let oversized = Rect::from_center_size(pos2(500.0, 400.0), vec2(1000.0, 1000.0));
        let before = camera.offset;
        camera.reveal_bounds(oversized);
        assert_eq!(camera.offset, before + (usable.center() - oversized.center()));
        let before = camera.offset;
        camera.reveal_bounds(Rect::NOTHING);
        camera.uncovered = None;
        camera.reveal_bounds(outside);
        assert_eq!(camera.offset, before);
        assert_eq!(camera.zoom, 2.0);
    }

    /// Framing fills the uncovered region inside the Fit margin and keeps the bounds' center
    /// there; a point-like target stops at the selection limit. Empty bounds or missing geometry
    /// leave the camera alone. A zoom step scales about the same center and stays in range.
    #[test]
    fn framing_fills_the_uncovered_region_and_steps_keep_its_center() {
        let mut camera = Camera { zoom: 2.0, offset: vec2(12.0, 30.0), ..Camera::default() };
        let canvas = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        camera.set_uncovered(canvas, Rect::from_min_size(pos2(300.0, 0.0), vec2(500.0, 600.0)));
        let usable = camera.uncovered.unwrap();
        // The model point under a canvas position is zoom-independent once divided out.
        let model = |camera: &Camera, at: Pos2| (at.to_vec2() - camera.offset) / camera.zoom;
        let bounds = Rect::from_center_size(pos2(-700.0, 900.0), vec2(800.0, 200.0));
        let target = model(&camera, bounds.center());
        assert!(camera.frame_bounds(bounds));
        let margin = 2.0 * theme::SCHEMATIC_FIT_MARGIN;
        assert!((camera.zoom - 2.0 * (usable.width() - margin) / 800.0).abs() < 1e-4, "{}", camera.zoom);
        assert!((model(&camera, usable.center()) - target).length() < 1e-2);
        assert!(camera.frame_bounds(Rect::from_pos(pos2(40.0, 40.0))));
        assert_eq!(camera.zoom, SELECTION_MAX_ZOOM);
        let center = model(&camera, usable.center());
        camera.zoom_step(1);
        assert_eq!(camera.zoom, SELECTION_MAX_ZOOM * ZOOM_STEP);
        camera.zoom_step(-2);
        assert!((camera.zoom - SELECTION_MAX_ZOOM / ZOOM_STEP).abs() < 1e-4);
        assert!((model(&camera, usable.center()) - center).length() < 1e-2);
        camera.zoom_step(1000);
        assert_eq!(camera.zoom, MAX_ZOOM);
        let before = (camera.zoom, camera.offset);
        assert!(!camera.frame_bounds(Rect::NOTHING));
        camera.uncovered = None;
        assert!(!camera.frame_bounds(bounds));
        assert_eq!((camera.zoom, camera.offset), before);
    }

    /// Finite spans crossing the viewport stay in place. Axis-parallel spans wholly
    /// outside it must still be revealed even if their infinite lines span the same axes.
    #[test]
    fn net_reveal_distinguishes_crossing_and_offscreen_parallel_segments() {
        for (crossing, outside) in [
            ([pos2(-200., 0.), pos2(200., 0.)], [pos2(-200., 200.), pos2(200., 200.)]),
            ([pos2(0., -200.), pos2(0., 200.)], [pos2(200., -200.), pos2(200., 200.)]),
        ] {
            let mut camera = Camera { uncovered: Some(Rect::from_min_max(pos2(-100., -100.), pos2(100., 100.))), ..Camera::default() };
            let crossing = crossing.map(|point| camera.unsnapped(point, Rect::ZERO));
            let outside = outside.map(|point| camera.unsnapped(point, Rect::ZERO));
            let (offset, zoom) = (camera.offset, camera.zoom);
            camera.reveal_net_segments([crossing]);
            assert_eq!(camera.offset, offset);
            camera.reveal_net_segments([outside]);
            assert_ne!(camera.offset, offset);
            assert_eq!(camera.zoom, zoom);
        }
    }

    /// A second report reveal replaces the first even before the canvas geometry settles.
    #[test]
    fn second_report_reveal_supersedes_unsettled_first_center() {
        let mut camera = Camera::default();
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let uncovered = Rect::from_min_size(pos2(300.0, 0.0), vec2(500.0, 600.0));
        let first = Point { x_nm: 0, y_nm: 0 };
        let second = Point { x_nm: 254_000_000, y_nm: 0 };

        camera.reveal_report_anchor(first);
        assert!(camera.set_uncovered(canvas, uncovered));
        assert_eq!(camera.screen(first, canvas), uncovered.center());
        assert!(!uncovered.contains(camera.screen(second, canvas)));

        camera.reveal_report_anchor(second);
        let revealed = camera.screen(second, canvas);
        assert!((revealed - uncovered.center()).length() < 0.01);
        assert!(!camera.set_uncovered(canvas, uncovered));
        assert_eq!(camera.screen(second, canvas), revealed);
    }

    #[test]
    fn second_report_reveal_recenters_when_uncovered_geometry_changes() {
        let mut camera = Camera::default();
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let interim = Rect::from_min_size(pos2(300.0, 0.0), vec2(500.0, 600.0));
        let settled = Rect::from_min_size(Pos2::ZERO, vec2(200.0, 600.0));
        let first = Point { x_nm: 0, y_nm: 0 };
        let second = Point { x_nm: 5 * GRID_NM, y_nm: 0 };

        camera.reveal_report_anchor(first);
        assert!(camera.set_uncovered(canvas, interim));
        assert_eq!(camera.screen(first, canvas), interim.center());

        let before = camera.screen(second, canvas);
        assert!(interim.contains(before));
        assert_ne!(before, interim.center());
        assert!(!settled.contains(before));
        camera.reveal_report_anchor(second);
        assert_eq!(camera.screen(second, canvas), before);
        let mut unchanged = camera.clone();
        assert!(!unchanged.set_uncovered(canvas, interim));
        assert_eq!(unchanged.screen(second, canvas), before);

        assert!(camera.set_uncovered(canvas, settled));
        assert!((camera.screen(second, canvas) - settled.center()).length() < 0.01);
        assert!(!camera.set_uncovered(canvas, settled));
        assert!((camera.screen(second, canvas) - settled.center()).length() < 0.01);
    }

    /// A mirrored camera draws model X right-to-left, maps the pointer back to the same model
    /// point, keeps the centered point when toggled, and saves its center in model coordinates.
    #[test]
    fn mirroring_round_trips_points_and_keeps_the_center() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let mut camera = Camera { zoom: 2.0, offset: vec2(-30.0, 14.0), snap_nm: 1, ..Camera::default() };
        let point = Point { x_nm: 3_810_000, y_nm: -1_270_000 };
        let center = camera.saved_state().center_nm;
        let plain = camera.screen(point, rect);
        camera.set_mirrored(true);
        let mirrored = camera.screen(point, rect);
        assert!((mirrored.y - plain.y).abs() < 0.01);
        assert_ne!(mirrored.x, plain.x);
        assert_eq!(camera.unsnapped(mirrored, rect), point);
        let saved = camera.saved_state().center_nm;
        assert!((saved[0] - center[0]).abs() < 1.0 && (saved[1] - center[1]).abs() < 1.0, "{saved:?} vs {center:?}");
        camera.set_mirrored(false);
        assert!((camera.screen(point, rect) - plain).length() < 0.01);
    }

    /// Snapping follows the chosen spacing without changing where model points are drawn.
    #[test]
    fn snapping_follows_the_spacing_and_keeps_the_scale() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let mut camera = Camera { zoom: 2.0, offset: vec2(-30.0, 14.0), ..Camera::default() };
        let mil = grid::NM_PER_MIL;
        let at = |camera: &Camera, x: i64, y: i64| camera.screen(Point { x_nm: x * mil, y_nm: y * mil }, rect);
        let pointer = at(&camera, 37, -63);
        assert_eq!(camera.snap(pointer, rect), Point { x_nm: 50 * mil, y_nm: -50 * mil });
        let screen_before = at(&camera, 37, -63);
        assert!(camera.set_snap_nm(25 * mil));
        assert_eq!(camera.snap(pointer, rect), Point { x_nm: 25 * mil, y_nm: -75 * mil });
        assert!(camera.set_snap_nm(10 * mil));
        assert_eq!(camera.snap(pointer, rect), Point { x_nm: 40 * mil, y_nm: -60 * mil });
        assert!(camera.set_snap_nm(100 * mil));
        assert_eq!(camera.snap(pointer, rect), Point { x_nm: 0, y_nm: -100 * mil });
        assert_eq!(at(&camera, 37, -63), screen_before);
        // The unit is 50 mil, so 100 mil snap points are two units apart.
        assert_eq!(camera.snap_step(), 2.0 * camera.unit_step());
        assert!(!camera.set_snap_nm(0) && !camera.set_snap_nm(-mil) && !camera.set_snap_nm(2000 * mil));
        assert_eq!(camera.snap_nm(), 100 * mil);
        // Far from the origin the result is still an exact multiple of the spacing.
        assert!(camera.set_snap_nm(30 * mil));
        camera.center_on(Point { x_nm: MAX_CENTER_NM - 7 * mil, y_nm: -MAX_CENTER_NM + 3 * mil });
        let far = camera.snap(at(&camera, MAX_CENTER_NM / mil - 7, -MAX_CENTER_NM / mil + 3), rect);
        assert_eq!((far.x_nm % (30 * mil), far.y_nm % (30 * mil)), (0, 0));
        assert!((far.x_nm - (MAX_CENTER_NM - 7 * mil)).abs() <= 15 * mil);
        // Fit, split and zoom keep the spacing.
        let mut session = pcbcraft_engine::Session::default();
        session.execute("project.new", &serde_json::json!({"name": "Grid"})).unwrap();
        camera.fit(&session.snapshot().unwrap(), rect);
        assert_eq!((camera.snap_nm(), camera.fork_navigation().snap_nm()), (30 * mil, 30 * mil));
    }

    /// With snapping off the pointer maps to its exact nanometre, in a mirrored view too, and
    /// turning it back on restores the same spacing. Split, Fit and the saved state keep the
    /// setting; an arrangement saved before it existed, or with snapping on, has no field for it.
    #[test]
    fn snapping_off_uses_the_exact_pointer_and_survives_split_fit_and_saving() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let mil = grid::NM_PER_MIL;
        for mirrored in [false, true] {
            let mut camera = Camera { zoom: 2.0, offset: vec2(-30.0, 14.0), mirrored, ..Camera::default() };
            let pointer = camera.screen(Point { x_nm: 37 * mil, y_nm: -63 * mil }, rect);
            assert_eq!(camera.snap(pointer, rect), Point { x_nm: 50 * mil, y_nm: -50 * mil });
            camera.set_snap_enabled(false);
            assert_eq!(camera.snap(pointer, rect), camera.unsnapped(pointer, rect));
            assert_eq!(camera.snap_nm(), 50 * mil);
            assert!(!camera.fork_navigation().snap_enabled());
            assert!(!Camera::from_state(&camera.saved_state()).snap_enabled());
            camera.set_snap_enabled(true);
            assert_eq!(camera.snap(pointer, rect), Point { x_nm: 50 * mil, y_nm: -50 * mil });
        }
        let mut camera = Camera::default();
        camera.set_snap_enabled(false);
        let mut session = pcbcraft_engine::Session::default();
        session.execute("project.new", &serde_json::json!({"name": "Snap"})).unwrap();
        camera.fit(&session.snapshot().unwrap(), rect);
        assert!(!camera.snap_enabled(), "Fit keeps the setting");
        let off = serde_json::to_value(camera.saved_state()).unwrap();
        assert_eq!(off["snap_enabled"], false);
        camera.set_snap_enabled(true);
        let on = serde_json::to_value(camera.saved_state()).unwrap();
        assert!(on.get("snap_enabled").is_none(), "{on}");
        let older: CameraState = serde_json::from_value(on).unwrap();
        assert!(older.snap_enabled && older.valid());
    }

    /// Every sampled frame changes scale smoothly while keeping the anchor fixed. Motion
    /// finishes at the same scale at different refresh rates, including mirrored PCB views.
    #[test]
    fn wheel_motion_interpolates_and_preserves_its_anchor() {
        for fps in [30., 60., 144.] {
            for mirrored in [false, true] {
                for anchor in [Vec2::ZERO, vec2(63., -28.)] {
                    let mut camera = Camera { zoom: 0.6, offset: vec2(12., 30.), mirrored, ..Camera::default() };
                    let point = (anchor - camera.offset) / camera.zoom;
                    let target = camera.zoom * 0.32_f32.exp();
                    camera.wheel_target(0.32, anchor, Navigation::default());
                    let mut frames = 0;
                    while camera.wheel_zoom.is_some() {
                        let before = camera.zoom;
                        camera.advance_zoom(1. / fps);
                        assert!(camera.zoom > before && camera.zoom <= target);
                        assert!(((anchor - camera.offset) / camera.zoom - point).length() < 0.001);
                        frames += 1;
                        assert!(frames <= 22, "motion did not settle at {fps} Hz");
                    }
                    assert!(frames > 1);
                    assert_eq!(camera.zoom, target);
                }
            }
        }
    }

    /// A new notch adds to the pending target, while reversing direction responds from
    /// the displayed scale instead of continuing the old zoom. Bounds cannot leave a tail.
    #[test]
    fn wheel_motion_accumulates_reverses_and_clamps() {
        let mut camera = Camera::default();
        camera.wheel_target(0.16, Vec2::ZERO, Navigation::default());
        camera.advance_zoom(1. / 60.);
        camera.wheel_target(0.16, Vec2::ZERO, Navigation::default());
        assert!((camera.wheel_zoom.as_ref().unwrap().target - 0.32_f32.exp()).abs() < 1e-6);
        let before = camera.zoom;
        camera.wheel_target(-0.16, Vec2::ZERO, Navigation::default());
        camera.advance_zoom(1. / 60.);
        assert!(camera.zoom < before);
        for (zoom, delta) in [(MAX_ZOOM, 0.16), (MIN_ZOOM, -0.16)] {
            camera.zoom = zoom;
            camera.wheel_target(delta, Vec2::ZERO, Navigation::default());
            assert!(camera.wheel_zoom.is_none());
        }
    }

    /// Splits and saved arrangements start from the visible transform, with no queued
    /// wheel movement. Explicit centering and Fit discard that transient authority too.
    #[test]
    fn wheel_motion_is_not_saved_or_inherited_by_another_view() {
        let mut camera = Camera::default();
        camera.wheel_target(0.32, vec2(50., 30.), Navigation::default());
        camera.advance_zoom(1. / 60.);
        let restored = Camera::from_state(&camera.saved_state());
        assert_eq!(restored.zoom, camera.zoom);
        assert!(restored.wheel_zoom.is_none());
        let fork = camera.fork_navigation();
        assert_eq!(fork.zoom, camera.zoom);
        assert!(camera.wheel_zoom.is_none() && fork.wheel_zoom.is_none());
        camera.wheel_target(0.32, Vec2::ZERO, Navigation::default());
        camera.request_fit();
        assert!(camera.wheel_zoom.is_none());
        camera.wheel_target(0.32, Vec2::ZERO, Navigation::default());
        camera.center_on(Point { x_nm: 0, y_nm: 0 });
        assert!(camera.wheel_zoom.is_none());
    }

    fn scroll(y: f32, command: bool) -> Event {
        let modifiers = if command { egui::Modifiers::COMMAND } else { egui::Modifiers::NONE };
        Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, y),
            modifiers,
            phase: egui::TouchPhase::Move,
        }
    }

    #[test]
    fn default_navigation_zooms_with_the_wheel() {
        let input = wheel(&[scroll(50.0, false)], 500.0, Navigation::default());
        assert!(input.zoom > 0.0);
        assert_eq!(input.pan, Vec2::ZERO);
    }

    #[test]
    fn reverse_and_speed_change_wheel_zoom_but_not_pinch() {
        let base = wheel(&[scroll(50.0, false)], 500.0, Navigation::default()).zoom;
        let reversed = Navigation { reverse_zoom: true, ..Navigation::default() };
        assert_eq!(wheel(&[scroll(50.0, false)], 500.0, reversed).zoom, -base);
        let fast = Navigation { zoom_speed_percent: 200, ..Navigation::default() };
        assert!((wheel(&[scroll(50.0, false)], 500.0, fast).zoom - 2.0 * base).abs() < 1e-6);
        let pinch = [Event::Zoom(1.5)];
        assert_eq!(wheel(&pinch, 500.0, reversed).pinch, 1.5_f32.ln());
        assert_eq!(wheel(&pinch, 500.0, reversed).pinch, wheel(&pinch, 500.0, Navigation::default()).pinch);
    }

    #[test]
    fn panning_scroll_moves_the_view_and_ctrl_still_zooms() {
        let pan = Navigation { scroll: ScrollAction::Pan, ..Navigation::default() };
        let moved = wheel(&[scroll(-30.0, false)], 500.0, pan);
        assert_eq!((moved.zoom, moved.pan), (0.0, vec2(0.0, -30.0)));
        assert!(wheel(&[scroll(30.0, true)], 500.0, pan).zoom > 0.0);
    }
    /// Newly displayed panels can settle over several passes. Center once against stable
    /// geometry, while a subsequent explicit camera move cancels the deferred request.
    #[test]
    fn browser_center_waits_for_panel_geometry_and_expires_after_navigation() {
        let mut camera = Camera::default();
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(700., 800.));
        let first = canvas.shrink2(vec2(220., 100.));
        let settled = first.translate(vec2(0., -3.));
        let target = Point { x_nm: 127_000_000, y_nm: 25_400_000 };
        camera.request_center(target);
        assert!(camera.set_uncovered(canvas, first));
        assert!(camera.set_uncovered(canvas, settled));
        assert!(!camera.set_uncovered(canvas, settled));
        assert_eq!(camera.center(), target);
        camera.request_center(target);
        assert!(camera.set_uncovered(canvas, first));
        camera.center_on(Point { x_nm: 0, y_nm: 0 });
        let before = camera.screen(target, canvas);
        assert!(!camera.set_uncovered(canvas, settled));
        assert_eq!(camera.screen(target, canvas), before);
    }

    /// A Browser frame request keeps its model-space extent, so it frames against the panel
    /// geometry that settles after the request rather than the geometry it was made with, and
    /// explicit navigation before then cancels it. Empty bounds request nothing.
    #[test]
    fn browser_frame_uses_settled_geometry_and_expires_after_navigation() {
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(700., 800.));
        let old = canvas.shrink2(vec2(20., 20.));
        let settled = canvas.shrink2(vec2(220., 100.)).translate(vec2(120., 0.));
        let corners = [Point { x_nm: 10_000_000, y_nm: -5_000_000 }, Point { x_nm: 20_000_000, y_nm: 5_000_000 }];
        let projected = |camera: &Camera, rect| Rect::from_two_pos(camera.screen(corners[0], rect), camera.screen(corners[1], rect));
        let mut camera = Camera::default();
        camera.set_uncovered(canvas, old);
        assert!(camera.request_frame(projected(&camera, Rect::ZERO)));
        assert!(camera.set_uncovered(canvas, settled));
        assert!(!camera.set_uncovered(canvas, settled));
        let framed = projected(&camera, canvas);
        assert!(settled.contains_rect(framed), "{framed:?} inside {settled:?}");
        assert!(framed.width() > settled.width() / 2.0 || framed.height() > settled.height() / 2.0);

        let mut camera = Camera::default();
        camera.set_uncovered(canvas, settled);
        assert!(camera.request_frame(projected(&camera, Rect::ZERO)));
        let empty = Rect::from_center_size(settled.center(), Vec2::ZERO);
        camera.set_uncovered(canvas, empty);
        assert!(!camera.set_uncovered(canvas, empty));
        assert!(camera.navigation_pending(), "a zero-area canvas keeps the request");
        camera.zoom_step(1);
        let (zoom, offset) = (camera.zoom, camera.offset);
        assert!(!camera.set_uncovered(canvas, settled));
        assert_eq!((camera.zoom, camera.offset), (zoom, offset));
        assert!(!camera.request_frame(Rect::NOTHING));
    }

    #[test]
    fn board_fit_includes_the_full_silkscreen_text_stroke() {
        use pcbcraft_engine::{ADD_DRAWING, INITIALIZE_BOARD_SETUP, Session, board::setup::LayerPurpose};
        use serde_json::json;

        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let layer = session
            .project()
            .unwrap()
            .boards()
            .next()
            .unwrap()
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == LayerPurpose::Silkscreen)
            .unwrap()
            .id;
        let stroke_nm = 3_500_000;
        for x_nm in [0, 55_000_000] {
            session
                .apply(
                    ADD_DRAWING,
                    &json!({
                        "layer":layer,"points":[{"x_nm":x_nm,"y_nm":0}],"closed":false,"stroke_nm":stroke_nm,
                        "text":{"content":"H","height_nm":7_000_000,"width_nm":7_000_000,
                            "rotation_mdeg":0,"horizontal":"start","vertical":"top","mirrored":false},
                        "expected_revision":session.revision()
                    }),
                )
                .unwrap();
        }
        let board = session.project().unwrap().boards().next().unwrap();
        let xs: Vec<_> = board.drawings().iter().flat_map(|drawing| drawing.text_paths().into_iter().flatten().map(|p| p.x_nm)).collect();
        let ink_width = (xs.iter().max().unwrap() - xs.iter().min().unwrap() + stroke_nm) as f32;
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(800., 600.));
        let mut camera = Camera::default();
        camera.request_fit();
        let mut output = egui::Context::default().run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
            let response = ui.allocate_rect(rect, egui::Sense::hover());
            let mut nav_toggle = crate::nav_mode::NavToggleState::default();
            camera.navigate_board(&response, rect, board, false, Navigation::default(), &mut nav_toggle, false);
        });
        output.textures_delta.clear();
        let margin = theme::SCHEMATIC_FIT_MARGIN * 2.;
        let expected = (rect.width() - margin) / (ink_width * theme::SCHEMATIC_GRID_SPACING / GRID_NM as f32 + margin);
        assert!((camera.zoom - expected).abs() < 0.0001, "zoom {} should frame the complete ink at {expected}", camera.zoom);
    }

    /// Fit brings a free text note that lies beyond the paper fully into view, lettering included.
    #[test]
    fn fit_includes_a_text_note_beyond_the_paper() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let mut session = pcbcraft_engine::Session::default();
        session.execute("project.new", &serde_json::json!({"name": "Notes"})).unwrap();
        let [_, max] = session.project().unwrap().page().unwrap().corners();
        let x_nm = max.x_nm + 20 * pcbcraft_engine::schematic::GRID_NM;
        let note = serde_json::json!({"text":"Beyond the paper","x_nm":x_nm,"y_nm":max.y_nm,"expected_revision":session.revision()});
        session.execute(pcbcraft_engine::sheet_text::ADD, &note).unwrap();
        let mut camera = Camera::default();
        camera.fit(&session.snapshot().unwrap(), rect);
        for corner in crate::sheet_text::extent(&session.project().unwrap().texts()[0]) {
            assert!(rect.contains(camera.screen(corner, rect)), "{corner:?} stays outside {rect:?} after Fit");
        }
    }

    /// A counterpart pad frames only the copper lands its receiving view shows. The drilled pad
    /// has a 0.5 mm land on its mounting (Top) layer and a 20 mm land on the opposite (Bottom)
    /// layer that reaches 19.5 mm to the right. With Bottom hidden only the Top land and the
    /// drill are framed; with every layer shown both lands are, as DRC framing does.
    #[test]
    fn counterpart_pad_bounds_skip_lands_on_hidden_copper_layers() {
        use pcbcraft_engine::board::{
            definition::{CopperBinding, PadShape},
            padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack},
            setup::{LayerPurpose, Side},
        };
        use serde_json::json;
        use std::collections::BTreeSet;

        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let mut definition = (*session.libraries().footprint("basic-components", "resistor-0402", 4).unwrap()).clone();
        definition.format = "pcbcraft-footprint/21".into();
        definition.library = "parts-demo".into();
        definition.id = "offset-lands".into();
        definition.revision = 1;
        let land = |width_nm, dx_nm| LayerFeature::Shape {
            land: OffsetLand {
                geometry: LandGeometry { width_nm, height_nm: 1_000_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
                offset: Point { x_nm: dx_nm, y_nm: 0 },
            },
        };
        let pad = &mut definition.pads[0];
        pad.center = Point { x_nm: -10_000_000, y_nm: 0 };
        pad.width_nm = 1_000_000;
        pad.height_nm = 1_000_000;
        pad.corner_radius_nm = 0;
        pad.shape = PadShape::Rectangle;
        pad.copper = CopperBinding::AllCopper;
        pad.drill_nm = Some(300_000);
        pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![
                CopperOverride { layer: CopperSelector::Mounting, feature: land(500_000, 0) },
                CopperOverride { layer: CopperSelector::Opposite, feature: land(20_000_000, 9_500_000) },
            ],
            ..PadStack::default()
        }));
        definition.pads[1].center = Point { x_nm: 30_000_000, y_nm: 0 };
        let documents = pcbcraft_engine::library::sources::Documents::from([
            ("library.json".into(), include_str!("../../../examples/native-parts/library.json").into()),
            ("footprints/offset-lands.json".into(), serde_json::to_string(&definition).unwrap()),
        ]);
        session.execute("library.load_source", &json!({"source":"offset-lands","documents":documents})).unwrap();
        session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let component = session.project().unwrap().components().next().unwrap().id();
        session
            .apply(
                pcbcraft_engine::ASSIGN_FOOTPRINT,
                &json!({
                    "component":component,"library":"parts-demo","definition":"offset-lands","definition_revision":1,
                    "mapping":{"1":"1","2":"2"},"expected_revision":session.revision()
                }),
            )
            .unwrap();
        session
            .apply(
                pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        let fp = board.footprint_ids().next().unwrap();
        let center = board.footprint(&fp).unwrap().pads.iter().find(|pad| pad.number == "1").unwrap().center;
        let layers = board.setup().unwrap().layers();
        let bottom = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Back)).unwrap().id.to_string();
        let camera = Camera::board();
        let at = |dx_nm: i64| camera.screen(Point { x_nm: center.x_nm + dx_nm, y_nm: center.y_nm }, Rect::ZERO);
        let pads = [format!("{fp}:1")];

        let shown = camera.counterpart_pad_bounds(board, &pads, &BTreeSet::from([bottom]));
        assert!(shown.contains(at(0)), "the shown Top land is framed: {shown:?}");
        assert!(!shown.contains(at(5_000_000)), "the hidden Bottom land is not framed: {shown:?}");
        let all = camera.counterpart_pad_bounds(board, &pads, &BTreeSet::new());
        assert!(all.contains(at(19_000_000)), "every shown land is framed: {all:?}");
    }

    #[test]
    fn visible_bounds_nm_tracks_zoom_and_mirroring() {
        let mut camera = Camera::board();
        assert_eq!(camera.visible_bounds_nm(), None, "unpainted camera has no visible bounds");

        let canvas = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let uncovered = Rect::from_min_size(pos2(100.0, 50.0), vec2(400.0, 300.0));
        camera.set_uncovered(canvas, uncovered);
        let wide = camera.visible_bounds_nm().expect("painted camera reports visible bounds");
        assert!(wide[0].x_nm < wide[1].x_nm && wide[0].y_nm < wide[1].y_nm);

        camera.zoom_step(4);
        let zoomed = camera.visible_bounds_nm().expect("zoomed camera reports visible bounds");
        assert!(
            (zoomed[1].x_nm - zoomed[0].x_nm) < (wide[1].x_nm - wide[0].x_nm),
            "zooming in shrinks visible width: wide={wide:?} zoomed={zoomed:?}"
        );
        assert!(
            (zoomed[1].y_nm - zoomed[0].y_nm) < (wide[1].y_nm - wide[0].y_nm),
            "zooming in shrinks visible height: wide={wide:?} zoomed={zoomed:?}"
        );

        camera.set_mirrored(true);
        let mirrored = camera.visible_bounds_nm().expect("mirrored camera reports visible bounds");
        assert!(mirrored[0].x_nm < mirrored[1].x_nm && mirrored[0].y_nm < mirrored[1].y_nm);
        let a = camera.unsnapped(uncovered.min, canvas);
        let b = camera.unsnapped(uncovered.max, canvas);
        assert_eq!(mirrored[0].x_nm, a.x_nm.min(b.x_nm));
        assert_eq!(mirrored[1].x_nm, a.x_nm.max(b.x_nm));
        assert_eq!(mirrored[0].y_nm, a.y_nm.min(b.y_nm));
        assert_eq!(mirrored[1].y_nm, a.y_nm.max(b.y_nm));
    }
}
