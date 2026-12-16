//! Interactive differential-pair routing, the canvas half of `pcb.route_pair` (KiCad's Route
//! Differential Pair, hotkey 6). The tool owns only view-local state: the chosen pair, its start
//! pads and the fixed centerline vertices. Every preview is the shared command run as a
//! `dry_run` on the view's copper worker, and Finish submits the same command with
//! `expected_revision`, so the canvas and MCP clients produce the same tracks and one undo step.
//!
//! **Partner pad.** A route starts on a pad of either member of a saved, non-review pair. Its
//! partner is the pad on the other member's net, with copper on the active layer, nearest to the
//! clicked pad: pads of the same footprint first, then any footprint on the board. Two partner
//! pads at exactly the same distance are ambiguous and refused with a status message; starting
//! from the other member's pad resolves it. End pads are found the same way.
//!
//! **Where the pair joins.** The first click after the start pads fixes where the tracks start
//! running together, with one pitch of the pair that leads straight away from the pads, so the
//! pair can turn right after it. Until then the pair starts at the pointer, and each track fans out from its
//! pad to it; `/` switches whether the tracks turn towards each other next to the pads or next
//! to the pair (the command's `start_converge`). Without a choice the command converges at the
//! pads unless that comes too close to other copper.
//!
//! **Centerline.** From the join it follows the pointer with the single-track route's posture:
//! one straight leg and one 45° leg, or a horizontal and a vertical one after Ctrl+/, swapped
//! with `/`. Clicking fixes the vertices up to the pointer; clicking a pad of the pair finishes
//! on that pad and its partner, at their midpoint. Before the join is fixed, such a click routes
//! from the start pads' midpoint. Enter, End or a double-click finishes at the fixed vertices
//! without end pads.
//!
//! **Sideways steps.** With O the next leg keeps the route's direction and steps sideways to the
//! pointer, as one of the command's `sideways_steps`; `/` then takes the step early or late. The
//! vertex moves ahead when the pointer is too near for the bends.
//!
//! **Layer changes.** V (or PgUp/PgDn for front/back copper, as for a single track) places a via
//! pair at the pointer's centerline point and continues on the other layer, as KiCad's pair
//! router does: the point becomes a fixed vertex with a `layer_changes` entry, and the view's
//! active layer follows. The command places and checks the vias, so the canvas and MCP agree.
//! Backspace removes the last vertex together with any via pair on it. The join comes first.
//!
//! **Corner radius.** The ribbon's radius is the command's `corner_radius_nm`: the inner track of
//! each centerline bend gets that radius and the outer one an arc about the same centre. Zero
//! keeps sharp corners. Two keys and the wheel with Alt held step it while the preview is live (see
//! [`radius_step`]); like a typed value, it applies to every corner of the draft.
//!
//! **Grid.** Free centerline points snap to the view's grid laid from the start midpoint, not
//! from the board origin, so a pair leaves pads whose midpoint is off the grid in whole grid
//! steps. A leg whose 45° or straight part would be shorter than half the pair pitch runs
//! without it: such a sliver cannot carry two offset tracks, and at the end pads their fans
//! take up the small offset instead.
use super::planning::Bend;
use super::*;
use pcbcraft_engine::board::round_corners::MAX_RADIUS_NM;
use pcbcraft_engine::board::track::{
    BoardPair, MAX_WIDTH_NM, MIN_WIDTH_NM, PairRole, ROUTE_PAIR, SidewaysStep, pair_centerline, pair_for_membership, run_direction, step_ahead,
};
use pcbcraft_engine::schematic::MAX_CENTER_NM;
use serde_json::Value;

/// How long a change made with a key or the wheel stays at the pointer, in seconds.
const NOTE_S: f64 = 1.2;

/// A pointer this near the route's line goes straight on instead of stepping sideways: one micrometre.
const SMALLEST_STEP_NM: f64 = 1_000.;

/// One pad the pair runs from or to: its `{footprint, pad}` address and centre.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pad {
    footprint: String,
    number: String,
    center: Point,
}

impl Pad {
    /// The command's pad address.
    fn address(&self) -> Value {
        json!({"footprint": self.footprint, "pad": self.number})
    }
}

/// Both pads at one end of the pair.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Ends {
    positive: Pad,
    negative: Pad,
}

impl Ends {
    /// The centerline point between the two pad centres, rounded toward negative infinity.
    fn midpoint(&self) -> Point {
        let (a, b) = (self.positive.center, self.negative.center);
        Point { x_nm: (a.x_nm + b.x_nm).div_euclid(2), y_nm: (a.y_nm + b.y_nm).div_euclid(2) }
    }

    /// Whether `footprint`'s pad `number` is one of these pads.
    fn contains(&self, footprint: &str, number: &str) -> bool {
        [&self.positive, &self.negative].iter().any(|pad| pad.footprint == footprint && pad.number == number)
    }
}

/// A pad under the pointer, with its board net membership.
struct Hit {
    pad: Pad,
    membership: Option<usize>,
}

/// An unfinished pair route captured with its input authority and starting layer.
#[derive(Clone, Debug)]
struct Draft {
    source: ViewInput,
    /// The copper layer the pair starts on, the command's `layer`.
    layer: String,
    /// Via pairs so far: the fixed vertex each sits at and the layer the route continues on,
    /// in increasing vertex order.
    changes: Vec<(usize, String)>,
    /// Grid target before a sideways step extended the last via beyond the pointer.
    via_target: Option<Point>,
    pair: BoardPair,
    start: Ends,
    /// The midpoint of the start pads, then where the pair joins, the end of the coupled stub that
    /// leaves the join (see [`join_stub`]) and the fixed centerline vertices.
    points: Vec<Point>,
    /// Segments between fixed vertices that step sideways, by the index of their first vertex.
    steps: Vec<SidewaysStep>,
    /// The larger class clearance of the two start pads, for the clearance halo.
    clearance_nm: i64,
}

impl Draft {
    /// The fixed vertices and steps extended to `to`: [`course_to`], or [`course_from_via`] when the
    /// last vertex has a via pair. Once the join is fixed the course runs from it, so the leg from
    /// the start pads' midpoint to the join is never a bend of the pair.
    fn course_to(&self, to: Point, style: Style, extend: bool) -> (Vec<Point>, Vec<SidewaysStep>) {
        match self.points.split_first() {
            Some((start, from_join)) if !from_join.is_empty() => {
                let (course, steps) = self.course_after_join(to, style, extend);
                (std::iter::once(*start).chain(course).collect(), shifted(&steps, 1))
            }
            _ => course_to(&self.points, &self.steps, to, style, extend),
        }
    }

    /// [`Draft::course_to`] from the join on, with the steps counted from it, as the command gets
    /// it. The whole draft before the join is fixed.
    fn course_after_join(&self, to: Point, style: Style, extend: bool) -> (Vec<Point>, Vec<SidewaysStep>) {
        let at_via = self.changes.last().is_some_and(|(vertex, _)| vertex + 1 == self.points.len());
        let course = if at_via { course_from_via } else { course_to };
        match self.points.split_first() {
            Some((_, from_join)) if !from_join.is_empty() => course(from_join, &shifted(&self.steps, -1), to, style, extend),
            _ => course(&self.points, &self.steps, to, style, extend),
        }
    }

    /// The layer the route is on after its last via pair; the starting layer without one.
    fn current_layer(&self) -> &str {
        self.changes.last().map_or(self.layer.as_str(), |(_, layer)| layer.as_str())
    }

    /// Remove the last fixed vertex and any via pair on it; removing the stub's end removes the
    /// join with it. Returns whether a via pair was removed, so the view can return to the layer
    /// before it.
    fn back_vertex(&mut self) -> bool {
        self.points.pop();
        // The join goes with the coupled stub that leaves it.
        if self.points.len() == 2 {
            self.points.pop();
        }
        let count = self.points.len();
        let before = self.changes.len();
        self.changes.retain(|(at, _)| *at < count);
        if self.changes.len() != before {
            self.via_target = None;
        }
        self.steps.retain(|step| step.at + 1 < count);
        self.changes.len() != before
    }

    /// Place a via pair at the last fixed vertex taking the route to `layer`. A via pair already
    /// there is replaced, and one that would return to the layer before it is removed. Refused
    /// at the start point and at the join, where the pair has no centerline to arrive along.
    fn switch_layer(&mut self, layer: String) -> Result<(), String> {
        let vertex = self
            .points
            .len()
            .checked_sub(1)
            .filter(|vertex| *vertex > 1)
            .ok_or("Move the pointer away from where the pair joins before switching layer; a via pair needs centerline before it.")?;
        if self.changes.last().is_some_and(|(at, _)| *at == vertex) {
            self.changes.pop();
        }
        if self.current_layer() != layer {
            self.changes.push((vertex, layer));
        }
        Ok(())
    }
}

/// Where the centerline goes after its fixed vertices: a free point, or the pads it ends on.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Free(Point),
    Pads(Ends),
}

impl Target {
    /// The centerline's last point for this target.
    fn point(&self) -> Point {
        match self {
            Self::Free(point) => *point,
            Self::Pads(ends) => ends.midpoint(),
        }
    }
}

/// Both tracks of the last validated preview, with the request they answer.
#[derive(Clone, Debug)]
struct Shown {
    params: Value,
    /// Each member's whole path. Painting uses `sections`; tests compare these.
    #[cfg_attr(not(test), allow(dead_code))]
    positive: Vec<Point>,
    #[cfg_attr(not(test), allow(dead_code))]
    negative: Vec<Point>,
    /// Both members' `(layer, polyline)` sections, for painting each on its layer's colour. Arcs
    /// are sampled into short lines.
    sections: Vec<(String, Vec<Point>)>,
    /// Via centres of every via pair, both members.
    vias: Vec<Point>,
    width_nm: i64,
    via_diameter_nm: i64,
    via_drill_nm: i64,
}

impl Shown {
    /// Read a `route_pair` dry-run report answering `params`; `None` when it lacks a field.
    fn from_report(params: Value, report: &Value) -> Option<Self> {
        let points = |value: &Value| serde_json::from_value::<Vec<Point>>(value.clone()).ok();
        let mut sections = Vec::new();
        for member in ["positive", "negative"] {
            let arcs = report[member]["arcs"].as_array()?.iter().map(corner_arc).collect::<Option<Vec<_>>>()?;
            for section in report[member]["sections"].as_array()? {
                sections.push((section["layer"].as_str()?.to_owned(), with_arcs(&points(&section["points"])?, section["layer"].as_str()?, &arcs)));
            }
        }
        let mut vias = Vec::new();
        for via in report["vias"].as_array()? {
            for member in ["positive", "negative"] {
                vias.push(serde_json::from_value::<Point>(via[member]["at"].clone()).ok()?);
            }
        }
        Some(Shown {
            params,
            positive: points(&report["positive"]["points"])?,
            negative: points(&report["negative"]["points"])?,
            sections,
            vias,
            width_nm: report["width_nm"].as_i64()?,
            via_diameter_nm: report["via_diameter_nm"].as_i64().unwrap_or_default(),
            via_drill_nm: report["via_drill_nm"].as_i64().unwrap_or_default(),
        })
    }
}

/// A rounded corner in a route's report.
struct CornerArc {
    layer: String,
    /// Where the corner would be without the arc.
    corner: Point,
    arc: ArcGeometry,
}

