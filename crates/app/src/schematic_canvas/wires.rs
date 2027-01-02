use egui::{Color32, Painter, PointerButton, Pos2, Rect, Response, Shape, Stroke};
use pcbcraft_chrome::{Tokens, theme};
use pcbcraft_engine::{
    Project,
    nets::Appearance,
    schematic::{GRID_NM, Point, SymbolPlacement, Wire, WireEndpoint, orthogonal_path},
    wire::{Anchor, Reshape},
};

use super::Camera;
use std::cell::RefCell;
use std::rc::Rc;

mod departure;
mod preview_cache;
mod targets;
pub(crate) use preview_cache::{PreviewCache, PreviewKey};

#[cfg(test)]
mod tests;

/// Extra screen-space width painted on each side of emphasized wire ink. Because strokes are
/// screen-space, the outline stays visible at every zoom level.
const EMPHASIS_HALO: f32 = 2.0;

/// Keep a quarter-width active border on each side at every zoom, with a screen-space
/// visibility floor so antialiasing cannot consume the selection cue at overview scale.
fn active_outline_width(width: f32) -> f32 {
    width + 2.0 * (width * 0.25).max(2.0)
}

/// Resolve the saved net ink independently of selection or cross-probe emphasis.
fn wire_color(appearance: Option<&Appearance>) -> Color32 {
    appearance.and_then(|appearance| appearance.color).map_or(Tokens::drawing().schematic_wire, |rgb| Color32::from_rgb(rgb[0], rgb[1], rgb[2]))
}

/// The derived wire appearance map for one snapshot, shared by `Rc` so a cache hit copies only a
/// reference, never the project-wide map.
pub(crate) type Appearances = Rc<std::collections::BTreeMap<String, Appearance>>;

/// Uncommitted route corners and elbow preference; this never changes a project snapshot.
#[derive(Debug)]
pub(crate) struct Draft {
    corners: Vec<Vec<Point>>,
    target_cache: RefCell<targets::Cache>,
    /// Last wire-appearance derivation, reused across camera-only repaints of the same snapshot.
    appearance_cache: RefCell<AppearanceCache>,
    pub(crate) horizontal_first: bool,
    /// Enter was pressed this frame: finish the wire, or place the item that follows the pointer.
    pub(crate) finish_requested: bool,
    /// Set for one frame when the Draw wire shortcut (W) was pressed, so the canvas treats it as
    /// a primary click at the hovered pointer. `begin_wire` and the owner, after the canvas
    /// frame, clear it.
    pub(crate) click_requested: Option<KeyClick>,
}

/// How a Draw wire shortcut press acts on the schematic canvas during its frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyClick {
    /// W armed the Wire tool with no tool active. Over a spot where a plain click would start a
    /// wire (pin lead, open wire end or label anchor) the wire starts there; elsewhere the tool
    /// only stays armed.
    Idle,
    /// W was pressed with the Wire tool already active: it acts as a primary click at the pointer,
    /// starting a wire, placing a corner or ending the wire on a target exactly as that click would.
    Wire,
}

/// One view's derived wire appearances, tied to the immutable snapshot they came from. Keeping
/// a cloned snapshot alive also keeps its wire collection address from being reused by a later
/// snapshot, so identity cannot accidentally hit a stale result. The map itself is reference
/// counted: committed hits and safe preview borrows share one allocation.
#[derive(Debug, Default)]
struct AppearanceCache {
    snapshot: Option<Project>,
    revision: u64,
    appearances: Appearances,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            target_cache: RefCell::default(),
            appearance_cache: RefCell::default(),
            corners: Vec::new(),
            horizontal_first: true,
            finish_requested: false,
            click_requested: None,
        }
    }
}

impl Draft {
    /// Resolve wire appearance overrides for one paint. The last derivation is reused when
    /// `project` is still the same immutable snapshot at the same revision, so camera-only
    /// repaints skip rebuilding the electrical graph. A committed hit returns a clone of the
    /// reference-counted map, not a copy of its entries. A preview borrows that same map when its
    /// wire identities and endpoints are unchanged: the net registry cannot move without a
    /// revision change, so net-wide appearances cannot differ. Previews that really do change
    /// topology are derived fresh and are never stored in the committed cache. The engine's
    /// no-override fast path inside `wire_appearances()` is preserved on every miss.
    pub(crate) fn appearances(&self, project: &Project, revision: u64, preview: bool) -> Appearances {
        let cache = self.appearance_cache.borrow();
        if cache.revision == revision
            && cache
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| std::ptr::eq(snapshot.wires(), project.wires()) || (preview && same_appearance_basis(snapshot, project)))
        {
            return Rc::clone(&cache.appearances);
        }
        drop(cache);
        let appearances = Rc::new(project.wire_appearances().unwrap_or_default());
        if !preview {
            let mut cache = self.appearance_cache.borrow_mut();
            cache.snapshot = Some(project.clone());
            cache.revision = revision;
            cache.appearances = Rc::clone(&appearances);
        }
        appearances
    }

    /// Resolve the frozen corners and current leg, retracting self-overlap with the same
    /// normalization as commit when enabled. Invalid or overly complex previews are refused.
    pub(crate) fn path(&self, from: Point, to: Point, auto_heal: bool) -> Option<Vec<Point>> {
        let previous = self.corners.last().cloned().unwrap_or_else(|| vec![from]);
        let path = orthogonal_path(previous.into_iter().chain(std::iter::once(to)), self.horizontal_first);
        if auto_heal { pcbcraft_engine::wire::normalized_path(&path).ok() } else { Some(path) }
    }

    /// Freeze a clicked corner if the resulting route fits the shared command's bound.
    pub(crate) fn corner(&mut self, from: Point, to: Point, auto_heal: bool) -> bool {
        let Some(path) = self.path(from, to, auto_heal) else { return false };
        if path.len() < 2 || path.len() > pcbcraft_engine::wire::MAX_BENDS + 2 {
            return false;
        }
        if self.corners.last() != Some(&path) {
            self.corners.push(path);
        }
        true
    }

    /// Remove the last clicked corner; false means the caller should clear the starting point.
    pub(crate) fn back(&mut self) -> bool {
        self.corners.pop().is_some()
    }

    /// Already-fixed wire vertices frozen by earlier clicks in this in-progress wire draft.
    pub(crate) fn fixed_prefix(&self) -> Option<&[Point]> {
        self.corners.last().map(Vec::as_slice)
    }
}

/// Whether a transient preview keeps the wire identities and endpoints that decide net-wide
/// appearance. A reshape that only moves corners rebuilds the wire collection but keeps every
/// endpoint identity, so the committed map still describes it. Net registry edits bump the
/// revision, so at one revision equal endpoints are enough to borrow the committed derivation.
/// Junction positions are checked too: a drag that slides a shared endpoint moves a junction and
/// can regroup electrical nets, so it must derive a fresh map instead of borrowing.
fn same_appearance_basis(committed: &Project, preview: &Project) -> bool {
    let (before, after) = (committed.wires(), preview.wires());
    before.len() == after.len()
        && before.iter().zip(after).all(|(old, new)| old.id() == new.id() && old.endpoints() == new.endpoints())
        && committed.junctions().eq(preview.junctions())
}

/// A reshape grabbed on a wire: what moves, the model point grabbed, and the snapped
/// pointer at the press. The grabbed point moves by the snapped pointer's travel, so a wire off
/// the grid stays off it by the same amount, as group moves do. Only a leg or corner that is off
/// the grid while both ends of its wire are on it lands on the grid (see [`strays`]).
#[derive(Clone, Debug)]
pub(crate) struct ReshapeDrag {
    /// The wire used to grab the handle, including junctions shared by several routes.
    pub(crate) wire: String,
    pub(crate) edit: Reshape,
    pub(crate) grabbed: Point,
    /// A drag picked through an X retains marker selection rather than selecting its owner.
    pub(crate) marker: Option<pcbcraft_engine::no_connect::WireTarget>,
    /// A connected segment's orientation constrains its travel. Detached straight pieces
    /// have no axis constraint, like corners and free-end handles.
    horizontal: Option<bool>,
    origin: Point,
    /// The axes, x then y, on which the drag brings a stray leg or corner onto the grid.
    onto_grid: [bool; 2],
    /// G/context pickup finishes on a click; pointer dragging finishes on its held release.
    pub(crate) pickup: bool,
    /// Transient suppression of contacts occupied when a detached straight piece is grabbed.
    departure: std::rc::Rc<RefCell<departure::Departure>>,
}

impl ReshapeDrag {
    /// Capture geometry and the departure guard only after an unambiguous handle is picked.
    fn new(project: &Project, wire: &str, edit: Reshape, grabbed: Point, horizontal: Option<bool>, origin: Point) -> Self {
        let departure = std::rc::Rc::new(RefCell::new(departure::Departure::new(project, wire, &edit)));
        let onto_grid = strays(project, wire, &edit, grabbed, horizontal);
        Self { wire: wire.to_owned(), edit, grabbed, marker: None, horizontal, origin, onto_grid, pickup: false, departure }
    }

    /// Resolve a drag destination using drawing's unambiguous pin/junction hit test for a
    /// movable endpoint. Other handles and empty space keep their snapped pointer travel.
    /// The source itself is never an attachment target; coincident candidates cancel the drop.
    /// Straight free pieces release their original-contact guard only after leaving its hit region.
    pub(crate) fn destination(&self, project: &Project, camera: &Camera, rect: Rect, pointer: Pos2) -> Option<Anchor> {
        if !rect.contains(pointer) {
            return None;
        }
        let point = self.target(camera.snap(pointer, rect));
        if !super::valid_position(point) {
            return None;
        }
        self.departure.borrow_mut().update(camera, rect, self.grabbed, point);
        if let Reshape::Junction(id) = self.edit {
            let suppressed = self.departure.borrow().suppressed_wires();
            let suppressed_pins = self.departure.borrow().suppressed_nodes();
            let anchor = targets::Targets::new(project, camera, rect).anchor_excluding(
                camera,
                rect,
                pointer,
                Some(WireEndpoint::Junction(id)),
                true,
                &suppressed,
                &suppressed_pins,
            )?;
            if !matches!(anchor, Anchor::Free(_)) {
                return Some(anchor);
            }
        }
        Some(Anchor::Free(point))
    }

    /// Validate a disposable preview with the same engine operation used on release.
    /// Junction handles use explicit targets; straight pieces can join exact end contacts after
    /// departure. Invalid geometry or ambiguous topology yields no preview.
    pub(crate) fn preview(&self, project: &Project, to: Anchor, revision: u64, auto_heal: bool) -> Option<Project> {
        match (&self.edit, to) {
            (Reshape::Junction(id), Anchor::Existing(_) | Anchor::Split { .. }) => project.attached(*id, to, revision, auto_heal).ok(),
            (_, Anchor::Free(point)) => project
                .reshaped(&self.edit, point)
                .and_then(|next| next.healed_with_connections(project, revision, auto_heal, &self.connection_ends()))
                .ok(),
            _ => None,
        }
    }

    /// Free ends eligible for exact wire contact on this drop. Original contacts are withheld
    /// until that end has left their hit region; returning later can deliberately reconnect.
    pub(crate) fn connection_ends(&self) -> Vec<u64> {
        if matches!(self.edit, Reshape::Segment { .. }) { self.departure.borrow().connection_ends() } else { Vec::new() }
    }

    /// Where the grabbed point goes with the pointer snapped at `pointer`: moved by the snapped
    /// travel, less the part of a grid step by which a stray leg or corner is off the grid.
    /// Connected segments move across their direction; detached pieces move in both axes.
    pub(crate) fn target(&self, pointer: Point) -> Point {
        let shift = |grabbed: i64, now: i64, then: i64, onto_grid: bool| {
            let offset = grabbed.saturating_sub(then);
            now.saturating_add(if onto_grid { offset / GRID_NM * GRID_NM } else { offset })
        };
        let [x, y] = self.onto_grid;
        let mut to = Point {
            x_nm: shift(self.grabbed.x_nm, pointer.x_nm, self.origin.x_nm, x),
            y_nm: shift(self.grabbed.y_nm, pointer.y_nm, self.origin.y_nm, y),
        };
        match self.horizontal {
            Some(true) => to.x_nm = self.grabbed.x_nm,
            Some(false) => to.y_nm = self.grabbed.y_nm,
            None => {}
        }
        to
    }
}

/// The axes, x then y, on which a grabbed leg or corner is off the grid while both ends of its wire
/// are on it, as an automatic route's middle leg is between ends an odd number of steps apart.
/// A wire whose own ends are off the grid keeps its offset, so it stays in line with its pins. A
/// leg strays only across its direction; free ends, junctions and detached pieces never do.
fn strays(project: &Project, wire: &str, edit: &Reshape, grabbed: Point, horizontal: Option<bool>) -> [bool; 2] {
    let axes = match (edit, horizontal) {
        (Reshape::Corner { .. }, _) => [true, true],
        (Reshape::Segment { .. }, Some(horizontal)) => [!horizontal, horizontal],
        (Reshape::Segment { .. }, None) | (Reshape::Junction(_), _) => return [false, false],
    };
    let Some(wire) = project.wires().iter().find(|candidate| candidate.id() == wire) else {
        return [false, false];
    };
    let ends = wire.endpoints().map(|end| project.endpoint_position(end));
    let on_grid = |nm: i64| nm % GRID_NM == 0;
    let stray = |along: fn(Point) -> i64| !on_grid(along(grabbed)) && ends.iter().all(|end| end.is_some_and(|end| on_grid(along(end))));
    [axes[0] && stray(|point| point.x_nm), axes[1] && stray(|point| point.y_nm)]
}

/// A wire-end X is a handle for its owning junction. Capture the existing reshape operation,
/// retaining exact identity and grab offset; unknown, unmarked or foreign-sheet targets fail.
pub(super) fn marker_drag(project: &Project, marker: pcbcraft_engine::no_connect::WireTarget, origin: Point) -> Option<ReshapeDrag> {
    let end = marker.endpoint()?;
    if !project.has_no_connect_attachment(&pcbcraft_engine::no_connect::Attachment::WireEnd(marker.clone())) {
        return None;
    }
    let WireEndpoint::Junction(id) = end else {
        return None;
    };
    let point = project.endpoint_position(end)?;
    let wire = project.wires().iter().find(|wire| wire.endpoints().contains(&end))?;
    let mut drag = ReshapeDrag::new(project, &wire.id(), Reshape::Junction(id), point, None, origin);
    drag.marker = Some(marker);
    Some(drag)
}