/// Read one row of a report's `arcs`; `None` when it lacks a field.
fn corner_arc(value: &Value) -> Option<CornerArc> {
    let point = |key: &str| serde_json::from_value::<Point>(value[key].clone()).ok();
    let direction = match value["direction"].as_str()? {
        "clockwise" => Direction::Clockwise,
        "counterclockwise" => Direction::Counterclockwise,
        _ => return None,
    };
    let arc = ArcGeometry::from_stroke(point("center")?, point("start")?, point("end")?, direction, MIN_WIDTH_NM).ok()?;
    Some(CornerArc { layer: value["layer"].as_str()?.to_owned(), corner: point("corner")?, arc })
}

/// `points`, which are on `layer`, with each corner that an arc on the same layer rounds replaced by
/// short lines along the arc.
fn with_arcs(points: &[Point], layer: &str, arcs: &[CornerArc]) -> Vec<Point> {
    const STEP: f64 = std::f64::consts::PI / 36.;
    let mut path = Vec::with_capacity(points.len());
    for point in points {
        let Some(CornerArc { arc, .. }) = arcs.iter().find(|arc| arc.corner == *point && arc.layer == layer) else {
            path.push(*point);
            continue;
        };
        let turn = if arc.direction() == Direction::Clockwise { arc.sweep() } else { -arc.sweep() };
        let pieces = (arc.sweep() / STEP).ceil().max(1.) as usize;
        path.push(arc.start_point());
        path.extend((1..pieces).map(|piece| {
            let (x, y) = arc.point_at_angle(arc.start_angle() + turn * piece as f64 / pieces as f64);
            Point { x_nm: x.round() as i64, y_nm: y.round() as i64 }
        }));
        path.push(arc.end_point());
    }
    path
}

/// Which pair dimension a ribbon field edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Size {
    Width,
    Gap,
    /// The inner track's corner radius; zero keeps sharp corners.
    Radius,
}

/// The centerline width, gap and corner radius of a request.
type Sizes = (i64, i64, i64);

/// How the next leg of the centerline is drawn.
#[derive(Clone, Copy, Debug)]
struct Style {
    /// 45° or 90° corners, and which leg comes first. A step sideways is taken early when the bend
    /// is flipped.
    bend: Bend,
    /// Step sideways and keep the direction instead of turning towards the pointer.
    offset: bool,
    sizes: Sizes,
}

/// The Route Differential Pair tool of one board view, never saved in files.
#[derive(Debug, Default)]
pub(crate) struct PairTool {
    /// The tool is armed; clicks start and extend pair routes.
    pub(crate) tool: bool,
    draft: Option<Draft>,
    /// Free click and double-click intent held until this exact vertex passes its dry run.
    pending: Option<(Point, bool)>,
    /// A proposed via step held until its exact dry run passes.
    pending_via: Option<Draft>,
    /// Last refusal from this tool, so recovery never clears a different status message.
    pub(crate) notice: Option<String>,
    /// The latest pointer target, kept when the pointer leaves the canvas.
    target: Option<Target>,
    /// The latest dry-run request, so painting can tell a current preview from an older one.
    requested: Option<Value>,
    shown: Option<Shown>,
    /// Leave each vertex on a 45° diagonal, or with 90° corners vertically, first. Toggled with
    /// `/` once the join is fixed.
    diagonal_first: bool,
    /// Where the tracks from the start pads converge, as `start_converge` names it; `None` leaves it
    /// to the command. Switched with `/` until the join is fixed.
    converge: Option<&'static str>,
    /// Track width and edge-to-edge gap for the next request, from the pair's net-class rules
    /// at pickup unless chosen in the ribbon.
    width_nm: i64,
    gap_nm: i64,
    width_override: Option<i64>,
    gap_override: Option<i64>,
    /// Corner radius of the inner track; zero keeps sharp corners. It follows no rule, so a board
    /// or rule change keeps it.
    radius_nm: i64,
    /// Steps of the corner radius queued by the shortcuts or the menu, up as positive.
    pub(crate) radius_steps: i32,
    /// The part of a step that a touchpad has scrolled so far with Alt held.
    radius_scroll: f32,
    /// Whether the next leg steps sideways and keeps its direction, instead of turning.
    offset: bool,
    /// What a key or the wheel just changed, shown at the pointer, and the time it goes away.
    note: Option<(String, f64)>,
    /// The keys of the larger and the smaller radius and of the sideways step, as the menu shows them.
    keys: [String; 3],
    /// Ribbon field text, whether the field is being edited and whether its text was changed
    /// since it took focus, per [`Size`].
    pub(crate) text: [String; 3],
    pub(crate) editing: [bool; 3],
    pub(crate) edited: [bool; 3],
}

impl PairTool {
    /// Arm the tool with no draft; the first click on a pair pad captures revision and layer. The
    /// size fields start from the current sizes: text left in one when the tool was put away,
    /// and the field with it, is dropped.
    pub(super) fn start(&mut self) {
        self.cancel();
        self.tool = true;
        self.editing = [false; 3];
        self.edited = [false; 3];
    }

    /// Drop the tool, its draft and preview. Size choices remain.
    pub(super) fn cancel(&mut self) {
        self.tool = false;
        self.notice = None;
        self.drop_draft();
    }

    /// Drop the draft and everything previewed for it, keeping the tool armed.
    fn drop_draft(&mut self) {
        self.pending = None;
        self.pending_via = None;
        self.draft = None;
        self.target = None;
        self.requested = None;
        self.shown = None;
        self.radius_steps = 0;
        self.radius_scroll = 0.;
        self.note = None;
        self.converge = None;
    }

    /// Switch where the tracks from the start pads converge: to the other place than the one
    /// chosen last, or, before any choice, than the latest preview shows (next to the pads when
    /// there is none). A refused choice keeps the last accepted preview on screen, so a second
    /// switch must follow the choice and not the preview.
    fn switch_converge(&mut self) {
        let at_pads = match self.converge {
            Some(converge) => converge == "pads",
            None => self.shown.as_ref().is_some_and(|shown| converges_at_pads(&shown.positive)),
        };
        self.converge = Some(if at_pads { "pair" } else { "pads" });
    }

    /// The proposed layer change must finish with the sizes it was prepared for.
    pub(crate) fn via_pending(&self) -> bool {
        self.pending_via.is_some()
    }

    /// Switch the next leg between turning towards the pointer and stepping sideways. The choice shows
    /// at the pointer for a moment and stays for later pairs.
    pub(crate) fn toggle_offset(&mut self, ctx: &egui::Context) {
        self.offset = !self.offset;
        let label = if self.offset { "Sideways offset" } else { "Angle" };
        self.note = Some((label.into(), ctx.input(|input| input.time) + NOTE_S));
    }

    /// How the next leg is drawn, with 45° or 90° `corners`.
    fn style(&self, corners: Posture) -> Style {
        Style { bend: Bend { posture: corners, flipped: self.diagonal_first }, offset: self.offset, sizes: self.sizes() }
    }

    /// Show the corners just chosen at the pointer for a moment.
    pub(crate) fn note_corners(&mut self, corners: Posture, ctx: &egui::Context) {
        let label = if corners == Posture::Orthogonal { "90° corners" } else { "45° corners" };
        self.note = Some((label.into(), ctx.input(|input| input.time) + NOTE_S));
    }

    /// Apply this frame's corner radius steps: those queued by the shortcuts and the menu, and the
    /// wheel turned over the canvas with Alt held, which is taken from the input so it does not zoom
    /// too. The steps are round numbers in `unit` (see [`radius_step::stepped`]). The ribbon field
    /// follows, also while it is being edited, and the new value shows at the pointer for a moment.
    /// Without an armed tool or with input disabled, queued steps are dropped.
    pub(crate) fn step_radius(&mut self, response: &Response, enabled: bool, unit: units::Unit, keymap: &crate::keymap::Keymap) {
        let queued = std::mem::take(&mut self.radius_steps);
        if !self.tool || !enabled || self.pending_via.is_some() {
            return;
        }
        self.keys = [crate::keymap::BOARD_RADIUS_UP, crate::keymap::BOARD_RADIUS_DOWN, crate::keymap::BOARD_ROUTE_OFFSET]
            .map(|id| keymap.display_or_empty(id));
        let wheel = if response.contains_pointer() {
            response.ctx.input_mut(|input| radius_step::take_wheel(&mut input.events, &mut self.radius_scroll))
        } else {
            0
        };
        let steps = queued.saturating_add(wheel);
        if steps == 0 {
            return;
        }
        self.radius_nm = radius_step::stepped(self.radius_nm, steps, self.width_nm, unit);
        self.refit_stub();
        self.text[2] = units::edit_label(self.radius_nm, unit);
        let label = if self.radius_nm == 0 { "Sharp corners".into() } else { format!("Radius {}", units::label(self.radius_nm, unit)) };
        self.note = Some((label, response.ctx.input(|input| input.time) + NOTE_S));
    }

    /// What the status bar says while the tool is armed: its next clicks and keys, with the shortcuts
    /// that can be changed as they are set, and before the join only how to fix it. An action without a shortcut is left out.
    pub(crate) fn prompt(&self, keymap: &crate::keymap::Keymap) -> String {
        if !self.routing() {
            return "Route pair · Click a pad of a saved differential pair · Esc cancel".into();
        }
        if !self.joined() {
            return "Route pair · Click where the tracks start running together · / switch where they converge · Backspace undo · Esc cancel".into();
        }
        let key = |id, action: &str| match keymap.display_or_empty(id) {
            keys if keys.is_empty() => String::new(),
            keys => format!(" · {keys} {action}"),
        };
        format!(
            "Route pair · Click to fix a vertex · Click an end pad of the pair to finish there · / flip{}{}{} · V via pair · Backspace undo · Enter or End finish · Esc cancel",
            key(crate::keymap::BOARD_ROUTE_OFFSET, "offset"),
            key(crate::keymap::BOARD_RADIUS_DOWN, "smaller radius"),
            key(crate::keymap::BOARD_RADIUS_UP, "larger radius"),
        )
    }

    /// Escape drops an unfinished pair route first, then disarms the tool. Returns false when
    /// the tool was not armed.
    pub(super) fn escape(&mut self) -> bool {
        if !self.tool {
            return false;
        }
        if self.draft.is_some() {
            self.drop_draft();
        } else {
            self.tool = false;
        }
        true
    }

    /// The published route ends its draft; the tool stays armed for the next pair.
    pub(super) fn published(&mut self) {
        if self.tool {
            self.drop_draft();
        }
    }

    /// Whether a pair route is in progress.
    pub(crate) fn routing(&self) -> bool {
        self.draft.is_some()
    }

    /// Forget explicit width and gap choices, after a board or rule change.
    pub(super) fn reset_sizes(&mut self) {
        self.width_override = None;
        self.gap_override = None;
    }

    /// Show the board's preferred width and clearance until a pickup reads the pair's class
    /// rules; explicit choices keep priority.
    pub(super) fn defaults(&mut self, width_nm: i64, gap_nm: i64) {
        self.width_nm = self.width_override.unwrap_or(width_nm);
        self.gap_nm = self.gap_override.unwrap_or_else(|| default_gap(gap_nm));
    }

    /// The width, gap or corner radius the next request uses.
    pub(crate) fn size(&self, size: Size) -> i64 {
        match size {
            Size::Width => self.width_nm,
            Size::Gap => self.gap_nm,
            Size::Radius => self.radius_nm,
        }
    }