/// What a press at `pointer` grabs on `wire`: one of its free ends or
/// junctions, then an interior corner, then a leg, each within the pin hit radius (the wire
/// stroke radius for legs). Pins can't be dragged off their parts, so terminal ends grab
/// nothing. `origin` is the snapped press point. `None` when nothing of that wire is there.
pub(super) fn reshape_at(
    project: &Project,
    camera: &Camera,
    rect: Rect,
    wire: &str,
    pointer: Pos2,
    origin: Point,
    appearances: &Appearances,
) -> Option<ReshapeDrag> {
    let found = project.wires().iter().find(|candidate| candidate.id() == wire)?;
    let route = project.wire_path(found);
    let near = |point: Point| camera.screen(point, rect).distance(pointer) <= theme::SCHEMATIC_HANDLE_HIT_RADIUS;
    let drag = |edit: Reshape, grabbed: Point, horizontal: Option<bool>| ReshapeDrag::new(project, wire, edit, grabbed, horizontal, origin);
    for end in found.endpoints() {
        if let WireEndpoint::Junction(id) = end
            && let Some(point) = project.endpoint_position(end)
            && near(point)
        {
            return Some(drag(Reshape::Junction(id), point, None));
        }
    }
    if let Some(&corner) = route.get(1..route.len().saturating_sub(1)).unwrap_or_default().iter().find(|&&corner| near(corner)) {
        return Some(drag(Reshape::Corner { wire: wire.to_owned(), at: corner }, corner, None));
    }
    let leg = leg_at(project, camera, rect, pointer, 0, appearances).filter(|leg| leg.wire == wire)?;
    let (a, b) = (leg.route[leg.leg], leg.route[leg.leg + 1]);
    let at = leg.inside();
    let constraint = (!project.wire_moves_freely(wire)).then_some(a.y_nm == b.y_nm);
    Some(drag(Reshape::Segment { wire: wire.to_owned(), at }, at, constraint))
}

/// Pick the nearest free endpoint, junction or corner across all wires using the node hit area,
/// without requiring a prior stroke selection. Several routes sharing one junction are one
/// handle; tied distinct identities are ambiguous and cannot start a move. Pins stay on parts.
pub(super) fn handle_at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, origin: Point) -> Result<Option<ReshapeDrag>, ()> {
    let mut best: Option<(String, Reshape, Point, f32)> = None;
    let mut ambiguous = false;
    let mut consider = |wire: &str, edit: Reshape, point: Point| {
        let distance = camera.screen(point, rect).distance_sq(pointer);
        if distance > theme::SCHEMATIC_PIN_HIT_RADIUS.powi(2) {
            return;
        }
        if let Some((_, previous, _, nearest)) = &best {
            if (distance - nearest).abs() < 0.01 {
                ambiguous |= previous != &edit;
                return;
            }
            if distance > *nearest {
                return;
            }
        }
        best = Some((wire.to_owned(), edit, point, distance));
        ambiguous = false;
    };
    for wire in project.wires() {
        let id = wire.id();
        for end in wire.endpoints() {
            if let WireEndpoint::Junction(junction) = end
                && let Some(point) = project.endpoint_position(end)
            {
                consider(&id, Reshape::Junction(junction), point);
            }
        }
        let route = project.wire_path(wire);
        for &at in route.get(1..route.len().saturating_sub(1)).unwrap_or_default() {
            consider(&id, Reshape::Corner { wire: id.clone(), at }, at);
        }
    }
    if ambiguous {
        return Err(());
    }
    Ok(best.map(|(wire, edit, point, _)| ReshapeDrag::new(project, &wire, edit, point, None, origin)))
}

/// Draw the handles of the selected wire: a square on each interior corner, and an outlined
/// square on each free end or junction it ends on. Terminal ends have none; pins stay on parts.
pub(super) fn paint_handles(
    painter: &Painter,
    rect: Rect,
    project: &Project,
    camera: &Camera,
    wire: &str,
    paper: pcbcraft_chrome::paper::Appearance,
) {
    let tokens = Tokens::drawing();
    let Some(found) = project.wires().iter().find(|candidate| candidate.id() == wire) else {
        return;
    };
    let route = project.wire_path(found);
    let square = |point: Point| Rect::from_center_size(camera.screen(point, rect), egui::Vec2::splat(2.0 * theme::SCHEMATIC_HANDLE_HALF_SIZE));
    for &corner in route.get(1..route.len().saturating_sub(1)).unwrap_or_default() {
        painter.rect_filled(square(corner), 0.0, tokens.accent);
    }
    for end in found.endpoints() {
        if let WireEndpoint::Junction(_) = end
            && let Some(point) = project.endpoint_position(end)
        {
            painter.rect_filled(square(point), 0.0, super::surface_at(project, point, paper));
            painter.rect_stroke(square(point), 0.0, Stroke::new(1.5, tokens.accent), egui::StrokeKind::Middle);
        }
    }
}

/// Effective screen-space strokes for emphasized wire ink, as `(width, color)` pairs painted in
/// order: a wider underlay, then the ink itself. A wire matching its background must use an
/// underlay that differs from its ink, even when both match the theme's text color.
fn emphasis_strokes(color: Color32, width: f32) -> [(f32, Color32); 2] {
    let text = Tokens::drawing().text;
    let outline = if text == color { if egui::Rgba::from(color).intensity() < 0.18 { Color32::WHITE } else { Color32::BLACK } } else { text };
    [(width + 2.0 * EMPHASIS_HALO, outline), (width, color)]
}

/// Whether `color` equals any surface a schematic wire can be drawn on: the canvas, the paper
/// fill, or the surround outside a sheet's page. A route may cross the page edge, so checking all
/// three covers every portion. Under a shared theme the surround differs from the canvas even on a
/// uniform page, so a wire matching only the surround still needs its underlay.
fn matches_any_surface(color: Color32, paper: pcbcraft_chrome::paper::Appearance) -> bool {
    color == paper.canvas || color == paper.fill() || color == paper.surround
}

/// The wider stroke to paint under unselected `ink` that matches a surface it may cross, by the
/// rule for wires ([`matches_any_surface`]), or `None` when the ink needs no cue.
pub(crate) fn surface_underlay(ink: Stroke, paper: pcbcraft_chrome::paper::Appearance) -> Option<Stroke> {
    let [(width, outline), _] = emphasis_strokes(ink.color, ink.width);
    matches_any_surface(ink.color, paper).then(|| Stroke::new(width, outline))
}

/// Keep hatch ink legible across the page boundary, including custom paper colours.
pub(crate) fn hatched_route(painter: &Painter, points: &[Pos2], ink: Stroke, paper: pcbcraft_chrome::paper::Appearance) {
    if points.len() < 2 {
        return;
    }
    if let Some(halo) = surface_underlay(ink, paper) {
        painter.add(egui::Shape::line(points.to_vec(), halo));
    }
    pcbcraft_chrome::preview_style::hatched_polyline(painter, points, false, ink.width, ink.color);
}

/// Paint a model-space polyline with the emphasis underlay and ink from [`emphasis_strokes`].
fn paint_emphasized(painter: &Painter, rect: Rect, camera: &Camera, points: Vec<Point>, color: Color32, width: f32) {
    let [(outline_width, outline_color), (ink_width, ink_color)] = emphasis_strokes(color, width);
    paint_stroke(painter, rect, camera, points.clone(), Stroke::new(outline_width, outline_color));
    paint_stroke(painter, rect, camera, points, Stroke::new(ink_width, ink_color));
}

/// Scale nominal net width with the drawing, retaining a subpixel visibility floor at overview
/// zoom. A saved width is in hundredths of a point at the camera's 100% drawing scale.
fn wire_width(camera: &Camera, appearance: Option<&Appearance>) -> f32 {
    let nominal = appearance
        .and_then(|appearance| appearance.width_cp)
        .map_or(f32::from(pcbcraft_engine::nets::DEFAULT_WIDTH_CP) / 100.0, |cp| f32::from(cp) / 100.0);
    (nominal * camera.zoom()).max(0.75)
}

/// Size the dot from the visible wire width at every zoom level.
fn junction_radius(width: f32) -> f32 {
    let emphasis = (width * 0.75).min(1.25);
    width * theme::SCHEMATIC_JUNCTION_RADIUS_RATIO + emphasis
}

/// Outline active wires without changing their saved ink or width. A surface-colored cue gets
/// a contrasting fallback, while its border remains thin relative to the wire itself.
fn paint_active(
    painter: &Painter,
    rect: Rect,
    camera: &Camera,
    points: Vec<Point>,
    ink: Stroke,
    outline: Color32,
    paper: pcbcraft_chrome::paper::Appearance,
) {
    let outline = if matches_any_surface(outline, paper) { emphasis_strokes(outline, ink.width)[0].1 } else { outline };
    paint_stroke(painter, rect, camera, points.clone(), Stroke::new(active_outline_width(ink.width), outline));
    paint_stroke(painter, rect, camera, points, ink);
}

/// Count the wire ends on each junction and retain one wire to resolve the net's appearance.
/// One end is a free point, two read as a continuous route and three or more get a dot.
pub(super) fn junction_ends(project: &Project) -> std::collections::BTreeMap<u64, (usize, &Wire)> {
    let mut ends = std::collections::BTreeMap::new();
    for wire in project.wires() {
        for endpoint in wire.endpoints() {
            if let WireEndpoint::Junction(id) = endpoint {
                ends.entry(id).and_modify(|(count, _)| *count += 1).or_insert((1, wire));
            }
        }
    }
    ends
}

/// Paint resolved paths, including a disposable symbol move, and free-point markers. As in
/// KiCad, a free point on one wire end is unconnected and drawn as a small open square; where two
/// wire ends meet the route reads as continuous, so nothing is drawn; three or more get a filled
/// junction dot. A pin contributes one connection, including during symbol moves.
/// Local selection takes precedence over a counterpart highlight for the thin outline color;
/// neither changes connectivity or replaces the wire's saved ink and thickness.
/// Ink matching any resolved surface (canvas, paper or surround) gets a contrasting underlay,
/// including when its route crosses the page edge (see [`matches_any_surface`]), so no portion
/// disappears into the background in any paper mode.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    painter: &Painter,
    rect: Rect,
    project: &Project,
    camera: &Camera,
    moved: Option<(SymbolPlacement, Point)>,
    selected: &std::collections::BTreeSet<String>,
    highlighted: &std::collections::BTreeSet<String>,
    net: Option<&std::collections::BTreeSet<WireEndpoint>>,
    appearances: &Appearances,
    paper: pcbcraft_chrome::paper::Appearance,
    hatch_unconfirmed_previews: bool,
    preview_wires: &std::collections::BTreeSet<String>,
) {
    let tokens = Tokens::drawing();
    let preview =
        moved.map(|(symbol, point)| (symbol.terminals(), symbol.unit_definition().pin_positions(point, symbol.turns(), symbol.is_mirrored())));
    let position = |endpoint| {
        if let WireEndpoint::Terminal(pin) = endpoint {
            preview
                .as_ref()
                .and_then(|(terminals, points)| terminals.iter().position(|&terminal| terminal == pin).and_then(|index| points.get(index).copied()))
                .or_else(|| project.terminal_position(pin))
        } else {
            project.endpoint_position(endpoint)
        }
    };
    for wire in project.wires() {
        let [Some(from), Some(to)] = wire.endpoints().map(position) else {
            continue;
        };
        let override_ = appearances.get(&wire.id());
        let is_selected = selected.contains(&wire.id());
        let is_highlighted = highlighted.contains(&wire.id()) || net.is_some_and(|net| net.contains(&wire.endpoints()[0]));
        let color = wire_color(override_);
        let width = wire_width(camera, override_);
        let route = pcbcraft_engine::wire::wire_path(wire, from, to);
        if hatch_unconfirmed_previews && preview_wires.contains(&wire.id()) {
            let screen_pts: Vec<Pos2> = route.into_iter().map(|pt| camera.screen(pt, rect)).collect();
            hatched_route(painter, &screen_pts, Stroke::new(width, color), paper);
            continue;
        }
        // A routed wire can cross the page edge; match against every resolved surface so no
        // portion can vanish into a same-coloured background.
        let matches_surface = matches_any_surface(color, paper);
        if is_selected || is_highlighted {
            paint_active(
                painter,
                rect,
                camera,
                route,
                Stroke::new(width, color),
                if is_selected { tokens.accent } else { tokens.schematic_highlight },
                paper,
            );
        } else if matches_surface {
            paint_emphasized(painter, rect, camera, route, color, width);
        } else {
            paint_stroked_route(painter, rect, camera, route, color, width);
        }
    }
    let paint_dot = |pos: Pos2, wire: &Wire| {
        let appearance = (!appearances.is_empty()).then(|| appearances.get(&wire.id())).flatten();
        let ink = Stroke::new(wire_width(camera, appearance), wire_color(appearance));
        let radius = junction_radius(ink.width);
        let underlay = surface_underlay(ink, paper);
        let outer_radius = underlay.map_or(radius, |stroke| radius + (stroke.width - ink.width) / 2.0);
        if !rect.expand(outer_radius).contains(pos) {
            return;
        }
        if let Some(underlay) = underlay {
            painter.circle_filled(pos, outer_radius, underlay.color);
        }
        painter.circle_filled(pos, radius, ink.color);
    };
    for (pin, wire) in project.pin_junctions() {
        if let Some(point) = position(pin) {
            paint_dot(camera.screen(point, rect), wire);
        }
    }
    let ends = junction_ends(project);
    for (id, point) in project.junctions() {
        let pos = camera.screen(point, rect);
        match ends.get(&id).copied() {
            Some((2, _)) => {}
            // A wire ending on a bus entry is not dangling; the entry draws its own open end.
            None | Some((1, _)) => {
                if rect.contains(pos)
                    && !project.net_labels().iter().any(|label| label.style.contact() && label.at == point)
                    && !project.bus_entry_wire_ends().any(|end| end == point)
                {
                    paint_dangling(painter, pos, tokens.schematic_wire);
                }
            }
            Some((_, wire)) => paint_dot(pos, wire),
        }
    }
}

/// A wire leg captured under a right-click for the wire context menu.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LegTarget {
    pub(crate) wire: String,
    /// The wire's drawn route when the menu opened.
    pub(crate) route: Vec<Point>,
    /// Index of the leg's first point in `route`.
    pub(crate) leg: usize,
    /// The grid point where Slice splits the wire, if the leg has one away from both ends.
    pub(crate) split: Option<Point>,
    /// Whether the captured leg has a corner, pin or shared junction that Break can release.
    pub(crate) breakable: bool,
    /// The junction this leg ends at, and where, when enough wire ends meet there for Detach
    /// Branch. If both ends of a one-leg wire qualify, the end nearer the click.
    pub(crate) junction: Option<(u64, Point)>,
    /// The revision the menu was opened at; an edit after another change is refused.
    pub(crate) revision: u64,
    /// Chosen in the Detach Branch dialog: its junction end is painted as the end that comes free.
    pub(crate) detaching: bool,
}