    /// The dimensions the next request uses.
    fn sizes(&self) -> Sizes {
        (self.width_nm, self.gap_nm, self.radius_nm)
    }

    /// The explicit width, gap or radius choice, if one was made.
    #[cfg(test)]
    pub(crate) fn chosen(&self, size: Size) -> Option<i64> {
        match size {
            Size::Width => self.width_override,
            Size::Gap => self.gap_override,
            Size::Radius => Some(self.radius_nm).filter(|radius| *radius > 0),
        }
    }

    /// Choose a width, gap or corner radius explicitly. It applies to the current draft at once and to
    /// later pickups: a width or gap until the board or its rules change, and a radius, which no rule
    /// sets, until another is chosen. Refused, unchanged, outside the width limits, for a gap that is
    /// not above zero or beyond the board coordinate range, which `pcb.route_pair` refuses, or for a
    /// radius below zero or above the command's limit.
    pub(crate) fn select(&mut self, size: Size, value: i64) -> Result<(), String> {
        if !matches!(size, Size::Radius) && self.size(size) != value && self.draft.as_ref().is_some_and(|draft| draft.points.len() > 3) {
            return Err("Backspace to the pair join before changing the width or gap.".into());
        }
        match size {
            Size::Width if !(MIN_WIDTH_NM..=MAX_WIDTH_NM).contains(&value) => {
                Err(format!("Pair width must be between {MIN_WIDTH_NM} nm and {MAX_WIDTH_NM} nm."))
            }
            Size::Gap if value <= 0 => Err("Pair gap must be above zero.".into()),
            Size::Gap if value > MAX_CENTER_NM => Err(format!("Pair gap must be at most {MAX_CENTER_NM} nm.")),
            Size::Radius if !(0..=MAX_RADIUS_NM).contains(&value) => Err(format!("Corner radius must be between 0 and {MAX_RADIUS_NM} nm.")),
            Size::Radius => {
                self.radius_nm = value;
                self.refit_stub();
                Ok(())
            }
            Size::Width => {
                self.width_nm = value;
                self.width_override = Some(value);
                self.refit_stub();
                Ok(())
            }
            Size::Gap => {
                self.gap_nm = value;
                self.gap_override = Some(value);
                self.refit_stub();
                Ok(())
            }
        }
    }

    /// Rebuild the coupled stub fixed with the join at the current pitch and radius, while nothing
    /// follows it. Once later vertices are fixed the stub stays, and the command names a bend the
    /// new sizes no longer fit.
    fn refit_stub(&mut self) {
        let length_nm = stub_nm(self.sizes());
        if let Some(draft) = self.draft.as_mut().filter(|draft| draft.changes.is_empty()) {
            refit_stub(&mut draft.points, length_nm);
        }
    }

    /// Adopt the pair's width and gap at pickup: the wider class track width and the larger
    /// class clearance at the two start pads, otherwise the board's preferred width and
    /// clearance. Without any clearance the gap starts at [`default_gap`]'s fallback, as the tracks
    /// may not touch. Explicit choices keep priority. Returns the clearance for the halo.
    fn adopt_defaults(&mut self, view: BoardView<'_>, ends: &Ends, layer: Uuid) -> Result<i64, String> {
        let base = view.effective_rules().values;
        let (mut width, mut clearance) = (None::<i64>, base.clearance_nm);
        for pad in [&ends.positive, &ends.negative] {
            if let Some(policy) =
                view.route_rules_at(pad.center, Some(layer)).map_err(|error| error.to_string())?.filter(|policy| policy.has_dimensions())
            {
                let class_width = policy.track_width(self.width_override).map_err(|error| error.to_string())?;
                width = Some(width.map_or(class_width, |width| width.max(class_width)));
                clearance = clearance.max(policy.clearance_nm().map_err(|error| error.to_string())?);
            }
        }
        self.width_nm = self.width_override.or(width).unwrap_or(base.preferred_track_width_nm);
        self.gap_nm = self.gap_override.unwrap_or_else(|| default_gap(clearance));
        Ok(clearance)
    }

    /// Both tracks of the preview validated for the latest request, positive then negative.
    #[cfg(test)]
    pub(crate) fn preview_tracks(&self) -> Option<[&[Point]; 2]> {
        self.shown
            .as_ref()
            .filter(|shown| Some(&shown.params) == self.requested.as_ref())
            .map(|shown| [shown.positive.as_slice(), shown.negative.as_slice()])
    }

    /// The latest dry-run request's parameters.
    #[cfg(test)]
    pub(crate) fn requested(&self) -> Option<&Value> {
        self.requested.as_ref()
    }

    /// Whether the route in progress has fixed where the pair joins.
    pub(crate) fn joined(&self) -> bool {
        self.draft.as_ref().is_some_and(|draft| draft.points.len() > 1)
    }

    /// A successful pickup or extension advances the route past a previous refusal.
    pub(crate) fn fixed_count(&self) -> usize {
        self.draft.as_ref().map_or(0, |draft| draft.points.len())
    }

    /// Fixed centerline vertices of the draft.
    #[cfg(test)]
    pub(crate) fn fixed_centerline(&self) -> Option<&[Point]> {
        self.draft.as_ref().map(|draft| draft.points.as_slice())
    }

    /// The draft's via pairs: the fixed vertex each sits at and the layer after it.
    #[cfg(test)]
    pub(crate) fn layer_changes(&self) -> Option<&[(usize, String)]> {
        self.draft.as_ref().map(|draft| draft.changes.as_slice())
    }

    /// Via centres of the preview validated for the latest request.
    #[cfg(test)]
    pub(crate) fn preview_vias(&self) -> Option<&[Point]> {
        self.shown.as_ref().filter(|shown| Some(&shown.params) == self.requested.as_ref()).map(|shown| shown.vias.as_slice())
    }
}

/// The pointer's free centerline point: the nearest point of the view's snap grid laid from
/// `origin`, the start pads' midpoint, so every leg from the start spans whole grid steps even
/// when that midpoint is off the board grid. As for single-track routing, the exact pointer
/// position is used with Ctrl held (`snap_to_grid` false), with snapping off, or when the grid
/// point is more than [`GRID_SNAP_PX`] away on screen.
fn pair_grid_target(pointer: Pos2, camera: &Camera, rect: Rect, origin: Point, snap_to_grid: bool) -> Point {
    let free = camera.unsnapped(pointer, rect);
    if !snap_to_grid || !camera.snap_enabled() {
        return free;
    }
    let step = camera.snap_nm().max(1);
    let snap = |value: i64, origin: i64| origin + ((value - origin) as f64 / step as f64).round() as i64 * step;
    let grid = Point { x_nm: snap(free.x_nm, origin.x_nm), y_nm: snap(free.y_nm, origin.y_nm) };
    if camera.screen(grid, rect).distance(pointer) <= GRID_SNAP_PX { grid } else { free }
}

/// Move `to` so the posture leg from `from` has no part shorter than `tolerance_nm`: a 45° part
/// that short is dropped by moving `to` onto the straight line from `from`, and a straight part
/// that short by moving it onto the 45° line. Otherwise, or when the leg is already a single
/// straight or 45° segment, `to` is returned unchanged. `to` moves by less than `tolerance_nm`
/// along one axis, so a near-miss of the start or end midpoint never becomes a sliver leg that
/// reverses the centerline or is too short to offset. With 90° corners only a horizontal or
/// vertical part can be that short.
fn settled(from: Point, to: Point, corners: Posture, tolerance_nm: i64) -> Point {
    let (dx, dy) = (to.x_nm - from.x_nm, to.y_nm - from.y_nm);
    let (adx, ady) = (dx.abs(), dy.abs());
    if adx == 0 || ady == 0 || (corners == Posture::Diagonal && adx == ady) {
        return to;
    }
    let diagonal = adx.min(ady);
    if diagonal < tolerance_nm {
        return if adx > ady { Point { x_nm: to.x_nm, y_nm: from.y_nm } } else { Point { x_nm: from.x_nm, y_nm: to.y_nm } };
    }
    if corners == Posture::Diagonal && adx.max(ady) - diagonal < tolerance_nm {
        return Point { x_nm: from.x_nm + dx.signum() * diagonal, y_nm: from.y_nm + dy.signum() * diagonal };
    }
    to
}

/// The fixed vertices extended in the chosen posture to `to`, settled (see [`settled`]) against
/// half the pair pitch `(width_nm + gap_nm) / 2`. The fixed vertices themselves are unchanged.
/// With a corner radius, a posture that would bend at the last fixed vertex where the arcs have no
/// room (see [`bend_fits`]) gives way to the other one, if that runs straight on from there. So does
/// one that would turn back there by more than 90°, which no pair can, if the other does not.
fn centerline_to(points: &[Point], to: Point, bend: Bend, (width_nm, gap_nm, radius_nm): Sizes) -> Vec<Point> {
    let half_pitch_nm = (width_nm + gap_nm) / 2;
    let to = points.last().map_or(to, |&last| settled(last, to, bend.posture, half_pitch_nm));
    let chosen = extended(points, to, bend);
    let at = points.len().saturating_sub(1);
    let other = extended(points, to, Bend { flipped: !bend.flipped, ..bend });
    if turns_back(&chosen, at) {
        return if turns_back(&other, at) { chosen } else { other };
    }
    if radius_nm <= 0 || bend_fits(&chosen, at, (radius_nm + half_pitch_nm) as f64) {
        return chosen;
    }
    if straight_through(&other, at) { other } else { chosen }
}

/// The fixed vertices and sideways steps extended to `to` in `style`: an angle as
/// [`centerline_to`] draws it, or a step sideways (see [`stepped_to`]). A point that does not lie
/// ahead can not be reached by a step, so it gets an angle.
fn course_to(points: &[Point], steps: &[SidewaysStep], to: Point, style: Style, extend: bool) -> (Vec<Point>, Vec<SidewaysStep>) {
    if style.offset
        && let Some(course) = stepped_to(points, steps, to, style, extend)
    {
        return course;
    }
    // The bends of the steps so far, so a new bend finds the room they leave.
    let (width_nm, gap_nm, radius_nm) = style.sizes;
    let drawn = pair_centerline(points, steps, width_nm + gap_nm, radius_nm).unwrap_or_else(|_| points.to_vec());
    let line = centerline_to(&drawn, to, style.bend, style.sizes);
    (points.iter().copied().chain(line[drawn.len()..].iter().copied()).collect(), steps.to_vec())
}

/// As [`course_to`], from a last vertex that has a via pair. A route runs straight on from one, so the
/// other leg order is taken when only that does, and a free point (`extend`) beside the line moves
/// onto it. End pads stay where they are, and so does a point behind the via pair; the command
/// explains why those are refused.
fn course_from_via(points: &[Point], steps: &[SidewaysStep], to: Point, style: Style, extend: bool) -> (Vec<Point>, Vec<SidewaysStep>) {
    let chosen = course_to(points, steps, to, style, extend);
    let at = points.len().saturating_sub(1);
    let Some(d) = at.checked_sub(1).and_then(|segment| run_direction(points, steps, segment)) else { return chosen };
    let straight_on = |(line, steps): &(Vec<Point>, Vec<SidewaysStep>)| {
        // An early step with sharp corners bends at its own start, so the drawn line decides.
        let drawn = pair_centerline(line, steps, style.sizes.0 + style.sizes.1, style.sizes.2).unwrap_or_else(|_| line.clone());
        let next = drawn.iter().rposition(|point| *point == points[at]).and_then(|start| drawn.get(start + 1));
        next.is_none_or(|next| {
            let (x, y) = ((next.x_nm - points[at].x_nm) as f64, (next.y_nm - points[at].y_nm) as f64);
            (x * d.1 - y * d.0).abs() < 1. && x * d.0 + y * d.1 > 0.
        })
    };
    if straight_on(&chosen) {
        return chosen;
    }
    let flipped = Style { bend: Bend { flipped: !style.bend.flipped, ..style.bend }, ..style };
    let other = course_to(points, steps, to, flipped, extend);
    if straight_on(&other) {
        return other;
    }
    let (unit, last) = ((d.0.round() as i64, d.1.round() as i64), points[at]);
    let ahead = ((to.x_nm - last.x_nm) * unit.0 + (to.y_nm - last.y_nm) * unit.1) / (unit.0.abs() + unit.1.abs());
    if !extend || ahead <= 0 {
        return chosen;
    }
    let on_line = Point { x_nm: last.x_nm + unit.0 * ahead, y_nm: last.y_nm + unit.1 * ahead };
    course_to(points, steps, on_line, style, extend)
}

/// The fixed vertices extended to `to` without a change of direction: straight on, with one step
/// sideways when `to` lies beside that line. With `extend` the new vertex moves ahead until the
/// step's bends fit, so a small shift needs no aiming; end pads stay where they are. `None` when `to`
/// is not ahead of the last vertex.
fn stepped_to(points: &[Point], steps: &[SidewaysStep], to: Point, style: Style, extend: bool) -> Option<(Vec<Point>, Vec<SidewaysStep>)> {
    let last = *points.last()?;
    let delta = (to.x_nm - last.x_nm, to.y_nm - last.y_nm);
    let direction = if points.len() > 1 {
        run_direction(points, steps, points.len() - 2)?
    } else {
        // At the pads the route sets off along the axis on which the pointer is farther away.
        run_direction(&[last, to], &[SidewaysStep { at: 0, early: false }], 0)?
    };
    let sign = |component: f64| if component.abs() < 1e-9 { 0 } else { component.signum() as i64 };
    let unit = (sign(direction.0), sign(direction.1));
    let length = ((unit.0 * unit.0 + unit.1 * unit.1) as f64).sqrt();
    let ahead = (delta.0 * unit.0 + delta.1 * unit.1) as f64 / length;
    let beside = (delta.0 * unit.1 - delta.1 * unit.0) as f64 / length;
    if ahead <= 0. {
        return None;
    }
    let mut end = to;
    let (mut points, mut steps) = (points.to_vec(), steps.to_vec());
    if beside.abs() < SMALLEST_STEP_NM {
        // Straight on, exactly in the direction of the route.
        let whole = (ahead / length).round() as i64;
        end = Point { x_nm: last.x_nm + unit.0 * whole, y_nm: last.y_nm + unit.1 * whole };
    } else {
        let (width_nm, gap_nm, radius_nm) = style.sizes;
        let needed = step_ahead(beside.round() as i64, width_nm + gap_nm, radius_nm) as f64 + 2.;
        if extend && ahead < needed {
            let farther = ((needed - ahead) / length).ceil() as i64;
            end = Point { x_nm: end.x_nm + unit.0 * farther, y_nm: end.y_nm + unit.1 * farther };
        }
        steps.push(SidewaysStep { at: points.len() - 1, early: style.bend.flipped });
    }
    if end != last {
        points.push(end);
    }
    Some((points, steps))
}

/// How much of both its legs an arc of `radius_nm` takes up at the interior point `at` of `line`:
/// the radius times the tangent of half the turn. Zero where the line runs straight on.
fn bend_length(line: &[Point], at: usize, radius_nm: f64) -> f64 {
    let vector = |a: Point, b: Point| ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let (from, to) = (vector(line[at - 1], line[at]), vector(line[at], line[at + 1]));
    let cross = (from.0 * to.1 - from.1 * to.0).abs();
    let dot = from.0 * to.0 + from.1 * to.1;
    (cross.atan2(dot) / 2.).tan() * radius_nm
}

/// Whether `at` is an interior point of `line` where it turns by more than 90°.
fn turns_back(line: &[Point], at: usize) -> bool {
    if at == 0 || at + 1 >= line.len() {
        return false;
    }
    let vector = |a: Point, b: Point| (i128::from(b.x_nm - a.x_nm), i128::from(b.y_nm - a.y_nm));
    let (from, to) = (vector(line[at - 1], line[at]), vector(line[at], line[at + 1]));
    from.0 * to.0 + from.1 * to.1 < 0
}

/// Whether `at` is an interior point of `line` that it runs straight through.
fn straight_through(line: &[Point], at: usize) -> bool {
    at > 0 && at + 1 < line.len() && bend_length(line, at, 1.) < 1e-9
}

/// Whether the straight run that ends at point `at` of `line` is long enough for an arc of
/// `radius_nm` there besides the arc at the run's other end. True at the line's ends, which have no
/// bend.
fn bend_fits(line: &[Point], at: usize, radius_nm: f64) -> bool {
    if at == 0 || at + 1 >= line.len() {
        return true;
    }
    let mut start = at - 1;
    while straight_through(line, start) {
        start -= 1;
    }
    let before = if start > 0 { bend_length(line, start, radius_nm) } else { 0. };
    let length = (distance2(line[start], line[at]) as f64).sqrt();
    bend_length(line, at, radius_nm) == 0. || before + bend_length(line, at, radius_nm) <= length
}

/// Whether a previewed track turns towards its partner next to its start pad rather than next to
/// the pair: its first diagonal leg starts nearer the pad than the far end of the track. A straight
/// way out of the pad copper may come before it. Used before the join is fixed, while the track
/// ends one stub past the join.
fn converges_at_pads(track: &[Point]) -> bool {
    let Some(&start) = track.first() else { return false };
    let along = |point: Point| (point.x_nm - start.x_nm).abs().max((point.y_nm - start.y_nm).abs());
    let diagonal = track.windows(2).position(|leg| leg[0].x_nm != leg[1].x_nm && leg[0].y_nm != leg[1].y_nm);
    let end = track.last().map_or(0, |last| along(*last));
    diagonal.is_some_and(|index| 2 * along(track[index]) < end)
}

/// The gap a pair starts with where no choice was made: the copper clearance, or
/// [`FALLBACK_GAP_NM`] where the rules allow zero, a gap `pcb.route_pair` refuses. The clearance
/// itself, zero included, still sets the halo and the checks.
fn default_gap(clearance_nm: i64) -> i64 {
    if clearance_nm > 0 { clearance_nm } else { FALLBACK_GAP_NM }
}

/// The most centerline points `pcb.route_pair` takes.
const MAX_CENTERLINE_POINTS: usize = 256;

/// The gap a pair starts with on a board whose rules allow zero copper clearance.
const FALLBACK_GAP_NM: i64 = 100_000;

/// How long the coupled stub after the join is: one pitch, and with rounded corners room for a
/// corner at each end, so the inner track can turn at the join and again right after the stub.
fn stub_nm((width_nm, gap_nm, radius_nm): Sizes) -> i64 {
    width_nm + gap_nm + 2 * radius_nm
}

/// Where the pair joins, at `join`, while that is still chosen: a coupled stub `length_nm` long
/// (see [`stub_nm`]) that runs on away from `middle`, the start pads' midpoint, in the nearest of
/// the eight directions. `None` when the join is the midpoint itself.
fn join_stub(middle: Point, join: Point, length_nm: i64) -> Option<Vec<Point>> {
    let (dx, dy) = ((join.x_nm - middle.x_nm) as f64, (join.y_nm - middle.y_nm) as f64);
    if dx == 0. && dy == 0. {
        return None;
    }
    let octant = (dy.atan2(dx) / std::f64::consts::FRAC_PI_4).round();
    let (sx, sy) = ((octant * std::f64::consts::FRAC_PI_4).cos().round() as i64, (octant * std::f64::consts::FRAC_PI_4).sin().round() as i64);
    // A diagonal step of `length_nm / √2` on each axis keeps the stub at 45°.
    let step = if sx != 0 && sy != 0 { (length_nm as f64 / std::f64::consts::SQRT_2).ceil() as i64 } else { length_nm };
    Some(vec![join, Point { x_nm: join.x_nm + sx * step, y_nm: join.y_nm + sy * step }])
}

/// Rebuild the stub of `points`, the draft's start midpoint, join and stub end, `length_nm` long;
/// unchanged once later vertices follow the stub.
fn refit_stub(points: &mut Vec<Point>, length_nm: i64) {
    if let [middle, join, _] = points[..]
        && let Some(stub) = join_stub(middle, join, length_nm)
    {
        points.truncate(1);
        points.extend(stub);
    }
}

/// The centerline and sideways steps that the command gets for the draft extended to `target`.
/// Before the join is fixed it is [`join_stub`] at a free target, and the whole route from the
/// start pads' midpoint to end pads. After it, [`Draft::course_after_join`].
fn centerline(draft: &Draft, target: &Target, style: Style) -> (Vec<Point>, Vec<SidewaysStep>) {
    match (draft.points.as_slice(), target) {
        ([middle], Target::Free(join)) => (join_stub(*middle, *join, stub_nm(style.sizes)).unwrap_or_default(), Vec::new()),
        ([_, from_join @ ..], Target::Free(at)) if on_stub(&draft.points, *at) => (from_join.to_vec(), shifted(&draft.steps, -1)),
        _ => draft.course_after_join(target.point(), style, matches!(target, Target::Free(_))),
    }
}

/// `steps` with each vertex index moved by `by`; a step that would fall before the first vertex is
/// dropped.
fn shifted(steps: &[SidewaysStep], by: isize) -> Vec<SidewaysStep> {
    steps.iter().filter_map(|step| Some(SidewaysStep { at: step.at.checked_add_signed(by)?, early: step.early })).collect()
}

/// Whether `at` lies on the coupled stub fixed with the join, from the join to the stub's end,
/// while nothing follows it: extending the route there would turn it back on itself.
fn on_stub(points: &[Point], at: Point) -> bool {
    let [_, join, end] = points else { return false };
    let (dx, dy) = (i128::from(end.x_nm - join.x_nm), i128::from(end.y_nm - join.y_nm));
    let (px, py) = (i128::from(at.x_nm - join.x_nm), i128::from(at.y_nm - join.y_nm));
    dx * py == dy * px && (0..=dx * dx + dy * dy).contains(&(dx * px + dy * py))
}

/// The squared distance between two board points, exact for any board coordinates.
fn distance2(a: Point, b: Point) -> i128 {
    let (dx, dy) = (i128::from(a.x_nm - b.x_nm), i128::from(a.y_nm - b.y_nm));
    dx * dx + dy * dy
}