impl LegTarget {
    /// Rebind a segment after a successful reshape by its new model point. Ambiguous or
    /// collapsed targets return None, so selection can clear without widening Delete's scope.
    pub(crate) fn at_model(project: &Project, wire: &str, at: Point, revision: u64) -> Option<Self> {
        let found = project.wires().iter().find(|candidate| candidate.id() == wire)?;
        let route = project.wire_path(found);
        let contains = |a: Point, b: Point| {
            let between = |a: i64, b: i64, at: i64| a.min(b) < at && at < a.max(b);
            (a.x_nm == b.x_nm && at.x_nm == a.x_nm && between(a.y_nm, b.y_nm, at.y_nm))
                || (a.y_nm == b.y_nm && at.y_nm == a.y_nm && between(a.x_nm, b.x_nm, at.x_nm))
        };
        let mut hits = route.windows(2).enumerate().filter(|(_, pair)| contains(pair[0], pair[1]));
        let leg = hits.next()?.0;
        if hits.next().is_some() || route.contains(&at) {
            return None;
        }
        Some(Self {
            wire: wire.to_owned(),
            route,
            leg,
            split: Some(at),
            breakable: project.wire_segment_can_break(wire, at),
            junction: None,
            revision,
            detaching: false,
        })
    }

    /// The leg of `wire` that ends at `junction`, marked as the branch the Detach Branch dialog
    /// will release. None when the wire is missing or does not end there.
    pub(crate) fn at_junction(project: &Project, wire: &str, junction: u64, revision: u64) -> Option<Self> {
        let found = project.wires().iter().find(|candidate| candidate.id() == wire)?;
        let route = project.wire_path(found);
        let last_leg = route.len().checked_sub(2)?;
        let end = found.endpoints().iter().position(|endpoint| *endpoint == WireEndpoint::Junction(junction))?;
        let (leg, point) = if end == 0 { (0, *route.first()?) } else { (last_leg, *route.last()?) };
        let (a, b) = (*route.get(leg)?, *route.get(leg + 1)?);
        let midpoint = Point { x_nm: a.x_nm + (b.x_nm - a.x_nm) / 2, y_nm: a.y_nm + (b.y_nm - a.y_nm) / 2 };
        Some(Self {
            wire: wire.to_owned(),
            breakable: project.wire_segment_can_break(wire, midpoint),
            route,
            leg,
            split: None,
            junction: Some((junction, point)),
            revision,
            detaching: true,
        })
    }

    /// A point strictly inside the leg, naming it for Break and Delete Segment. Legs join grid points, so
    /// their midpoint is a whole number of nanometers.
    pub(crate) fn inside(&self) -> Point {
        let (a, b) = (self.route[self.leg], self.route[self.leg + 1]);
        Point { x_nm: a.x_nm + (b.x_nm - a.x_nm) / 2, y_nm: a.y_nm + (b.y_nm - a.y_nm) / 2 }
    }
}

/// Paint only the selected leg at its validated movement offset, including both axes for
/// a detached piece. The rest keeps ordinary ink so Delete's scope is visible before use. The
/// accent leg outlines the wire's saved ink and width just like a whole-wire selection. A leg
/// chosen in the Detach Branch dialog also marks its junction end as the end that comes free.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_selected_leg(
    painter: &Painter,
    rect: Rect,
    camera: &Camera,
    leg: &LegTarget,
    offset: Point,
    appearances: &Appearances,
    paper: pcbcraft_chrome::paper::Appearance,
    hatch: bool,
) {
    let points: Vec<Point> =
        leg.route[leg.leg..=leg.leg + 1].iter().map(|point| Point { x_nm: point.x_nm + offset.x_nm, y_nm: point.y_nm + offset.y_nm }).collect();
    let appearance = appearances.get(&leg.wire);
    let width = wire_width(camera, appearance);
    if hatch {
        let screen_pts: Vec<Pos2> = points.into_iter().map(|point| camera.screen(point, rect)).collect();
        hatched_route(painter, &screen_pts, Stroke::new(width, Tokens::drawing().accent), paper);
    } else {
        paint_active(painter, rect, camera, points, Stroke::new(width, wire_color(appearance)), Tokens::drawing().accent, paper);
    }
    if leg.detaching
        && let Some((_, point)) = leg.junction
    {
        let at = Point { x_nm: point.x_nm + offset.x_nm, y_nm: point.y_nm + offset.y_nm };
        paint_dangling(painter, camera.screen(at, rect), Tokens::drawing().accent);
    }
}

/// Find the wire leg nearest the pointer, within the wire hit radius, and the grid point on it
/// where Slice would split: the snapped pointer projected onto the leg, kept away from the
/// route's two ends. A split point at a leg's end uses that corner if it is inside the route.
/// Returns `None` off every wire.
pub(super) fn leg_at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, revision: u64, appearances: &Appearances) -> Option<LegTarget> {
    let id = at(project, camera, rect, pointer, appearances)?;
    let wire = project.wires().iter().find(|wire| wire.id() == id)?;
    let route = project.wire_path(wire);
    let leg = route
        .windows(2)
        .map(|pair| distance_sq(pointer, camera.screen(pair[0], rect), camera.screen(pair[1], rect)))
        .enumerate()
        .min_by(|a, b| a.1.total_cmp(&b.1))?
        .0;
    let (a, b) = (route[leg], route[leg + 1]);
    let snapped = camera.snap(pointer, rect);
    let on_leg = if a.x_nm == b.x_nm {
        Point { x_nm: a.x_nm, y_nm: snapped.y_nm.clamp(a.y_nm.min(b.y_nm), a.y_nm.max(b.y_nm)) }
    } else {
        Point { x_nm: snapped.x_nm.clamp(a.x_nm.min(b.x_nm), a.x_nm.max(b.x_nm)), y_nm: a.y_nm }
    };
    let ends = [route.first().copied(), route.last().copied()];
    let split = (!ends.contains(&Some(on_leg))).then_some(on_leg);
    let midpoint = Point { x_nm: a.x_nm + (b.x_nm - a.x_nm) / 2, y_nm: a.y_nm + (b.y_nm - a.y_nm) / 2 };
    let breakable = project.wire_segment_can_break(&id, midpoint);
    let junction = junction_end(project, wire.endpoints(), &route, leg, |point| camera.screen(point, rect).distance_sq(pointer));
    Some(LegTarget { wire: id, route, leg, split, breakable, junction, revision, detaching: false })
}

/// The junction at an end of `route` that leg `leg` touches, where at least
/// [`pcbcraft_engine::wire::MIN_DETACH_BRANCHES`] wire ends meet, with its point. When both ends
/// qualify, the one with the smaller `distance` wins.
fn junction_end(
    project: &Project,
    endpoints: [WireEndpoint; 2],
    route: &[Point],
    leg: usize,
    distance: impl Fn(Point) -> f32,
) -> Option<(u64, Point)> {
    let last_leg = route.len().checked_sub(2);
    let [from, to] = endpoints;
    let ends = [(leg == 0, from, route.first()), (Some(leg) == last_leg, to, route.last())];
    ends.into_iter()
        .filter_map(|(touches, endpoint, point)| match (touches, endpoint, point) {
            (true, WireEndpoint::Junction(id), Some(point)) if project.junction_degree(id) >= pcbcraft_engine::wire::MIN_DETACH_BRANCHES => {
                Some((id, *point))
            }
            _ => None,
        })
        .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))
}