/// The pad with copper on `layer` under the pointer, or else the pad whose contact point is nearest within the
/// snap radius. Pad copper actually under the pointer wins, as for single-track routing.
fn pad_at(pointer: Pos2, camera: &Camera, rect: Rect, view: BoardView<'_>, layer: Uuid) -> Option<Hit> {
    let free = camera.unsnapped(pointer, rect);
    let mut best: Option<(f32, Hit)> = None;
    for footprint in view.footprints() {
        let id = footprint.id.clone();
        for pad in footprint.pads {
            let Some(land) = pad.copper_land_on(layer) else { continue };
            let corners = land.bounds_points().map(|corner| camera.screen(corner, rect));
            let over = egui::Rect::from_points(&corners).expand(1.).contains(pointer) && land.contains_point(free);
            let Some(center) = pad.contact_on(layer) else { continue };
            let distance = camera.screen(center, rect).distance(pointer);
            let rank = if over { 0. } else { distance };
            if (over || distance <= SNAP_PX) && best.as_ref().is_none_or(|(nearest, _)| rank < *nearest) {
                let hit = Hit { pad: Pad { footprint: id.clone(), number: pad.number.clone(), center }, membership: pad.net_membership };
                best = Some((rank, hit));
            }
        }
    }
    best.map(|(_, hit)| hit)
}

/// The partner of `pad`: the pad on board net `membership` with copper on `layer` nearest to
/// it, among the same footprint's pads when it has any, otherwise among all pads. The pads of
/// `start`, where the route already begins, are passed over. Refused when there is none, or when
/// the two nearest are equally near.
fn partner(view: BoardView<'_>, layer: Uuid, pad: &Pad, membership: usize, start: Option<&Ends>) -> Result<Pad, String> {
    let (mut same, mut other) = (Vec::new(), Vec::new());
    for footprint in view.footprints() {
        let id = footprint.id.clone();
        for candidate in footprint.pads {
            let Some(center) = candidate.contact_on(layer).filter(|_| candidate.net_membership == Some(membership)) else { continue };
            if start.is_some_and(|start| start.contains(&id, &candidate.number)) {
                continue;
            }
            let found = (distance2(pad.center, center), Pad { footprint: id.clone(), number: candidate.number, center });
            if id == pad.footprint { same.push(found) } else { other.push(found) }
        }
    }
    let mut pool = if same.is_empty() { other } else { same };
    pool.sort_by_key(|(distance, _)| *distance);
    let name = view.net_membership_name(membership).unwrap_or_else(|| "the partner net".into());
    match pool.as_slice() {
        [] => Err(format!("No pad of {name} has copper on the active layer to pair with this pad.")),
        [(first, a), (second, b), ..] if first == second => Err(format!(
            "Pads {} and {} of {name} are equally near this pad, so its partner is ambiguous; start from the {name} pad instead.",
            a.number, b.number
        )),
        [(_, nearest), ..] => Ok(nearest.clone()),
    }
}

/// Place `hit` and `other` by their roles in the pair.
fn ends(role: PairRole, hit: Pad, other: Pad) -> Ends {
    match role {
        PairRole::Positive => Ends { positive: hit, negative: other },
        PairRole::Negative => Ends { positive: other, negative: hit },
    }
}

/// Resolve a start click: the pad must be on a member of a saved pair that is not awaiting
/// review, and its partner must be unambiguous. Each refusal is a status-bar message.
fn start_ends(view: BoardView<'_>, layer: Uuid, hit: Hit) -> Result<(BoardPair, Ends), String> {
    let membership = hit.membership.ok_or("This pad has no net. Start a differential pair on a pad of a saved pair.")?;
    let (pair, role) = pair_for_membership(view, membership)?.ok_or_else(|| {
        let name = view.net_membership_name(membership).unwrap_or_else(|| "This pad's net".into());
        format!("{name} is not in a saved differential pair. Save the pair under Rules › Differential pairs, or start on a pad of a saved pair.")
    })?;
    let other = partner(view, layer, &hit.pad, pair.partner(role), None)?;
    Ok((pair, ends(role, hit.pad, other)))
}

/// The target under the pointer: a pad of the pair with copper on the route's current layer,
/// other than the start pads, ends the route on it and its partner; anything else is a point of
/// the grid laid from the start midpoint (Ctrl bypasses the grid). The error explains
/// a pair pad whose partner cannot be found, for a click to report.
fn target_at(pointer: Pos2, camera: &Camera, rect: Rect, view: BoardView<'_>, draft: &Draft, snap_to_grid: bool) -> (Target, Option<String>) {
    let free = Target::Free(pair_grid_target(pointer, camera, rect, draft.start.midpoint(), snap_to_grid));
    let Ok(layer) = Uuid::parse_str(draft.current_layer()) else { return (free, None) };
    let Some(hit) = pad_at(pointer, camera, rect, view, layer) else { return (free, None) };
    if draft.start.contains(&hit.pad.footprint, &hit.pad.number) {
        return (free, None);
    }
    let Some(role) = hit.membership.and_then(|membership| draft.pair.role(membership)) else { return (free, None) };
    match partner(view, layer, &hit.pad, draft.pair.partner(role), Some(&draft.start)) {
        Ok(other) => (Target::Pads(ends(role, hit.pad, other)), None),
        Err(error) => (free, Some(error)),
    }
}

/// The `pcb.route_pair` parameters for the draft's [`centerline`] to `target` in `style`, with
/// its sideways steps, the draft's via pairs as `layer_changes`, end pads when the target is a pad
/// pair and `converge` as `start_converge` when one was chosen. Via sizes are left to the command
/// (net class, else board preference), as for MCP. A corner radius of zero is left out. `None`
/// while the centerline has a single point.
fn params(draft: &Draft, target: &Target, (style, converge): (Style, Option<&str>), board: Uuid, dry_run: bool) -> Option<Value> {
    let (centerline, steps) = centerline(draft, target, style);
    let (width_nm, gap_nm, radius_nm) = style.sizes;
    if centerline.len() < 2 {
        return None;
    }
    let mut params = json!({
        "board": board, "pair": draft.pair.id, "layer": draft.layer, "centerline": centerline,
        "width_nm": width_nm, "gap_nm": gap_nm,
        "start_positive": draft.start.positive.address(), "start_negative": draft.start.negative.address(),
        "expected_revision": draft.source.revision,
    });
    if radius_nm > 0 {
        params["corner_radius_nm"] = json!(radius_nm);
    }
    if !steps.is_empty() {
        params["sideways_steps"] = json!(steps);
    }
    if !draft.changes.is_empty() {
        // The command's centerline starts at the join, one vertex after the start pads' midpoint.
        let changes = draft.changes.iter().map(|(at, layer)| json!({"at": at.saturating_sub(1), "layer": layer}));
        params["layer_changes"] = json!(changes.collect::<Vec<_>>());
    }
    if let Target::Pads(end) = target {
        params["end_positive"] = end.positive.address();
        params["end_negative"] = end.negative.address();
    }
    if let Some(converge) = converge {
        params["start_converge"] = json!(converge);
    }
    if dry_run {
        params["dry_run"] = json!(true);
    }
    Some(params)
}

/// Build the committing `pcb.route_pair` for the draft ending at `target`, or at its fixed
/// vertices when `target` is `None`. Refused while no vertex has been fixed.
fn commit(state: &State, board: Uuid, target: Option<Target>) -> Result<Command, String> {
    let pair = &state.pair;
    let draft = pair.draft.as_ref().ok_or("No pair route to finish.")?;
    let target = target.unwrap_or_else(|| Target::Free(*draft.points.last().unwrap_or(&draft.start.midpoint())));
    let params = params(draft, &target, (pair.style(state.corners), pair.converge), board, false)
        .ok_or("Click where the pair starts running together, then where it runs, before finishing it.")?;
    Ok(Command::new(draft.source, ROUTE_PAIR, params))
}

/// Actions of the pair tool's context menu.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PairAction {
    Finish,
    Back,
    SwitchLayer,
    Posture,
    Corners,
    /// Switch between an angle and a step sideways.
    Offset,
    /// Step the corner radius: up as positive.
    Radius(i32),
    Cancel,
}

/// Present the pair tool's commands in the shared canvas menu. Escape cancels the same step as
/// the canvas shortcut. Switch layer is enabled while routing when another visible copper layer
/// exists (`switch`); `/` names what it does before and after the join (`joined`). `offset` tells
/// whether the next leg steps sideways. `keys` are the shortcuts of the larger and the smaller
/// corner radius and of the switch between angle and offset. `corners` are the corners of the
/// next leg and the key that switches them.
fn pair_menu(
    ui: &mut Ui,
    routing: bool,
    (switch, joined): (bool, bool),
    offset: bool,
    keys: &[String; 3],
    (corners, corners_key): (Posture, &str),
) -> Option<PairAction> {
    if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        ui.close();
        return Some(PairAction::Cancel);
    }
    if MenuItem::new("Finish pair").tool_icon(ToolIcon::Pair).shortcut("Enter").enabled(routing).show(ui) {
        return Some(PairAction::Finish);
    }
    if MenuItem::new("Remove last vertex").icon(MenuIcon::Undo).shortcut("Backspace").enabled(routing).show(ui) {
        return Some(PairAction::Back);
    }
    if MenuItem::new("Switch layer").tool_icon(ToolIcon::Via).shortcut("V").enabled(routing && switch).show(ui) {
        return Some(PairAction::SwitchLayer);
    }
    let flip = if joined || !routing { "Flip pair posture" } else { "Switch where the tracks converge" };
    if MenuItem::new(flip).tool_icon(ToolIcon::Pair).shortcut("/").show(ui) {
        return Some(PairAction::Posture);
    }
    if MenuItem::new("90° corners").toggle(corners == Posture::Orthogonal).shortcut(corners_key).show(ui) {
        return Some(PairAction::Corners);
    }
    if MenuItem::new(if offset { "Turn towards the pointer" } else { "Step sideways" }).shortcut(&keys[2]).show(ui) {
        return Some(PairAction::Offset);
    }
    menu::separator(ui);
    for (label, shortcut, steps) in [("Larger corner radius", &keys[0], 1), ("Smaller corner radius", &keys[1], -1)] {
        if MenuItem::new(label).shortcut(shortcut).show(ui) {
            return Some(PairAction::Radius(steps));
        }
    }
    menu::separator(ui);
    MenuItem::new("Cancel").icon(MenuIcon::Close).shortcut("Esc").show(ui).then_some(PairAction::Cancel)
}

/// Pair-tool input on the active copper layer. The first click on a pad of a saved pair starts
/// a route; later clicks fix centerline vertices, and a click on a pad of the pair finishes on
/// it. Enter or End (`finish`), a double-click or the menu's Finish submits the fixed vertices,
/// Backspace removes the last one with any via pair on it and `/` flips the posture, or
/// switches where the tracks converge until the join is fixed. V, the menu's Switch layer, or
/// PgUp/PgDn (`via_side`) fixes the pointer's centerline point and puts a via pair there to the
/// other (or the chosen side's) visible copper layer, reported through `switch_layer` so the
/// view follows. A changed revision or view, an active layer other than the route's current
/// one, or disabled input drops the draft without editing. An open menu or chooser elsewhere
/// (`popup_suspended`) only pauses input and keeps the draft. A pending commit owns input until
/// it is published or refused. Refusals come back in `error` for the status bar.
#[allow(clippy::too_many_arguments)]
pub(super) fn interact(
    ui: &mut Ui,
    response: &Response,
    camera: &Camera,
    view: BoardView<'_>,
    state: &mut State,
    active: Option<&str>,
    hidden: &BTreeSet<String>,
    source: Option<ViewInput>,
    (enabled, popup_suspended): (bool, bool),
    keys: KeyRequests,
) -> Interaction {
    let mut out = Interaction { consumed: true, ..Interaction::default() };
    let rect = response.rect;
    if !can_route(view, active, hidden) {
        state.cancel();
        out.consumed = false;
        return out;
    }
    let Some(layer) = active else { return out };
    if (!enabled || source.is_none()) && response.context_menu_opened() {
        egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(response));
    }
    if let Some(draft) = &state.pair.draft
        && (!(enabled || popup_suspended) || Some(draft.source) != source || draft.current_layer() != layer)
        && !state.preparation.committing()
    {
        if (enabled || popup_suspended) && draft.current_layer() != layer {
            out.error =
                Some("The active layer changed, so the pair route was dropped. Press V while routing to change layers through a via pair.".into());
        }
        state.preparation.cancel();
        state.pair.drop_draft();
    }
    if state.preparation.committing() {
        if crate::board_canvas::secondary_pressed_here(response) {
            state.escape();
        }
        return out;
    }
    let Some(source) = source.filter(|_| enabled) else { return out };
    let menu_open = response.context_menu_opened();
    let anchor = menu_anchor(response);
    let routing = state.pair.draft.is_some();
    let switch = state.pair.draft.as_ref().is_some_and(|draft| paired_layer(view, draft.current_layer(), hidden).is_some());
    let joined = state.pair.draft.as_ref().is_some_and(|draft| draft.points.len() > 1);
    let action = menu::named_context(response, format!("canvas_menu:{}:route_pair", source.view().0), |ui| {
        pair_menu(ui, routing, (switch, joined), state.pair.offset, &state.pair.keys, (state.corners, &state.corners_key))
    })
    .and_then(|menu| menu.inner);
    if action == Some(PairAction::Cancel) {
        state.escape();
        return out;
    }
    if action.is_none() && (menu_open || response.secondary_clicked()) {
        return out;
    }
    if state.pair.pending_via.is_some() {
        if keys.backspace || action == Some(PairAction::Back) {
            state.pair.pending_via = None;
            state.preparation.cancel();
        } else {
            settle_via(state, view.target.board, &mut out);
        }
        return out;
    }
    if let Some((_, finish)) = &mut state.pair.pending {
        *finish |= keys.finish || action == Some(PairAction::Finish);
        if keys.backspace || action == Some(PairAction::Back) {
            state.pair.pending = None;
            state.preparation.cancel();
        } else {
            settle_click(state, view.target.board, &mut out);
        }
        return out;
    }
    if keys.posture || action == Some(PairAction::Posture) {
        if routing && !joined {
            state.pair.switch_converge();
        } else {
            state.pair.diagonal_first = !state.pair.diagonal_first;
        }
    }
    if keys.corners || action == Some(PairAction::Corners) {
        let corners = state.switch_corners();
        state.pair.note_corners(corners, ui.ctx());
    }
    if action == Some(PairAction::Offset) {
        state.pair.toggle_offset(ui.ctx());
        return out;
    }
    if let Some(PairAction::Radius(steps)) = action {
        state.pair.radius_steps += steps;
        ui.ctx().request_repaint();
        return out;
    }
    if (keys.backspace || action == Some(PairAction::Back))
        && let Some(draft) = &mut state.pair.draft
    {
        state.preparation.cancel();
        if draft.back_vertex() {
            out.switch_layer = Some(draft.current_layer().to_owned());
        }
        if draft.points.is_empty() {
            state.pair.drop_draft();
        }
        return out;
    }
    if (keys.via || keys.via_side.is_some() || action == Some(PairAction::SwitchLayer))
        && let Some(draft) = &state.pair.draft
    {
        if draft.points.len() < 2 {
            out.error = Some("Click where the pair starts running together before switching layer.".into());
            return out;
        }
        let current = draft.current_layer().to_owned();
        let next = keys.via_side.map_or_else(|| paired_layer(view, &current, hidden), |side| side_layer(view, side, hidden));
        let pointer = if action == Some(PairAction::SwitchLayer) { anchor } else { response.hover_pos() };
        let (Some(next), Some(pointer)) = (next.filter(|next| *next != current), pointer.filter(|point| rect.contains(*point))) else {
            return out;
        };
        let at = pair_grid_target(pointer, camera, rect, draft.start.midpoint(), !ui.input(|input| input.modifiers.ctrl));
        let style = state.pair.style(state.corners);
        // A via pair on the join's stub, or less than a pair pitch past the last fixed vertex, sits
        // on that vertex: a leg that short leaves the tracks no room to step out to the vias. The
        // centerline keeps to the limit that clicks keep to.
        let near = draft.points.last().is_some_and(|last| distance2(*last, at) < i128::from(style.sizes.0 + style.sizes.1).pow(2));
        let (points, steps) = if on_stub(&draft.points, at)
            || near
            || (draft.via_target == Some(at) && draft.changes.last().is_some_and(|(i, _)| i + 1 == draft.points.len()))
        {
            (draft.points.clone(), draft.steps.clone())
        } else {
            draft.course_to(at, style, true)
        };
        if points.len() > MAX_CENTERLINE_POINTS + 1 {
            out.error =
                Some(format!("A pair route has at most {MAX_CENTERLINE_POINTS} centerline points. Finish it here and continue with another."));
            return out;
        }
        let mut proposed = draft.clone();
        (proposed.points, proposed.steps) = (points, steps);
        proposed.via_target = Some(at);
        match proposed.switch_layer(next) {
            Ok(()) => state.pair.pending_via = Some(proposed),
            Err(error) => out.error = Some(error),
        }
        return out;
    }
    if keys.finish || action == Some(PairAction::Finish) {
        if state.pair.draft.is_some() {
            match commit(state, view.target.board, None) {
                Ok(command) => out.command = Some(command),
                Err(error) => out.error = Some(error),
            }
        }
        return out;
    }
    // The tool owns this gesture, so a release beyond the click tolerance still places.
    let place = action.is_none() && (response.clicked() || response.drag_stopped_by(PointerButton::Primary));
    if !place {
        return out;
    }
    let released = ui.input(|input| {
        input.events.iter().rev().find_map(|event| match event {
            egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers } => Some((*pos, *modifiers)),
            _ => None,
        })
    });
    let Some(pointer) =
        released.map(|(pos, _)| pos).or_else(|| response.interact_pointer_pos()).filter(|point| pointer_over_canvas(response, *point))
    else {
        return out;
    };
    let snap_to_grid = !released.map_or_else(|| ui.input(|input| input.modifiers.ctrl), |(_, modifiers)| modifiers.ctrl);
    let Ok(layer_id) = Uuid::parse_str(layer) else { return out };
    let Some(draft) = &state.pair.draft else {
        // Start on a pad of a saved pair, or explain why not.
        let started = pad_at(pointer, camera, rect, view, layer_id)
            .ok_or_else(|| "Click a pad of a saved differential pair to start routing it.".to_owned())
            .and_then(|hit| start_ends(view, layer_id, hit))
            .and_then(|(pair, start)| state.pair.adopt_defaults(view, &start, layer_id).map(|clearance_nm| (pair, start, clearance_nm)));
        match started {
            Ok((pair, start, clearance_nm)) => {
                let points = vec![start.midpoint()];
                state.pair.drop_draft();
                state.pair.draft = Some(Draft {
                    source,
                    layer: layer.to_owned(),
                    changes: Vec::new(),
                    via_target: None,
                    pair,
                    start,
                    points,
                    steps: Vec::new(),
                    clearance_nm,
                });
            }
            Err(error) => out.error = Some(error),
        }
        return out;
    };
    let (target, error) = target_at(pointer, camera, rect, view, draft, snap_to_grid);
    if let Some(error) = error {
        out.error = Some(error);
        return out;
    }
    match target {
        Target::Pads(_) => match commit(state, view.target.board, Some(target)) {
            Ok(command) => out.command = Some(command),
            Err(error) => out.error = Some(error),
        },
        Target::Free(at) => {
            // A click on a start pad, such as the second click of a double-click there, adds nothing.
            let on_start = pad_at(pointer, camera, rect, view, layer_id).is_some_and(|hit| draft.start.contains(&hit.pad.footprint, &hit.pad.number));
            if !on_start {
                state.pair.pending = Some((at, response.double_clicked()));
                settle_click(state, view.target.board, &mut out);
                if state.pair.pending.is_some() {
                    ui.ctx().request_repaint();
                }
            }
        }
    }
    out
}

/// Only fix geometry checked by the worker for this click. Pointer motion must not
/// substitute another target while validation runs. Refusal leaves the prior prefix intact.
fn settle_click(state: &mut State, board: Uuid, out: &mut Interaction) {
    let style = state.pair.style(state.corners);
    let pair = &mut state.pair;
    let (Some((at, finish)), Some(draft)) = (pair.pending, &mut pair.draft) else { return };
    let target = Target::Free(at);
    let Some(request) = params(draft, &target, (style, pair.converge), board, true) else {
        pair.pending = None;
        return;
    };
    if pair.requested.as_ref() != Some(&request) {
        return;
    }
    if let Some(reason) = state.preparation.refusal() {
        pair.pending = None;
        out.error = Some(reason.to_owned());
        return;
    }
    if state.preparation.ready_report().is_none() {
        return;
    }
    pair.pending = None;
    let (points, steps) = centerline(draft, &target, style);
    if points.len() > MAX_CENTERLINE_POINTS {
        out.error = Some(format!("A pair route has at most {MAX_CENTERLINE_POINTS} centerline points. Finish it here and continue with another."));
        return;
    }
    draft.points.truncate(1);
    draft.points.extend(points);
    // The checked steps count from the join; the draft's count from the start pads' midpoint.
    draft.steps = shifted(&steps, 1);
    if finish && draft.points.len() > 3 {
        match commit(state, board, None) {
            Ok(command) => out.command = Some(command),
            Err(error) => out.error = Some(error),
        }
    }
}

/// Use the proposed via frame's fixed endpoint for validation. The current draft and canvas
/// layer remain active until that exact dry run is ready.
fn via_preview(pair: &PairTool, draft: &Draft, corners: Posture, board: Uuid) -> Option<Value> {
    let target = Target::Free(*draft.points.last()?);
    params(draft, &target, (pair.style(corners), pair.converge), board, true)
}

/// Adopt a validated via step, or leave the current draft intact on refusal.
fn settle_via(state: &mut State, board: Uuid, out: &mut Interaction) {
    let corners = state.corners;
    let pair = &mut state.pair;
    let Some(proposed) = &pair.pending_via else { return };
    let Some(request) = via_preview(pair, proposed, corners, board) else {
        pair.pending_via = None;
        return;
    };
    if pair.requested.as_ref() != Some(&request) {
        return;
    }
    if let Some(reason) = state.preparation.refusal() {
        pair.pending_via = None;
        out.error = Some(reason.to_owned());
    } else if state.preparation.ready_report().is_some() {
        out.switch_layer = Some(proposed.current_layer().to_owned());
        pair.draft = pair.pending_via.take();
    }
}