/// Two selected wires and the crossing their group menu offers to join, captured when the menu
/// opened so the edit names exactly what the designer saw.
#[derive(Clone, Debug)]
pub(crate) struct JoinTarget {
    pub(crate) wires: [String; 2],
    /// Both drawn routes, for the hover preview.
    pub(crate) routes: [Vec<Point>; 2],
    /// The one ordinary crossing within the node hit radius of the right-click, if there is
    /// exactly one.
    pub(crate) at: Option<Point>,
    /// Which nets would join, or why the shared check refuses the join.
    pub(crate) outcome: Result<String, String>,
    /// The revision the menu was opened at; an edit after another change is refused.
    pub(crate) revision: u64,
}

impl JoinTarget {
    /// Capture a join when exactly two wires and nothing else are selected. The right-click must
    /// fall within the node hit radius, in screen points, of exactly one of their crossings: a
    /// click away from every crossing, or near several at a low zoom, is refused rather than
    /// guessed. The engine's own check then decides whether the join is allowed.
    pub(crate) fn at(
        project: &Project,
        camera: &Camera,
        rect: Rect,
        pointer: Pos2,
        selected: &pcbcraft_engine::selection::Selection,
        revision: u64,
    ) -> Option<Self> {
        if selected.len() != 2 || selected.wires.len() != 2 {
            return None;
        }
        let mut ids = selected.wires.iter().cloned();
        let wires = [ids.next()?, ids.next()?];
        let check = |at| project.wire_join(&wires[0], &wires[1], at).map(|join| describe_join(&join.report)).map_err(|error| error.to_string());
        let crossings = project.wire_crossings(&wires[0], &wires[1]);
        let near: Vec<_> =
            crossings.iter().copied().filter(|&point| camera.screen(point, rect).distance(pointer) <= theme::SCHEMATIC_PIN_HIT_RADIUS).collect();
        let (at, outcome) = match near.as_slice() {
            [point] => (Some(*point), check(Some(*point))),
            // No ordinary crossing at all: the shared check says why.
            [] if crossings.is_empty() => (None, check(None)),
            [] => (None, Err("right-click the crossing to join there".to_owned())),
            _ => (None, Err("more than one crossing is under the pointer; zoom in to choose one".to_owned())),
        };
        let route = |id: &str| project.wires().iter().find(|wire| wire.id() == id).map(|wire| project.wire_path(wire)).unwrap_or_default();
        Some(Self { routes: [route(&wires[0]), route(&wires[1])], wires, at, outcome, revision })
    }
}

/// Say in one line which nets a join connects, from the shared command's report.
fn describe_join(report: &serde_json::Value) -> String {
    if report["already_connected"] == true {
        return "Adds a junction; these wires are already on one net".to_owned();
    }
    let net = |net: &serde_json::Value| {
        let pins = net["terminals"].as_u64().unwrap_or_default();
        format!("{} ({pins} {})", net["net"].as_str().unwrap_or_default(), if pins == 1 { "pin" } else { "pins" })
    };
    format!("Joins {} with {} at this crossing", net(&report["nets"][0]), net(&report["nets"][1]))
}

/// Preview a hovered Join at Crossing: both routes in the accent colour and the junction dot
/// the edit will add.
pub(super) fn paint_join_preview(painter: &Painter, rect: Rect, camera: &Camera, join: &JoinTarget) {
    let tokens = Tokens::drawing();
    let width = wire_width(camera, None);
    for route in &join.routes {
        paint_emphasized(painter, rect, camera, route.clone(), tokens.accent, width);
    }
    if let Some(at) = join.at {
        painter.circle_filled(camera.screen(at, rect), junction_radius(width), tokens.accent);
    }
}

/// Squared screen distance from `pointer` to the segment `a`–`b`.
fn distance_sq(pointer: Pos2, a: Pos2, b: Pos2) -> f32 {
    let delta = b - a;
    let t = ((pointer - a).dot(delta) / delta.length_sq().max(f32::EPSILON)).clamp(0.0, 1.0);
    pointer.distance_sq(a + delta * t)
}

/// What the hovered row of a wire's menu will change: the whole route or one leg in the error
/// colour for deletion, a ring where Slice will split it, or the leg in the accent colour with
/// unconnected-end squares where Break will separate it, or at the junction Detach Branch will
/// leave. With no row hovered, the leg under the
/// click is drawn in the accent colour. Previews use a heavier stroke and the same contrasting
/// underlay as selection, so they stand out from a wire styled with that accent or error colour.
pub(super) fn paint_leg_preview(painter: &Painter, rect: Rect, camera: &Camera, target: &LegTarget, hovered: Option<super::WireAction>) {
    let tokens = Tokens::drawing();
    let paint_route = |painter: &Painter, rect: Rect, camera: &Camera, points: Vec<Point>, color: Color32| {
        paint_emphasized(painter, rect, camera, points, color, 2.0 * theme::SCHEMATIC_SYMBOL_STROKE);
    };
    let leg = target.route[target.leg..=target.leg + 1].to_vec();
    match hovered {
        Some(super::WireAction::Delete) => paint_route(painter, rect, camera, target.route.clone(), tokens.error),
        Some(super::WireAction::SelectWire) => paint_route(painter, rect, camera, target.route.clone(), tokens.accent),
        Some(super::WireAction::Heal | super::WireAction::CleanUp) => paint_route(painter, rect, camera, target.route.clone(), tokens.accent),
        Some(super::WireAction::DeleteSegment) => paint_route(painter, rect, camera, leg, tokens.error),
        Some(super::WireAction::Slice) => {
            if let Some(point) = target.split {
                let pos = camera.screen(point, rect);
                painter.circle_stroke(pos, theme::SCHEMATIC_BREAK_MARK_RADIUS, Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, tokens.accent));
            }
        }
        Some(super::WireAction::Break) => {
            paint_route(painter, rect, camera, leg.clone(), tokens.accent);
            for point in leg {
                paint_dangling(painter, camera.screen(point, rect), tokens.accent);
            }
        }
        Some(super::WireAction::DetachBranch) => {
            paint_route(painter, rect, camera, leg, tokens.accent);
            if let Some((_, point)) = target.junction {
                paint_dangling(painter, camera.screen(point, rect), tokens.accent);
            }
        }
        None => paint_route(painter, rect, camera, leg, tokens.accent),
    }
}

/// Pick a connection or free point; Ctrl bypasses the placement grid. Enter/double-click finishes.
/// An unanchored tool waits for a click; Enter only finishes a draft that already has a start.
/// The crosshair tracks the raw pointer while a marker shows the snapped point a click would use.
/// A Draw wire shortcut press flagged as [`KeyClick::Wire`] counts as a primary click at the
/// hovered pointer, unless a text field owns the keyboard or the pointer is off the canvas.
#[allow(clippy::too_many_arguments)]
pub(super) fn pick(
    painter: &Painter,
    rect: Rect,
    response: &Response,
    project: &Project,
    camera: &Camera,
    start: Option<Anchor>,
    draft: &Draft,
    auto_heal: bool,
    revision: u64,
    paper: pcbcraft_chrome::paper::Appearance,
    hatch_unconfirmed_previews: bool,
) -> Option<(Anchor, bool)> {
    let primary = response.clicked_by(PointerButton::Primary);
    let pointer = if primary { response.interact_pointer_pos() } else { response.hover_pos() };
    // W while wiring is a click at the hovered pointer, routed through the same decisions below.
    let keyed = draft.click_requested == Some(KeyClick::Wire) && !painter.ctx().egui_wants_keyboard_input() && pointer.is_some();
    let clicked = primary || keyed;
    let target = preview(painter, rect, project, camera, start, draft, pointer, auto_heal, revision, paper, hatch_unconfirmed_previews);
    if response.hovered()
        && let Some(pointer) = pointer
    {
        let point = target.and_then(|anchor| anchor.position(project)).unwrap_or_else(|| {
            if painter.ctx().input(|input| input.modifiers.ctrl) { camera.unsnapped(pointer, rect) } else { camera.snap(pointer, rect) }
        });
        if target.is_none() && (source_body_at(project, camera, rect, pointer) || source_body_at(project, camera, rect, camera.screen(point, rect))) {
            painter.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
            return None;
        }
        let allowed =
            target.is_none_or(|anchor| draft.target_cache.borrow_mut().get(project, revision, camera, rect).connection_allowed(project, anchor));
        if allowed {
            painter.ctx().set_cursor_icon(egui::CursorIcon::None);
            let connected = target.is_some_and(|anchor| !matches!(anchor, Anchor::Free(_)));
            pcbcraft_chrome::cursor::wire(painter, pointer, camera.screen(point, rect), connected);
        } else {
            painter.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
        }
    }
    let finish = draft.finish_requested || response.double_clicked_by(PointerButton::Primary);
    target.filter(|_| clicked || (start.is_some() && finish)).map(|target| (target, finish))
}

/// Highlight unambiguous endpoints and preview the full route. Read Ctrl each frame so
/// pressing or releasing the grid override updates the target without a pointer move. The
/// accent/error route keeps the emphasis underlay so it reads over a styled wire.
#[allow(clippy::too_many_arguments)]
pub(super) fn preview(
    painter: &Painter,
    rect: Rect,
    project: &Project,
    camera: &Camera,
    start: Option<Anchor>,
    draft: &Draft,
    pointer: Option<Pos2>,
    auto_heal: bool,
    revision: u64,
    paper: pcbcraft_chrome::paper::Appearance,
    hatch_unconfirmed_previews: bool,
) -> Option<Anchor> {
    let tokens = Tokens::drawing();
    let mut cache = draft.target_cache.borrow_mut();
    let targets = cache.get(project, revision, camera, rect);
    let snap_to_grid = !painter.ctx().input(|input| input.modifiers.ctrl);
    let target = pointer.filter(|pos| rect.contains(*pos)).and_then(|at| {
        let anchor = targets.anchor(camera, rect, at, None, snap_to_grid)?;
        // Real pins and existing wire contacts keep priority, even if drawn over a source.
        if matches!(anchor, Anchor::Free(point) if source_body_at(project, camera, rect, at)
            || source_body_at(project, camera, rect, camera.screen(point, rect)))
        {
            return None;
        }
        Some(anchor)
    });
    if let Some(from) = start.and_then(|anchor| anchor.position(project))
        && let Some(to) = target.and_then(|anchor| anchor.position(project))
        && let Some(path) = draft.path(from, to, auto_heal)
    {
        let preview_color = if target.is_some_and(|anchor| targets.connection_allowed(project, anchor)) { tokens.accent } else { tokens.error };
        if hatch_unconfirmed_previews {
            // Already-fixed segments frozen by earlier clicks stay identical to OFF;
            // unconfirmed trailing segments leading to the cursor render hatched.
            let (solid, tail) = draft.fixed_prefix().map(|fixed| split_fixed_prefix(fixed, &path)).unwrap_or_else(|| (Vec::new(), path.clone()));
            if solid.len() >= 2 {
                paint_emphasized(painter, rect, camera, solid, preview_color, theme::SCHEMATIC_SYMBOL_STROKE);
            }
            if tail.len() >= 2 {
                let screen_pts: Vec<Pos2> = tail.iter().map(|pt| camera.screen(*pt, rect)).collect();
                hatched_route(painter, &screen_pts, Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, preview_color), paper);
            }
        } else {
            paint_emphasized(painter, rect, camera, path, preview_color, theme::SCHEMATIC_SYMBOL_STROKE);
        }
    }
    for &(endpoint, pos) in &targets.endpoints {
        let anchor = Anchor::Existing(endpoint);
        if !targets.connection_allowed(project, anchor) {
            continue;
        }
        let active = start == Some(anchor) || target == Some(anchor);
        paint_pin(painter, pos, if active { tokens.schematic_wire } else { tokens.canvas_ink });
    }
    target
}

/// Detect a simulation source body so a wire cannot start from its decorative strokes.
fn source_body_at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2) -> bool {
    project.symbols().iter().any(|symbol| {
        symbol.definition.simulation.as_ref().is_some_and(|binding| binding.model.is_source())
            && super::symbol_contains(symbol, camera.screen(symbol.position, rect), camera.unit_step(), pointer)
    })
}

/// Project visible targets for drawing/dragging. A named marker takes priority at an exact
/// coincident contact, because it deliberately joins those identities; unrelated ties remain ambiguous.
fn endpoints(project: &Project, camera: &Camera, rect: Rect) -> Vec<(WireEndpoint, Pos2)> {
    let mut named = std::collections::BTreeMap::new();
    for label in project.net_labels().iter().filter(|label| label.style.contact()) {
        named.entry((label.at.x_nm, label.at.y_nm)).or_insert(WireEndpoint::NetLabel(label.id));
    }
    for (end, _, at) in project.power_terminals() {
        named.entry((at.x_nm, at.y_nm)).or_insert(end);
    }
    project
        .symbols()
        .iter()
        .flat_map(|symbol| symbol.terminals().into_iter().map(WireEndpoint::Terminal).zip(symbol.pins()))
        .chain(project.hierarchy_endpoints())
        .chain(project.junctions().map(|(id, point)| (WireEndpoint::Junction(id), point)))
        .filter(|(end, at)| named.get(&(at.x_nm, at.y_nm)).is_none_or(|preferred| preferred == end))
        .map(|(endpoint, point)| (endpoint, camera.screen(point, rect)))
        .filter(|(_, pos)| rect.contains(*pos))
        .collect()
}

/// Find the nearest endpoint inside the magnetic radius. Equal-distance identities return
/// an error; an empty hit returns `Ok(None)` so wiring may try a stroke or grid point.
fn nearest_node(endpoints: &[(WireEndpoint, Pos2)], at: Pos2) -> Result<Option<WireEndpoint>, ()> {
    let mut nearest = None;
    let mut distance = theme::SCHEMATIC_PIN_HIT_RADIUS.powi(2);
    let mut ambiguous = false;
    for &(endpoint, pos) in endpoints {
        let candidate = at.distance_sq(pos);
        if candidate < distance {
            nearest = Some(endpoint);
            distance = candidate;
            ambiguous = false;
        } else if candidate == distance && nearest.is_some() {
            ambiguous = true;
        }
    }
    if ambiguous { Err(()) } else { Ok(nearest) }
}

/// Keep the snapped contact identity so new labels can follow a terminal's lead direction.
/// Free placement still falls back to the grid when no unambiguous contact was found.
pub(super) fn label_anchor(
    project: &Project,
    camera: &Camera,
    rect: Rect,
    pointer: Pos2,
    draft: &Draft,
    revision: u64,
    ignore: Option<WireEndpoint>,
) -> Anchor {
    draft
        .target_cache
        .borrow_mut()
        .get(project, revision, camera, rect)
        .anchor(camera, rect, pointer, ignore, true)
        .unwrap_or_else(|| Anchor::Free(camera.snap(pointer, rect)))
}