/// Request the dry run for the pointer's current target on the view's copper worker, and adopt
/// its validated tracks once they answer the latest request. A pointer outside the canvas keeps
/// the last target. Nothing is requested while a commit is pending or before a second
/// centerline point exists; a refusal stays in the worker's status for the status bar.
pub(super) fn prepare_preview(response: &Response, camera: &Camera, view: BoardView<'_>, state: &mut State, active: Option<&str>) {
    let rect = response.rect;
    let Some(draft) = &state.pair.draft else { return };
    if state.preparation.committing() || Some(draft.current_layer()) != active {
        return;
    }
    if let Some((at, _)) = state.pair.pending {
        state.pair.target = Some(Target::Free(at));
    } else if let Some(pointer) = menu_anchor(response).or_else(|| response.hover_pos()).filter(|point| rect.contains(*point)) {
        let snap_to_grid = !response.ctx.input(|input| input.modifiers.ctrl);
        // A click on a pair pad whose partner cannot be found is refused, so nothing is previewed there.
        let (target, refusal) = target_at(pointer, camera, rect, view, draft, snap_to_grid);
        state.pair.target = refusal.is_none().then_some(target);
    }
    let pair = &state.pair;
    let request = match &pair.pending_via {
        Some(proposed) => via_preview(pair, proposed, state.corners, view.target.board),
        None => pair.target.as_ref().and_then(|target| params(draft, target, (pair.style(state.corners), pair.converge), view.target.board, true)),
    };
    let Some(params) = request else {
        state.preparation.cancel();
        state.pair.requested = None;
        return;
    };
    let command = Command::new(draft.source, ROUTE_PAIR, params.clone());
    if state.preparation.request(command, active.map(str::to_owned), (state.width_nm, state.via_diameter_nm, state.via_drill_nm), false).is_err() {
        return;
    }
    let shown = state.preparation.ready_report().and_then(|report| Shown::from_report(params.clone(), &report["route_pair"]));
    let pair = &mut state.pair;
    pair.requested = Some(params);
    if shown.is_some() {
        pair.shown = shown;
    }
}

/// Whether a dry run and the command that commits a route ask for the same tracks.
fn same_route(preview: &Value, finished: &Value) -> bool {
    let asked = |params: &Value| {
        let mut params = params.clone();
        if let Some(fields) = params.as_object_mut() {
            fields.remove("dry_run");
        }
        params
    };
    asked(preview) == asked(finished)
}