/// Align the closest pin of any placement template with an explicit contact. Ambiguous
/// equal-distance targets retain grid snapping; no body or library-name special case is used.
#[allow(clippy::too_many_arguments)]
pub(super) fn symbol_position(
    project: &Project,
    definition: &pcbcraft_engine::schematic::SymbolUnit,
    turns: u8,
    camera: &Camera,
    rect: Rect,
    pointer: Pos2,
    draft: &Draft,
    revision: u64,
) -> Point {
    let mut cache = draft.target_cache.borrow_mut();
    let targets = cache.get(project, revision, camera, rect);
    let mut best = None;
    let mut ambiguous = false;
    for pin in definition.pins() {
        let (x, y) = pcbcraft_engine::schematic::rotate(pin.offset.x_nm, pin.offset.y_nm, turns);
        let offset = egui::vec2(x as f32, y as f32) * (camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32);
        let pin_at = pointer + offset;
        let Some(anchor) = targets.anchor(camera, rect, pin_at, None, true).filter(|a| !matches!(a, Anchor::Free(_))) else { continue };
        let Some(at) = anchor.position(project) else { continue };
        let candidate = Point { x_nm: at.x_nm - x, y_nm: at.y_nm - y };
        let distance = camera.screen(at, rect).distance_sq(pin_at);
        match best {
            Some((old, old_distance)) if distance == old_distance && candidate != old => ambiguous = true,
            Some((_, old_distance)) if distance >= old_distance => {}
            _ => {
                best = Some((candidate, distance));
                ambiguous = false;
            }
        }
    }
    if ambiguous { camera.snap(pointer, rect) } else { best.map_or_else(|| camera.snap(pointer, rect), |(at, _)| at) }
}

/// Resolve an unconnected pin or free wire end for automatic starts. Occupied or marked
/// endpoints keep normal selection behavior. W can start at occupied contacts, while marked
/// endpoints require removing their no-connect intent first.
/// Equal-distance nodes are ambiguous and cannot start a connection.
pub(super) fn node_at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, draft: &Draft, revision: u64) -> Option<Anchor> {
    if !rect.contains(pointer) {
        return None;
    }
    draft.target_cache.borrow_mut().get(project, revision, camera, rect).automatic_node(pointer)
}

/// Mark a validated attachment destination using the same pin ring as the wire drawing tool.
pub(super) fn paint_attachment(painter: &Painter, rect: Rect, project: &Project, camera: &Camera, target: Anchor) {
    if let Some(point) = target.position(project) {
        paint_pin(painter, camera.screen(point, rect), Tokens::drawing().accent);
    }
}

/// Return the closest centerline within the visible stroke or minimum picking tolerance.
/// Reuse the canvas appearance map so wide-wire picking does not rebuild connectivity.
pub(super) fn at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, appearances: &Appearances) -> Option<String> {
    project
        .wires()
        .iter()
        .filter_map(|wire| {
            let points: Vec<_> = project.wire_path(wire).into_iter().map(|point| camera.screen(point, rect)).collect();
            let distance = points.windows(2).map(|pair| distance_sq(pointer, pair[0], pair[1])).min_by(f32::total_cmp)?;
            let radius = theme::SCHEMATIC_WIRE_HIT_RADIUS.max(wire_width(camera, appearances.get(&wire.id())) / 2.0);
            (distance <= radius.powi(2)).then(|| (distance, wire.id()))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, id)| id)
}

/// Mark an unconnected wire end with a small open square, as KiCad does.
fn paint_dangling(painter: &Painter, pos: Pos2, color: Color32) {
    let half = theme::SCHEMATIC_DANGLING_HALF_SIZE;
    painter.rect_stroke(Rect::from_center_size(pos, egui::vec2(2.0 * half, 2.0 * half)), 0, Stroke::new(1.0, color), egui::StrokeKind::Middle);
}

/// Mark an explicit connectable endpoint with the shared schematic pin styling.
pub(super) fn paint_pin(painter: &Painter, pos: Pos2, color: Color32) {
    painter.circle_stroke(pos, theme::SCHEMATIC_PIN_RADIUS, Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, color));
}

/// Paint a model-space polyline with an explicit screen-space stroke width.
fn paint_stroked_route(painter: &Painter, rect: Rect, camera: &Camera, points: Vec<Point>, color: Color32, width: f32) {
    paint_stroke(painter, rect, camera, points, Stroke::new(width, color));
}

/// Paint a model-space polyline with `stroke`; fewer than two points paints nothing.
fn paint_stroke(painter: &Painter, rect: Rect, camera: &Camera, points: Vec<Point>, stroke: Stroke) {
    if points.len() >= 2 {
        painter.add(Shape::line(points.into_iter().map(|point| camera.screen(point, rect)).collect(), stroke));
    }
}

/// Partition `path` into `(fixed_prefix, unconfirmed_tail)` against already-clicked corners
/// `fixed`, preserving the split vertex even when `auto_heal` merged a collinear continuation.
fn split_fixed_prefix(fixed: &[Point], path: &[Point]) -> (Vec<Point>, Vec<Point>) {
    if fixed.len() < 2 || path.len() < 2 || fixed[0] != path[0] {
        return (Vec::new(), path.to_vec());
    }
    let matched = fixed.iter().zip(path).take_while(|(a, b)| a == b).count();
    if matched >= fixed.len() {
        return (path[..matched].to_vec(), path[matched - 1..].to_vec());
    }
    if matched >= 1 && matched < path.len() {
        let a = path[matched - 1];
        let b = path[matched];
        let mid = fixed[matched];
        // Healing can shorten the last fixed leg rather than extend it.
        if (a.x_nm == mid.x_nm || a.y_nm == mid.y_nm)
            && (a.x_nm.min(mid.x_nm)..=a.x_nm.max(mid.x_nm)).contains(&b.x_nm)
            && (a.y_nm.min(mid.y_nm)..=a.y_nm.max(mid.y_nm)).contains(&b.y_nm)
        {
            return (path[..=matched].to_vec(), path[matched..].to_vec());
        }
        let on_h = a.y_nm == b.y_nm && mid.y_nm == a.y_nm && ((a.x_nm < mid.x_nm && mid.x_nm < b.x_nm) || (b.x_nm < mid.x_nm && mid.x_nm < a.x_nm));
        let on_v = a.x_nm == b.x_nm && mid.x_nm == a.x_nm && ((a.y_nm < mid.y_nm && mid.y_nm < b.y_nm) || (b.y_nm < mid.y_nm && mid.y_nm < a.y_nm));
        if on_h || on_v {
            let mut solid = path[..matched].to_vec();
            solid.push(mid);
            let mut tail = Vec::with_capacity(path.len() - matched + 1);
            tail.push(mid);
            tail.extend_from_slice(&path[matched..]);
            return (solid, tail);
        }
    }
    if matched >= 2 { (path[..matched].to_vec(), path[matched - 1..].to_vec()) } else { (Vec::new(), path.to_vec()) }
}

#[test]
fn healed_retrace_keeps_the_remaining_wire_solid() {
    let p = |y_nm| Point { x_nm: 0, y_nm };
    let fixed = [p(0), p(10)];
    assert_eq!(split_fixed_prefix(&fixed, &[p(0), p(3)]), (vec![p(0), p(3)], vec![p(3)]));
    assert_eq!(split_fixed_prefix(&fixed, &[p(0), p(13)]), (fixed.to_vec(), vec![p(10), p(13)]));
}