/// Paint the draft: both tracks of the latest validated preview with their clearance halo, each
/// section in its layer's colour, and its via pairs (all dimmed while a newer request is pending
/// or was refused), the centerline guide, markers on the start and end pads, and the routing
/// crosshair at the target. Before a route starts, only the crosshair follows the pointer. A corner
/// radius that was just stepped shows beside the pointer for a moment.
pub(super) fn paint(painter: &egui::Painter, response: &Response, camera: &Camera, view: BoardView<'_>, state: &State, appearance: &Appearance) {
    let rect = response.rect;
    let anchor = menu_anchor(response);
    let pointer = anchor.or_else(|| response.hover_pos()).filter(|point| rect.contains(*point));
    let pair = &state.pair;
    if let Some(draft) = &pair.draft {
        if let Some(shown) = &pair.shown {
            // While a finished route is being published, only its own tracks are current.
            let current = match state.preparation.committing_params() {
                Some(finished) => same_route(&shown.params, finished),
                None => Some(&shown.params) == pair.requested.as_ref() && state.preparation.refusal().is_none(),
            };
            let dimmed = pcbcraft_chrome::board::deferred_preview_painter(painter);
            let p = if current { painter } else { &dimmed };
            let width = width_px(camera, rect, shown.width_nm);
            let clearance = width_px(camera, rect, draft.clearance_nm);
            for clearance in [Some(clearance), None] {
                for (layer, track) in &shown.sections {
                    let path = track.iter().map(|point| camera.screen(*point, rect)).collect();
                    pcbcraft_chrome::board::routing_path(p, path, width, clearance, layer_color(view, appearance, layer));
                }
            }
            for at in &shown.vias {
                pcbcraft_chrome::board::via(
                    p,
                    camera.screen(*at, rect),
                    width_px(camera, rect, shown.via_diameter_nm) / 2.,
                    width_px(camera, rect, shown.via_drill_nm) / 2.,
                    false,
                    true,
                    None,
                );
            }
        }
        let target = pair.target.as_ref().map_or_else(|| Target::Free(*draft.points.last().unwrap_or(&draft.start.midpoint())), Clone::clone);
        let (points, steps) = centerline(draft, &target, pair.style(state.corners));
        let guide = pair_centerline(&points, &steps, pair.width_nm + pair.gap_nm, pair.radius_nm).unwrap_or(points);
        for segment in guide.windows(2) {
            pcbcraft_chrome::board::airwire(painter, camera.screen(segment[0], rect), camera.screen(segment[1], rect));
        }
        // Where the pair joins, fixed or still following the pointer.
        if let Some(join) = guide.first().filter(|_| !matches!(target, Target::Pads(_)) || draft.points.len() > 1) {
            pcbcraft_chrome::board::drawing_target(painter, camera.screen(*join, rect));
        }
        let end = match &target {
            Target::Pads(end) => Some(end),
            Target::Free(_) => None,
        };
        for pad in [&draft.start.positive, &draft.start.negative].into_iter().chain(end.into_iter().flat_map(|end| [&end.positive, &end.negative])) {
            pcbcraft_chrome::board::drawing_target(painter, camera.screen(pad.center, rect));
        }
        if anchor.is_none()
            && let Some(pointer) = pointer
        {
            painter.ctx().set_cursor_icon(egui::CursorIcon::None);
            // A click fixes the settled point that the guide ends on, not the pointer's grid point.
            let aim = if end.is_some() { target.point() } else { guide.last().copied().unwrap_or(target.point()) };
            pcbcraft_chrome::cursor::track(painter, pointer, camera.screen(aim, rect), end.is_some());
        }
    } else if anchor.is_none()
        && let Some(pointer) = pointer
    {
        let snap_to_grid = !painter.ctx().input(|input| input.modifiers.ctrl);
        painter.ctx().set_cursor_icon(egui::CursorIcon::None);
        pcbcraft_chrome::cursor::track(painter, pointer, camera.screen(grid_target(pointer, camera, rect, snap_to_grid), rect), false);
    }
    if let (Some(pointer), Some((label, until))) = (pointer, &pair.note) {
        let left = until - painter.ctx().input(|input| input.time);
        if left > 0. {
            let size = pcbcraft_chrome::board::dimension_label_size(painter, label);
            pcbcraft_chrome::board::dimension_label(painter, pointer + egui::vec2(16. + size.x / 2., 16. + size.y / 2.), label);
            painter.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn via_exit_keeps_direction_at_every_radius() {
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let fixed = [p(0, 0), p(4_000_000, 0)];
        for radius in [0, 500_000] {
            let sizes = (200_000, 200_000, radius);
            let via = |to, flipped, free| {
                course_from_via(&fixed, &[], to, Style { bend: Bend { flipped, ..Bend::default() }, offset: false, sizes }, free).0
            };
            let reachable = p(9_000_000, 2_000_000);
            let beside = p(6_000_000, 4_000_000);
            for flipped in [false, true] {
                assert_eq!(
                    course_from_via(&fixed, &[], reachable, Style { bend: Bend { flipped, ..Bend::default() }, sizes, offset: false }, true).0[2..],
                    [p(7_000_000, 0), reachable]
                );
                assert_eq!(
                    course_from_via(&fixed, &[], beside, Style { bend: Bend { flipped, ..Bend::default() }, sizes, offset: false }, true).0[2..],
                    [p(6_000_000, 0)]
                );
                assert_eq!(
                    course_from_via(&fixed, &[], beside, Style { bend: Bend { flipped, ..Bend::default() }, sizes, offset: false }, false).0.last(),
                    Some(&beside)
                );
                let behind = p(1_000_000, 2_000_000);
                assert_eq!(
                    course_from_via(&fixed, &[], behind, Style { bend: Bend { flipped, ..Bend::default() }, sizes, offset: false }, true).0.last(),
                    Some(&behind)
                );
            }
        }
    }

    #[test]
    fn finish_ignores_only_the_dry_run_flag() {
        let fixed = json!({"points":[1,2]});
        assert!(same_route(&json!({"points":[1,2],"dry_run":true}), &fixed));
        assert!(!same_route(&json!({"points":[1,2,3],"dry_run":true}), &fixed));
    }

    /// A pointer or click on the stub fixed with the join, the join included, adds nothing while
    /// nothing follows the stub; points past it or beside it extend the route.
    #[test]
    fn a_point_on_the_join_stub_does_not_extend_the_route() {
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let points = [p(0, 0), p(0, -1_000_000), p(0, -1_450_000)];
        for at in [p(0, -1_000_000), p(0, -1_200_000), p(0, -1_450_000)] {
            assert!(on_stub(&points, at), "{at:?}");
        }
        for at in [p(0, -1_500_000), p(0, -900_000), p(10, -1_200_000)] {
            assert!(!on_stub(&points, at), "{at:?}");
        }
        assert!(!on_stub(&[points[0], points[1], points[2], p(500_000, -1_450_000)], p(0, -1_200_000)), "only while nothing follows the stub");
    }

    /// A zero board clearance does not start the pair with a gap the command refuses, and a gap
    /// beyond the board coordinate range is refused at the ribbon with the previous one kept.
    #[test]
    fn the_gap_starts_above_zero_and_stays_within_the_board_range() {
        let mut tool = PairTool::default();
        tool.defaults(250_000, 0);
        assert_eq!(tool.size(Size::Gap), FALLBACK_GAP_NM);
        tool.defaults(250_000, 150_000);
        assert_eq!(tool.size(Size::Gap), 150_000);
        assert!(tool.select(Size::Gap, MAX_CENTER_NM + 1).is_err());
        assert_eq!(tool.size(Size::Gap), 150_000);
    }

    /// A new width, gap or radius rebuilds the stub fixed with the join; a radius lengthens it by
    /// room for a corner at each end.
    #[test]
    fn a_size_change_refits_the_join_stub() {
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let mut points = vec![p(0, 0), p(0, -1_000_000), p(0, -1_450_000)];
        refit_stub(&mut points, 1_050_000);
        assert_eq!(points, [p(0, 0), p(0, -1_000_000), p(0, -2_050_000)]);
        points.push(p(1_000_000, -2_050_000));
        refit_stub(&mut points, 450_000);
        assert_eq!(points[2], p(0, -2_050_000), "a stub with vertices after it stays");
        let mut tool = PairTool::default();
        tool.defaults(250_000, 200_000);
        assert_eq!(stub_nm(tool.sizes()), 450_000);
        tool.select(Size::Radius, 300_000).unwrap();
        assert_eq!(stub_nm(tool.sizes()), 1_050_000);
    }

    /// A second `/` goes back even when the first choice was refused and the preview still shows
    /// the convergence it switched away from.
    #[test]
    fn switching_convergence_follows_the_choice_not_the_preview() {
        let mut tool = PairTool::default();
        tool.switch_converge();
        assert_eq!(tool.converge, Some("pads"));
        tool.switch_converge();
        assert_eq!(tool.converge, Some("pair"));
        tool.switch_converge();
        assert_eq!(tool.converge, Some("pads"));
    }

    /// A point in whole nanometres.
    fn p(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// A rounded corner is drawn along its arc, from where the arc leaves one line to where it
    /// meets the other, on its own layer only.
    #[test]
    fn a_rounded_corner_is_drawn_as_its_arc() {
        let arc = json!({"layer":"front","corner":p(10_000, 0),"center":p(6_000, 4_000),"start":p(6_000, 0),"end":p(10_000, 4_000),"direction":"clockwise"});
        let (corner, arcs) = ([p(0, 0), p(10_000, 0), p(10_000, 10_000)], [corner_arc(&arc).unwrap()]);
        assert_eq!(with_arcs(&corner, "back", &arcs), corner, "an arc on another layer is not this corner's");
        let path = with_arcs(&corner, "front", &arcs);
        assert_eq!((path[0], path[1]), (p(0, 0), p(6_000, 0)));
        assert_eq!(path[path.len() - 2..], [p(10_000, 4_000), p(10_000, 10_000)]);
        for point in &path[1..path.len() - 1] {
            let radius = ((point.x_nm - 6_000) as f64).hypot((point.y_nm - 4_000) as f64);
            assert!((radius - 4_000.).abs() < 1., "{point:?}");
            assert!(point.x_nm >= 6_000 && point.y_nm <= 4_000, "{point:?} is on the far side");
        }
    }

    /// A leg whose 45° or straight part is under the tolerance loses that part; a whole leg,
    /// a single straight or 45° segment and a coincident point are unchanged.
    #[test]
    fn settled_drops_sliver_parts_of_a_leg() {
        let from = p(0, 0);
        assert_eq!(settled(from, p(30_000, -2_540_000), Posture::Diagonal, 225_000), p(0, -2_540_000), "a 30 µm sideways step runs straight");
        assert_eq!(settled(from, p(-2_540_000, 30_000), Posture::Diagonal, 225_000), p(-2_540_000, 0));
        assert_eq!(
            settled(from, p(1_000_000, -1_030_000), Posture::Diagonal, 225_000),
            p(1_000_000, -1_000_000),
            "a 30 µm straight step stays on the 45° line"
        );
        assert_eq!(settled(from, p(500_000, -2_540_000), Posture::Diagonal, 225_000), p(500_000, -2_540_000), "a real jog is kept");
        assert_eq!(settled(from, p(100_000, 100_000), Posture::Diagonal, 200_000), p(100_000, 100_000), "one 45° segment");
        assert_eq!(settled(from, p(100_000, 100_000), Posture::Orthogonal, 200_000), p(0, 100_000), "two legs too short for the pair");
        for to in [p(0, -2_540_000), p(1_000_000, -1_000_000), from] {
            assert_eq!(settled(from, to, Posture::Diagonal, 225_000), to);
        }
    }

    /// A vertex fixed where an arc ends leaves no room for another bend there, so the next leg runs
    /// straight on and bends later, whichever posture is chosen. With room, or without a radius, the
    /// chosen posture stays.
    #[test]
    fn a_leg_runs_on_from_a_vertex_without_room_for_a_bend() {
        let sizes = (200_000, 200_000, 500_000);
        // The arc at (2, 0) takes tan(22.5°) × 0.7 mm ≈ 0.29 mm, of the 0.42 mm up to the fixed vertex.
        let fixed = [p(0, 0), p(2_000_000, 0), p(2_300_000, 300_000)];
        let on = centerline_to(&fixed, p(5_300_000, 1_300_000), Bend::default(), sizes);
        assert_eq!(on[2..], [p(2_300_000, 300_000), p(3_300_000, 1_300_000), p(5_300_000, 1_300_000)]);
        let sharp = centerline_to(&fixed, p(5_300_000, 1_300_000), Bend::default(), (200_000, 200_000, 0));
        assert_eq!(sharp[3], p(4_300_000, 300_000), "without a radius the bend is at the vertex");
        let far = [p(0, 0), p(2_000_000, 0), p(3_000_000, 1_000_000)];
        assert_eq!(centerline_to(&far, p(6_000_000, 2_000_000), Bend::default(), sizes)[3], p(5_000_000, 1_000_000), "there is room for both bends");
        // A second vertex on the same straight run counts the whole run.
        let split = [p(0, 0), p(2_000_000, 0), p(2_900_000, 900_000), p(3_000_000, 1_000_000)];
        assert_eq!(centerline_to(&split, p(6_000_000, 2_000_000), Bend::default(), sizes)[4], p(5_000_000, 1_000_000));
    }

    /// With 90° corners a leg runs horizontally, then vertically, or the other way round. It goes the
    /// way that does not turn back on the route, and a near miss of the line runs straight on.
    #[test]
    fn right_angle_legs_do_not_turn_back_on_the_route() {
        let sizes = (200_000, 200_000, 500_000);
        let across = Bend { posture: Posture::Orthogonal, flipped: false };
        let fixed = [p(0, 0), p(5_000_000, 0)];
        let line = centerline_to(&fixed, p(9_000_000, 4_000_000), across, sizes);
        assert_eq!(line[2..], [p(9_000_000, 0), p(9_000_000, 4_000_000)]);
        let line = centerline_to(&fixed, p(9_000_000, 4_000_000), Bend { flipped: true, ..across }, sizes);
        assert_eq!(line[2..], [p(5_000_000, 4_000_000), p(9_000_000, 4_000_000)]);
        let line = centerline_to(&fixed, p(1_000_000, 4_000_000), across, sizes);
        assert_eq!(line[2..], [p(5_000_000, 4_000_000), p(1_000_000, 4_000_000)], "left of the last vertex it goes down first");
        assert_eq!(centerline_to(&fixed, p(9_000_000, 100_000), across, sizes)[2..], [p(9_000_000, 0)]);
        assert_eq!(centerline_to(&fixed, p(9_000_000, 3_900_000), across, sizes).len(), 4, "a leg near 45° keeps its corner");
    }

    /// A step keeps the direction, moves ahead until its bends fit, and leaves the next leg going
    /// the same way. Behind the route and without `offset` the leg is an angle.
    #[test]
    fn a_step_sideways_keeps_the_direction_of_the_route() {
        let style = Style { bend: Bend::default(), offset: true, sizes: (200_000, 200_000, 500_000) };
        let fixed = [p(0, 0), p(2_000_000, 0)];
        let (points, steps) = course_to(&fixed, &[], p(2_100_000, 100_000), style, true);
        assert_eq!(steps, [SidewaysStep { at: 1, early: false }]);
        let needed = step_ahead(100_000, 400_000, 500_000);
        assert!(points[2].y_nm == 100_000 && (points[2].x_nm - 2_000_000 - needed).abs() < 5, "{points:?}");
        assert!(pair_centerline(&points, &steps, 400_000, 500_000).is_ok());
        let pads = course_to(&fixed, &[], p(2_100_000, 100_000), style, false).0;
        assert_eq!(pads[2], p(2_100_000, 100_000), "end pads stay where they are");

        let (on, steps) = course_to(&points, &steps, p(9_000_000, 100_200), style, true);
        assert_eq!((on[3], steps.len()), (p(9_000_000, 100_000), 1), "straight on along the new line");
        let (turned, _) = course_to(&on, &steps, p(8_000_000, 3_000_000), style, true);
        assert!(turned.len() > 4, "a point behind is reached with an angle: {turned:?}");
        let angle = Style { offset: false, ..style };
        assert_eq!(
            course_to(&fixed, &[], p(6_000_000, 1_000_000), angle, true).0,
            centerline_to(&fixed, p(6_000_000, 1_000_000), Bend::default(), style.sizes)
        );

        // A route may start with a step. A 45° leg after it does not change the step's direction.
        let (first, steps) = course_to(&[p(0, 0)], &[], p(5_000_000, 700_000), style, true);
        assert_eq!((first.as_slice(), steps.len()), ([p(0, 0), p(5_000_000, 700_000)].as_slice(), 1));
        let next = Style { offset: false, bend: Bend { flipped: true, ..Bend::default() }, ..style };
        let (line, _) = course_to(&first, &steps, p(9_000_000, 2_000_000), next, true);
        assert!(line.len() > 3, "{line:?}");
        let drawn = pair_centerline(&line, &steps, 400_000, 500_000).unwrap();
        assert!(drawn[1].y_nm == 0 && drawn[1].x_nm > 0, "the step still leaves the pads horizontally: {drawn:?}");

        let diagonal = [p(0, 0), p(2_000_000, 2_000_000)];
        let (points, steps) = course_to(&diagonal, &[], p(4_000_000, 3_900_000), style, true);
        assert_eq!((points[2], steps.len()), (p(4_000_000, 3_900_000), 1));
    }

    /// GUI regression (#85): the start midpoint 37 µm off a 0.127 mm grid with a vertex clicked
    /// on the board grid above it. The old construction left a 37 µm 45° sliver at that vertex,
    /// so turning 90° to the right reversed the centerline. Settled, it runs straight up, then
    /// right, and passes the command's turn check.
    #[test]
    fn a_near_miss_vertex_does_not_reverse_the_centerline() {
        let start = p(37_000, 21_000);
        let sizes = (200_000, 250_000, 0);
        let fixed = centerline_to(&[start], p(0, -2_519_000), Bend::default(), sizes);
        assert_eq!(fixed, vec![start, p(37_000, -2_519_000)]);
        let line = centerline_to(&fixed, p(5_080_000, -2_519_000), Bend::default(), sizes);
        assert_eq!(line, vec![start, p(37_000, -2_519_000), p(5_080_000, -2_519_000)]);
        for triple in line.windows(3) {
            let (a, b) = (
                (triple[1].x_nm - triple[0].x_nm, triple[1].y_nm - triple[0].y_nm),
                (triple[2].x_nm - triple[1].x_nm, triple[2].y_nm - triple[1].y_nm),
            );
            assert!(a.0 * b.0 + a.1 * b.1 >= 0, "no turn sharper than 90°: {line:?}");
        }
    }

    /// After a via pair the route runs straight on: a point beside the line moves onto it, also with
    /// sharp corners, while a bend farther on is taken in the leg order that allows it.
    #[test]
    fn a_route_runs_straight_on_from_a_via_pair() {
        let fixed = [p(0, 0), p(5_000_000, 0)];
        let style = Style { bend: Bend::default(), offset: false, sizes: (200_000, 200_000, 0) };
        let south = p(5_400_000, 3_000_000);
        assert_eq!(course_to(&fixed, &[], south, style, true).0.last(), Some(&south), "without a via pair any turn is free");
        for flipped in [false, true] {
            let style = Style { bend: Bend { flipped, ..style.bend }, ..style };
            let points = course_from_via(&fixed, &[], p(9_000_000, 2_000_000), style, true).0;
            assert_eq!(points[1..], [p(5_000_000, 0), p(7_000_000, 0), p(9_000_000, 2_000_000)], "flipped {flipped}");
            assert_eq!(course_from_via(&fixed, &[], south, style, true).0[1..], [p(5_000_000, 0), p(5_400_000, 0)], "flipped {flipped}");
        }
        assert_eq!(course_from_via(&fixed, &[], south, style, false).0.last(), Some(&south), "end pads stay where they are");
        // A step that would bend at the via pair bends at its far end instead.
        for flipped in [false, true] {
            let style = Style { bend: Bend { flipped, ..style.bend }, offset: true, ..style };
            let steps = course_from_via(&fixed, &[], p(9_000_000, 1_000_000), style, true).1;
            assert_eq!(steps, [SidewaysStep { at: 1, early: false }], "flipped {flipped}");
        }
    }
}
