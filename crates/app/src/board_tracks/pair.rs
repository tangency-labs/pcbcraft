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
//! from the start pads' midpoint. Clicking where tracks of the same pair end in the open joins
//! them, with the last leg in line with them. Enter, End or a double-click finishes at the fixed
//! vertices without end pads.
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
use super::course::{
    Candidates, EndPads, Hit, NoEnd, Pad, Refusal, Sizes, Style, corner_arc, course_from_via, course_to, distance2, grid_from, pad_at, same_route,
    with_arcs,
};
use super::open_pairs::{Approach, OpenPair, open_pairs};
use super::planning::Bend;
use super::radius_step::{CornerRadius, Note, label_at};
use super::*;
use pcbcraft_engine::board::track::{
    BoardPair, MAX_WIDTH_NM, MIN_WIDTH_NM, PairRole, ROUTE_PAIR, SidewaysStep, pair_centerline, pair_for_membership,
};
use pcbcraft_engine::schematic::MAX_CENTER_NM;
use serde_json::Value;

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

/// An unfinished pair route captured with its input authority and starting layer.
#[derive(Clone, Debug)]
struct Draft {
    source: ViewInput,
    /// The copper layer the pair starts on, the command's `layer`.
    layer: String,
    /// Via pairs so far: the fixed vertex each sits at and the layer the route continues on,
    /// in increasing vertex order.
    changes: Vec<(usize, String)>,
    /// The pointer's point the last via pair was placed for. The via vertex may stop short of it,
    /// on the route's line, where a sideways step had no room; V again there keeps that vertex.
    via_target: Option<Point>,
    pair: BoardPair,
    start: Ends,
    /// The midpoint of the start pads, then where the pair joins, the end of the coupled stub that
    /// leaves the join, where the join was clicked (see [`join_stub`]), and the fixed centerline
    /// vertices.
    points: Vec<Point>,
    /// Segments between fixed vertices that step sideways, by the index of their first vertex.
    steps: Vec<SidewaysStep>,
    /// The larger class clearance of the two start pads, for the clearance halo.
    clearance_nm: i64,
    /// Where tracks of the pair already on the board end in the open, for this route to meet.
    open: Vec<OpenPair>,
    /// The pads it can end on, once found.
    end_pads: Option<EndPads>,
    /// Between each positive pad it can end on and that pad's partner, the centerline point a
    /// route ending there runs to; found with `end_pads`.
    middles: Vec<Point>,
}

impl Draft {
    /// The course from the join on, with the steps counted from it, as the command gets
    /// it. The whole draft before the join is fixed.
    fn course_after_join(&self, to: Point, style: Style, free: bool) -> (Vec<Point>, Vec<SidewaysStep>) {
        let at_via = self.changes.last().is_some_and(|(vertex, _)| vertex + 1 == self.points.len());
        let course = if at_via { course_from_via } else { course_to };
        match self.points.split_first() {
            Some((_, from_join)) if !from_join.is_empty() => course(from_join, &shifted(&self.steps, -1), to, style, free),
            _ => course(&self.points, &self.steps, to, style, free),
        }
    }

    /// The centerline to `target` from the join on, as the command gets it (see
    /// [`Self::course_after_join`]): to a free point as [`Self::course_after_join`] extends it, to pads centred on
    /// them and square to them where there is room (see [`pad_entry`]), else to their midpoint, and
    /// straight into open tracks.
    fn course(&self, target: &Target, style: Style) -> (Vec<Point>, Vec<SidewaysStep>) {
        match target {
            Target::Pads(ends) => {
                let from = self.points.last().copied().unwrap_or_else(|| self.start.midpoint());
                let entry = pad_entry(from, ends, style.sizes.pitch_nm);
                // The lead and midpoint are exact targets, so suppress near-line settling.
                let mut style = style;
                style.sizes.pitch_nm = 0;
                match entry {
                    Some((lead, split)) => {
                        let (mut points, steps) = self.course_after_join(lead, style, false);
                        points.push(split);
                        // A short lead can leave too little forward room for a sideways step.
                        if pair_centerline(&points, &steps, style.sizes.span_nm, style.sizes.radius_nm).is_err() {
                            return self.course_after_join(ends.midpoint(), style, false);
                        }
                        (points, steps)
                    }
                    None => self.course_after_join(ends.midpoint(), style, false),
                }
            }
            Target::Free(point, axes) => {
                // Only protect the aligned coordinate. Settling the other axis avoids
                // adding a tiny extra turn when the join stub ends just off the grid.
                let course = self.course_after_join(*point, style, true);
                if !style.offset
                    && self.changes.last().is_none_or(|(v, _)| v + 1 != self.points.len())
                    && let Some(end) = course.0.last()
                    && ((axes.0 && end.x_nm != point.x_nm) || (axes.1 && end.y_nm != point.y_nm))
                {
                    let mut exact = style;
                    exact.sizes.pitch_nm = 0;
                    return self.course_after_join(*point, exact, true);
                }
                course
            }
            Target::Open(open) => {
                let (a, b) = (self.start.positive.center, self.start.negative.center);
                let side_by_side = (a.x_nm - b.x_nm).abs() > (a.y_nm - b.y_nm).abs();
                let approach = Approach::new(style, side_by_side, 0);
                match self.points.split_first() {
                    Some((_, from_join)) if !from_join.is_empty() => {
                        let steps = shifted(&self.steps, -1);
                        if self.changes.last().is_some_and(|(vertex, _)| vertex + 1 == self.points.len())
                            && let Some((x, y)) = super::course::incoming(from_join, &steps, style.sizes)
                        {
                            let mut fixed = from_join.to_vec();
                            let last = from_join[from_join.len() - 1];
                            if open.straight_from(last, (x, y)) {
                                fixed.push(open.middle());
                                return (fixed, steps);
                            }
                            let lead = Point {
                                x_nm: last.x_nm + (approach.lead_nm as f64 * x).round() as i64,
                                y_nm: last.y_nm + (approach.lead_nm as f64 * y).round() as i64,
                            };
                            if lead != open.middle() {
                                fixed.push(lead);
                            }
                            return open.course(&fixed, &steps, approach);
                        }
                        open.course(from_join, &steps, approach)
                    }
                    _ => open.course(&self.points, &self.steps, approach),
                }
            }
        }
    }

    /// Compare lanes using the first fixed run or, before the join is fixed, the proposed
    /// run to this row. Both snapping and endpoint markers use this decision.
    fn matches_order(&self, open: &OpenPair, style: Style) -> bool {
        let mut pads = [self.start.positive.center, self.start.negative.center];
        // A reversal changes left and right relative to the run without crossing the tracks.
        for &(index, _) in &self.changes {
            if index > 0 && index + 1 == self.points.len() {
                let steps = shifted(&self.steps, -1);
                if let Some((x, y)) = super::course::incoming(&self.points[1..], &steps, style.sizes) {
                    let last = self.points[index];
                    let end = open.middle();
                    if open.straight_from(last, (x, y)) && (end.x_nm - last.x_nm) as f64 * x + (end.y_nm - last.y_nm) as f64 * y < 0. {
                        pads.swap(0, 1);
                    }
                }
            } else if index > 0 && index + 1 < self.points.len() {
                let [a, b, c] = [self.points[index - 1], self.points[index], self.points[index + 1]];
                let (x, y) = (i128::from(b.x_nm - a.x_nm), i128::from(b.y_nm - a.y_nm));
                let (dx, dy) = (i128::from(c.x_nm - b.x_nm), i128::from(c.y_nm - b.y_nm));
                if x * dy == y * dx && x * dx + y * dy < 0 {
                    pads.swap(0, 1);
                }
            }
        }
        if self.points.len() >= 3 {
            return open.matches_order(pads, &self.points[1..]);
        }
        let (course, _) = self.course(&Target::Open(*open), style);
        open.matches_order(pads, &course)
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

/// Where the centerline goes after its fixed vertices: a free point, the pads it ends on, or the
/// open ends of tracks of the same pair.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Free(Point, (bool, bool)),
    Pads(Ends),
    Open(OpenPair),
}

impl Target {
    /// The centerline's last point for this target.
    fn point(&self) -> Point {
        match self {
            Self::Free(point, _) => *point,
            Self::Pads(ends) => ends.midpoint(),
            Self::Open(open) => open.middle(),
        }
    }
}

/// Measured lengths from a `pcb.route_pair` report, for the status-bar readout: pair name,
/// each member's uncoupled fan-in/fan-out lengths (start and optional end), coupled lengths and
/// skew (positive minus negative).
#[derive(Clone, Debug, PartialEq, Eq)]
struct PairLengths {
    name: String,
    uncoupled_nm: [(i64, Option<i64>); 2],
    coupled_nm: [i64; 2],
    skew_nm: i64,
}

impl PairLengths {
    /// Read length measurements from a `route_pair` report; `None` when a required field is absent.
    fn from_report(report: &Value) -> Option<Self> {
        let name = report["name"].as_str()?.to_owned();
        let member = |role: &str| {
            let row = &report[role];
            let start = row["fan_in_nm"]["start"].as_i64()?;
            let end = row["fan_in_nm"]["end"].as_i64();
            let coupled = row["coupled_nm"].as_i64()?;
            Some(((start, end), coupled))
        };
        let (positive, positive_coupled) = member("positive")?;
        let (negative, negative_coupled) = member("negative")?;
        let skew_nm = report["skew_nm"].as_i64()?;
        Some(Self { name, uncoupled_nm: [positive, negative], coupled_nm: [positive_coupled, negative_coupled], skew_nm })
    }

    /// Format the pair's uncoupled start and end lengths, coupled length and skew in `unit`.
    fn format(&self, unit: units::Unit) -> String {
        let fmt = |nm: i64| units::label(nm, unit);
        let [(pos_start, pos_end), (neg_start, neg_end)] = self.uncoupled_nm;
        let end = match (pos_end, neg_end) {
            (Some(pos), Some(neg)) => format!("+ {} / − {}", fmt(pos), fmt(neg)),
            (Some(pos), None) => format!("+ {} / − —", fmt(pos)),
            (None, Some(neg)) => format!("+ — / − {}", fmt(neg)),
            (None, None) => "—".to_owned(),
        };
        let coupled = if self.coupled_nm[0] == self.coupled_nm[1] {
            fmt(self.coupled_nm[0])
        } else {
            format!("+ {} / − {}", fmt(self.coupled_nm[0]), fmt(self.coupled_nm[1]))
        };
        format!(
            "{} · uncoupled start + {} / − {}, end {} · coupled {} · skew {}",
            self.name,
            fmt(pos_start),
            fmt(neg_start),
            end,
            coupled,
            fmt(self.skew_nm),
        )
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
    /// Measured lengths from the dry-run report, when present.
    lengths: Option<PairLengths>,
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
            lengths: PairLengths::from_report(report),
        })
    }
}

/// Which pair dimension a ribbon field edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Size {
    Width,
    Gap,
    /// The inner track's corner radius; zero keeps sharp corners.
    Radius,
}

/// The Route Differential Pair tool of one board view, never saved in files.
#[derive(Debug, Default)]
pub(crate) struct PairTool {
    /// The tool is armed; clicks start and extend pair routes.
    pub(crate) tool: bool,
    draft: Option<Draft>,
    /// Free click and double-click intent held until this exact vertex passes its dry run.
    pending: Option<(Point, (bool, bool), bool)>,
    /// A proposed via step held until its exact dry run passes.
    pending_via: Option<Draft>,
    /// Last refusal from this tool, so recovery never clears a different status message.
    pub(crate) notice: Option<String>,
    /// The latest pointer target, kept when the pointer leaves the canvas.
    target: Option<Target>,
    /// Why the pad under the pointer cannot end the route, shown at the pointer.
    off_route: Option<String>,
    /// The latest dry-run request, so painting can tell a current preview from an older one.
    requested: Option<Value>,
    shown: Option<Shown>,
    /// Measured lengths of the last finished pair, kept until the next edit, undo, draft or cancel.
    committed: Option<(BoardTarget, u64, PairLengths)>,
    /// Last validated click, not the newer pointer request.
    fixed_ink: Option<Shown>,
    /// Undo can stop inside a multi-vertex click; validate the shortened course before comparing ink.
    refresh_fixed: bool,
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
    /// Corner radius of the inner track.
    pub(crate) radius: CornerRadius,
    /// Whether the next leg steps sideways and keeps its direction, instead of turning.
    offset: bool,
    note: Note,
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
        self.committed = None;
        self.drop_draft();
    }

    /// Drop the draft and everything previewed for it, keeping the tool armed.
    fn drop_draft(&mut self) {
        self.pending = None;
        self.pending_via = None;
        self.draft = None;
        self.target = None;
        self.off_route = None;
        self.requested = None;
        self.shown = None;
        self.fixed_ink = None;
        self.refresh_fixed = false;
        self.radius.forget_steps();
        self.note = Note::default();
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
        if self.pending.is_some() || self.via_pending() {
            return;
        }
        self.offset = !self.offset;
        self.requested = None;
        let label = if self.offset { "Sideways offset" } else { "Angle" };
        self.note.show(label, ctx);
    }

    /// How the next leg is drawn, with 45° or 90° `corners`.
    fn style(&self, corners: Posture) -> Style {
        Style { bend: Bend { posture: corners, flipped: self.diagonal_first }, offset: self.offset, sizes: self.sizes() }
    }

    /// Show the corners just chosen at the pointer for a moment.
    pub(crate) fn note_corners(&mut self, corners: Posture, ctx: &egui::Context) {
        let label = if corners == Posture::Orthogonal { "90° corners" } else { "45° corners" };
        self.note.show(label, ctx);
    }

    /// Apply this frame's corner radius steps: those queued by the shortcuts and the menu, and the
    /// wheel turned over the canvas with Alt held, which is taken from the input so it does not zoom
    /// too. The steps are round numbers in `unit` (see [`radius_step::stepped`]). The ribbon field
    /// follows, also while it is being edited, and the new value shows at the pointer for a moment.
    /// Drop partial and queued input while disarmed, disabled or waiting for a click or via to validate.
    pub(crate) fn step_radius(&mut self, response: &Response, enabled: bool, unit: units::Unit, keymap: &crate::keymap::Keymap) {
        if !self.tool || !enabled || self.pending.is_some() || self.pending_via.is_some() {
            if self.tool && enabled {
                self.radius.discard_input(response);
            } else {
                self.radius.forget_steps();
            }
            return;
        }
        self.keys = [crate::keymap::BOARD_RADIUS_UP, crate::keymap::BOARD_RADIUS_DOWN, crate::keymap::BOARD_ROUTE_OFFSET]
            .map(|id| keymap.display_or_empty(id));
        let before = self.radius.nm;
        if let Some(label) = self.radius.step(response, self.width_nm, unit) {
            if self.radius.nm != before {
                self.requested = None;
            }
            self.refit_stub();
            self.text[2] = units::edit_label(self.radius.nm, unit);
            self.note.show(label, &response.ctx);
        }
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
            "Route pair · Click to fix a vertex · Click an outlined pad or an open end of the pair to finish · / flip{}{}{} · V via pair · Backspace undo · Enter or End finish · Esc cancel",
            key(crate::keymap::BOARD_ROUTE_OFFSET, "offset"),
            key(crate::keymap::BOARD_RADIUS_DOWN, "smaller radius"),
            key(crate::keymap::BOARD_RADIUS_UP, "larger radius"),
        )
    }

    /// Find the pads with a partner that the route in progress can end on, if not yet done for
    /// the layer it is on.
    pub(super) fn find_end_pads(&mut self, view: BoardView<'_>) {
        let Some(draft) = &mut self.draft else { return };
        let Ok(layer) = Uuid::parse_str(draft.current_layer()) else { return };
        if draft.end_pads.as_ref().is_none_or(|ends| ends.layer != layer) {
            let pads = partners(view, layer, &draft.pair, Some(&draft.start));
            let has_partner = |net, pad: &Pad| draft.pair.role(net).is_some_and(|role| pads.nearest(draft.pair.partner(role), pad).is_ok());
            draft.end_pads = Some(EndPads::new(layer, &pads, has_partner));
            let (positive, negative) = (draft.pair.positive, draft.pair.negative);
            let mut middles = Vec::new();
            for (net, other) in [(positive, negative), (negative, positive)] {
                for pad in pads.on(net) {
                    if let Ok(partner) = pads.nearest(other, pad) {
                        middles.push(ends(PairRole::Positive, pad.clone(), partner.clone()).midpoint());
                    }
                }
            }
            middles.sort_unstable_by_key(|p| (p.x_nm, p.y_nm));
            middles.dedup();
            draft.middles = middles;
        }
    }

    /// The pads the route in progress can end on.
    pub(super) fn end_pads(&self) -> Option<&EndPads> {
        self.draft.as_ref()?.end_pads.as_ref()
    }

    /// Why the pad under the pointer cannot end the route, if it cannot.
    #[cfg(test)]
    pub(crate) fn off_route(&self) -> Option<&str> {
        self.off_route.as_deref()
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
            self.committed = None;
        }
        true
    }

    /// The published route ends its draft and keeps its length readout while the board stays at
    /// that revision; the tool stays armed for the next pair.
    pub(super) fn published(&mut self, committed: Option<(BoardTarget, u64, &Value)>) {
        if self.tool {
            self.drop_draft();
            self.committed = committed.and_then(|(board, rev, report)| Some((board, rev, PairLengths::from_report(&report["route_pair"])?)));
        }
    }

    /// The previewed tracks when they answer the live request or the commit being published, with
    /// no refusal on the current request.
    fn shown_current(&self, committing: Option<&Value>, refused: bool) -> Option<&Shown> {
        let shown = self.shown.as_ref()?;
        let current = match committing {
            Some(finished) => same_route(&shown.params, finished),
            None => Some(&shown.params) == self.requested.as_ref() && !refused,
        };
        current.then_some(shown)
    }

    /// Status-bar length readout for the current validated preview while routing, or for the last
    /// finished pair while the board stays at its published revision. Stale previews, refusals,
    /// later edits, undo, layer changes and board switches return `None`.
    pub(super) fn readout(
        &self,
        (committing, refused): (Option<&Value>, bool),
        (source, active_layer): (Option<ViewInput>, Option<&str>),
        (target, revision): (Option<BoardTarget>, u64),
        unit: units::Unit,
    ) -> Option<String> {
        if !self.tool {
            return None;
        }
        if let Some(draft) = &self.draft {
            if Some(draft.source) != source || Some(draft.current_layer()) != active_layer {
                return None;
            }
            return self.shown_current(committing, refused)?.lengths.as_ref().map(|lengths| lengths.format(unit));
        }
        self.committed.as_ref().filter(|(board, at, _)| Some(*board) == target && *at == revision).map(|(_, _, lengths)| lengths.format(unit))
    }

    /// Whether a pair route is in progress.
    pub(crate) fn routing(&self) -> bool {
        self.draft.is_some()
    }

    /// A changed ribbon field needs its focus-loss pass, even before pickup. Disarming
    /// hides both fields without that pass, so their old flags no longer own input.
    pub(super) fn has_pending_edit(&self) -> bool {
        self.routing() || (self.tool && self.editing.into_iter().zip(self.edited).any(|(editing, edited)| editing && edited))
    }

    /// Forget explicit width and gap choices, after a board or rule change.
    pub(super) fn reset_sizes(&mut self) {
        self.width_override = None;
        self.gap_override = None;
    }

    /// Show the board's preferred width and clearance until a pickup reads the pair's class
    /// rules; explicit choices keep priority.
    pub(super) fn defaults(&mut self, width_nm: i64, gap_nm: i64) {
        let before = (self.width_nm, self.gap_nm);
        self.width_nm = self.width_override.unwrap_or(width_nm);
        self.gap_nm = self.gap_override.unwrap_or_else(|| default_gap(gap_nm));
        if (self.width_nm, self.gap_nm) != before {
            self.requested = None;
        }
    }

    /// The width, gap or corner radius the next request uses.
    pub(crate) fn size(&self, size: Size) -> i64 {
        match size {
            Size::Width => self.width_nm,
            Size::Gap => self.gap_nm,
            Size::Radius => self.radius.nm,
        }
    }

    /// The dimensions the next request's centerline bends with.
    fn sizes(&self) -> Sizes {
        let pitch_nm = self.width_nm + self.gap_nm;
        Sizes { pitch_nm, span_nm: pitch_nm, radius_nm: self.radius.nm }
    }

    /// The explicit width, gap or radius choice, if one was made.
    #[cfg(test)]
    pub(crate) fn chosen(&self, size: Size) -> Option<i64> {
        match size {
            Size::Width => self.width_override,
            Size::Gap => self.gap_override,
            Size::Radius => Some(self.radius.nm).filter(|radius| *radius > 0),
        }
    }

    /// Choose a width, gap or corner radius explicitly. It applies to the current draft at once and to
    /// later pickups: a width or gap until the board or its rules change, and a radius, which no rule
    /// sets, until another is chosen. Refused, unchanged, outside the width limits, for a gap that is
    /// not above zero or beyond the board coordinate range, which `pcb.route_pair` refuses, or for a
    /// radius below zero or above the command's limit.
    pub(crate) fn select(&mut self, size: Size, value: i64) -> Result<(), String> {
        let changed = self.size(size) != value;
        if !matches!(size, Size::Radius) && changed && self.draft.as_ref().is_some_and(|draft| draft.points.len() > 3) {
            return Err("Backspace to the pair join before changing the width or gap.".into());
        }
        match size {
            Size::Width if !(MIN_WIDTH_NM..=MAX_WIDTH_NM).contains(&value) => {
                Err(format!("Pair width must be between {MIN_WIDTH_NM} nm and {MAX_WIDTH_NM} nm."))
            }
            Size::Gap if value <= 0 => Err("Pair gap must be above zero.".into()),
            Size::Gap if value > MAX_CENTER_NM => Err(format!("Pair gap must be at most {MAX_CENTER_NM} nm.")),
            Size::Radius => {
                self.radius.select(value)?;
                if changed {
                    self.requested = None;
                }
                self.refit_stub();
                Ok(())
            }
            Size::Width => {
                self.width_nm = value;
                self.width_override = Some(value);
                if changed {
                    self.requested = None;
                }
                self.refit_stub();
                Ok(())
            }
            Size::Gap => {
                self.gap_nm = value;
                self.gap_override = Some(value);
                if changed {
                    self.requested = None;
                }
                self.refit_stub();
                Ok(())
            }
        }
    }

    /// Rebuild the coupled stub fixed with the join at the current pitch and radius, while nothing
    /// follows it. Once later vertices are fixed the stub stays, and the command names a bend the
    /// new sizes no longer fit.
    /// A layer change also fixes an otherwise unfollowed stub.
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

    #[cfg(test)]
    pub(crate) fn fixed_tracks(&self) -> Option<[&[Point]; 2]> {
        self.fixed_ink.as_ref().map(|shown| [shown.positive.as_slice(), shown.negative.as_slice()])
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
pub(super) fn default_gap(clearance_nm: i64) -> i64 {
    if clearance_nm > 0 { clearance_nm } else { FALLBACK_GAP_NM }
}

/// The most centerline points `pcb.route_pair` takes.
const MAX_CENTERLINE_POINTS: usize = 256;

/// The gap a pair starts with on a board whose rules allow zero copper clearance.
const FALLBACK_GAP_NM: i64 = 100_000;

/// How long the coupled stub after the join is: one pitch, and with rounded corners room for a
/// corner at each end, so the inner track can turn at the join and again right after the stub.
fn stub_nm(Sizes { pitch_nm, radius_nm, .. }: Sizes) -> i64 {
    pitch_nm + 2 * radius_nm
}

/// Where the pair joins for a click at `end`, while that is still chosen, as `[join, end]`: a
/// coupled stub `length_nm` long (see [`stub_nm`]) that ends at `end`, in the nearest of the eight
/// directions from `middle`, the start pads' midpoint, so the join lies that far before the click,
/// towards the start pads. The pair never runs past the click.
///
/// With less room than that between `middle` and `end` along the stub's direction, the stub takes
/// half of it and leaves the rest for the tracks to come together; the command refuses what still
/// does not fit. `None` when there is no room at all, as for a click on the midpoint itself.
fn join_stub(middle: Point, end: Point, length_nm: i64) -> Option<Vec<Point>> {
    let (dx, dy) = ((end.x_nm - middle.x_nm) as f64, (end.y_nm - middle.y_nm) as f64);
    if dx == 0. && dy == 0. {
        return None;
    }
    let octant = (dy.atan2(dx) / std::f64::consts::FRAC_PI_4).round();
    let (sx, sy) = ((octant * std::f64::consts::FRAC_PI_4).cos().round() as i64, (octant * std::f64::consts::FRAC_PI_4).sin().round() as i64);
    // A diagonal step of `length_nm / √2` on each axis keeps the stub at 45°.
    let diagonal = sx != 0 && sy != 0;
    let wanted = if diagonal { (length_nm as f64 / std::f64::consts::SQRT_2).ceil() as i64 } else { length_nm };
    // How far `end` lies from `middle` along the stub's direction, per axis moved.
    let along = ((end.x_nm - middle.x_nm) * sx + (end.y_nm - middle.y_nm) * sy) / if diagonal { 2 } else { 1 };
    let step = if along > wanted { wanted } else { along / 2 };
    if step <= 0 {
        return None;
    }
    Some(vec![Point { x_nm: end.x_nm - sx * step, y_nm: end.y_nm - sy * step }, end])
}

/// Rebuild the stub of `points`, the draft's start midpoint, join and stub end, `length_nm` long:
/// the stub end, where the join was clicked, stays and the join moves. Unchanged once later
/// vertices follow the stub.
fn refit_stub(points: &mut Vec<Point>, length_nm: i64) {
    if let [middle, _, end] = points[..]
        && let Some(stub) = join_stub(middle, end, length_nm)
    {
        points.truncate(1);
        points.extend(stub);
    }
}

/// The centerline and sideways steps that the command gets for the draft extended to `target`.
/// Before the join is fixed it is [`join_stub`] ending at a free target, and the whole route from the
/// start pads' midpoint to end pads or open tracks. After it, [`Draft::course`].
fn centerline(draft: &Draft, target: &Target, style: Style) -> (Vec<Point>, Vec<SidewaysStep>) {
    match (draft.points.as_slice(), target) {
        ([middle], Target::Free(join, _)) => (join_stub(*middle, *join, stub_nm(style.sizes)).unwrap_or_default(), Vec::new()),
        ([_, from_join @ ..], Target::Free(at, _)) if draft.changes.is_empty() && on_stub(&draft.points, *at) => {
            (from_join.to_vec(), shifted(&draft.steps, -1))
        }
        _ => draft.course(target, style),
    }
}

/// Two pitches of straight track into each end pad after its 45° leg, as at the start pads.
const PAD_ENTRY_PITCHES: i64 = 2;

/// Where a route from `from` to the pads `ends` lines up with them and where it splits, as
/// `(lead, split)`: both on the line through the pads' midpoint square to the line between the pads,
/// on the side `from` is on. The split lies back from the midpoint by how far each pad lies outside
/// the pitch, plus [`PAD_ENTRY_PITCHES`] pitches, so each track leaves the run with a 45° leg and
/// runs into its pad straight, as it leaves the start pads; the lead lies one pitch further back,
/// so the run reaches the split along that line. `None` when the line between the pads is not
/// horizontal, vertical or 45°, or `from` is not farther from the pads than the lead along it.
fn pad_entry(from: Point, ends: &Ends, pitch_nm: i64) -> Option<(Point, Point)> {
    let (a, b) = (ends.positive.center, ends.negative.center);
    let (ax, ay) = (b.x_nm - a.x_nm, b.y_nm - a.y_nm);
    if (ax == 0 && ay == 0) || (ax != 0 && ay != 0 && ax.abs() != ay.abs()) {
        return None;
    }
    let middle = ends.midpoint();
    // A unit step square to the pads, pointing from `from` towards them.
    let (mut nx, mut ny) = (-ay.signum(), ax.signum());
    let ahead = (middle.x_nm - from.x_nm) * nx + (middle.y_nm - from.y_nm) * ny;
    if ahead < 0 {
        (nx, ny) = (-nx, -ny);
    }
    let diagonal = nx != 0 && ny != 0;
    let scale = if diagonal { std::f64::consts::SQRT_2 } else { 1. };
    let across = (ax as f64).hypot(ay as f64);
    let back = (across - pitch_nm as f64).max(0.) / 2. + (PAD_ENTRY_PITCHES * pitch_nm) as f64;
    // Whole nanometres per axis; along a 45° line both coordinates move alike.
    let step = |length: f64| (length / scale).round() as i64;
    let at = |length: f64| Point { x_nm: middle.x_nm - nx * step(length), y_nm: middle.y_nm - ny * step(length) };
    let (split, lead) = (at(back), at(back + pitch_nm as f64));
    let distance = ((middle.x_nm - from.x_nm) * nx + (middle.y_nm - from.y_nm) * ny).abs() as f64 * scale / if diagonal { 2. } else { 1. };
    (distance > back + pitch_nm as f64).then_some((lead, split))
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

/// The pads of `pair` with copper on `layer`, without those of `start`, where the route already begins.
fn partners(view: BoardView<'_>, layer: Uuid, pair: &BoardPair, start: Option<&Ends>) -> Candidates {
    Candidates::new(view, layer, |net, pad| pair.role(net).is_some() && !start.is_some_and(|start| start.contains(&pad.footprint, &pad.number)))
}

/// The partner of `pad` among `pads`: the nearest pad on board net `membership`, of the same footprint if it
/// has any. Refused when there is none, or when the two nearest are equally near.
fn partner(view: BoardView<'_>, pads: &Candidates, pad: &Pad, membership: usize) -> Result<Pad, String> {
    let name = || view.net_membership_name(membership).unwrap_or_else(|| "the partner net".into());
    pads.nearest(membership, pad).cloned().map_err(|missing| match missing {
        NoEnd::None => format!("No pad of {} has copper on the active layer to pair with this pad.", name()),
        NoEnd::Tie(a, b) => format!(
            "Pads {a} and {b} of {name} are equally near this pad, so its partner is ambiguous; start from the {name} pad instead.",
            name = name()
        ),
    })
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
    let starts = partners(view, layer, &pair, None);
    if !starts.on(membership).any(|pad| pad == &hit.pad) {
        return Err("Choose a uniquely numbered pair pad.".into());
    }
    let other = partner(view, &starts, &hit.pad, pair.partner(role))?;
    Ok((pair, ends(role, hit.pad, other)))
}

/// The target under the pointer: a pad of the pair with copper on the route's current layer,
/// other than the start pads, ends the route on it and its partner; anything else is a point of
/// the grid laid from the start midpoint (Ctrl bypasses the grid). A click is refused on a
/// pair pad whose partner cannot be found and on the copper of any other net's pad. Near open ends
/// of the pair's own tracks on the route's layer, the route runs straight into them.
fn target_at(
    pointer: Pos2,
    camera: &Camera,
    rect: Rect,
    view: BoardView<'_>,
    draft: &Draft,
    (snap_to_grid, style): (bool, Style),
) -> (Target, Option<Refusal>) {
    let (at, axes) = free_point(pointer, camera, rect, draft, snap_to_grid);
    let free = Target::Free(at, axes);
    let Ok(layer) = Uuid::parse_str(draft.current_layer()) else { return (free, None) };
    let hit = pad_at(pointer, camera, rect, view, layer);
    if !hit.as_ref().is_some_and(|hit| hit.over)
        && let Some(open) = draft
            .open
            .iter()
            .filter(|open| open.layer == layer && open.fits(style.sizes.pitch_nm))
            .filter_map(|open| Some((open, open.distance(pointer, camera, rect)?)))
            .filter(|(open, _)| draft.matches_order(open, style))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(open, _)| open)
    {
        return (Target::Open(*open), None);
    }
    let Some(hit) = hit else { return (free, None) };
    if draft.start.contains(&hit.pad.footprint, &hit.pad.number) {
        return (free, None);
    }
    let Some(role) = hit.membership.and_then(|membership| draft.pair.role(membership)) else {
        return (free, hit.off_route(view, "pair").map(Refusal::OffRoute));
    };
    match partner(view, &partners(view, layer, &draft.pair, Some(&draft.start)), &hit.pad, draft.pair.partner(role)) {
        Ok(other) => (Target::Pads(ends(role, hit.pad, other)), None),
        Err(error) => (free, Some(Refusal::NoEnds(error))),
    }
}

/// The pointer's free centerline point: the grid point (see [`grid_from`]) moved onto the middle of
/// a pair of end pads, or onto the horizontal or vertical line through one or through the middle of
/// the start pads, when the pointer is within [`SNAP_PX`] of it on screen, so the pair leaves its
/// start pads and runs into its end pads straight. With `snap_to_grid` false (Ctrl held) or snapping off in the pane the exact
/// pointer position is used.
fn free_point(pointer: Pos2, camera: &Camera, rect: Rect, draft: &Draft, snap_to_grid: bool) -> (Point, (bool, bool)) {
    let start = draft.start.midpoint();
    let at = grid_from(pointer, camera, rect, start, snap_to_grid);
    if !snap_to_grid || !camera.snap_enabled() {
        return (at, (false, false));
    }
    let (aligned, axes) = to_middles(pointer, camera, rect, at, (&draft.middles, &[start]));
    if aligned == start { (camera.unsnapped(pointer, rect), (false, false)) } else { (aligned, axes) }
}

/// `at` moved onto the middle nearest the pointer within [`SNAP_PX`] on screen, else onto the
/// nearest horizontal or vertical line through a middle or a point of `lines` within that distance,
/// keeping its other coordinate; unchanged when none is that near. A point of `lines` is never
/// snapped onto, only lined up with. Distances are measured on screen from the pointer, so a
/// rotated or mirrored view aligns the same way.
pub(super) fn to_middles(pointer: Pos2, camera: &Camera, rect: Rect, at: Point, (middles, lines): (&[Point], &[Point])) -> (Point, (bool, bool)) {
    let near = |point: Point| camera.screen(point, rect).distance(pointer);
    if let Some(middle) = middles.iter().copied().filter(|middle| near(*middle) <= SNAP_PX).min_by(|a, b| near(*a).total_cmp(&near(*b))) {
        return (middle, (true, true));
    }
    let free = camera.unsnapped(pointer, rect);
    let mut best: Option<(f32, Point, (bool, bool))> = None;
    for middle in middles.iter().chain(lines) {
        let lines = [
            (Point { x_nm: middle.x_nm, y_nm: free.y_nm }, Point { x_nm: middle.x_nm, y_nm: at.y_nm }),
            (Point { x_nm: free.x_nm, y_nm: middle.y_nm }, Point { x_nm: at.x_nm, y_nm: middle.y_nm }),
        ];
        for (i, (foot, aligned)) in lines.into_iter().enumerate() {
            let distance = near(foot);
            if distance <= SNAP_PX && best.is_none_or(|(nearest, ..)| distance < nearest) {
                best = Some((distance, aligned, (i == 0, i == 1)));
            }
        }
    }
    best.map_or((at, (false, false)), |(_, aligned, axes)| (aligned, axes))
}

/// The `pcb.route_pair` parameters for the draft's [`centerline`] to `target` in `style`, with
/// its sideways steps, the draft's via pairs as `layer_changes`, end pads when the target is a pad
/// pair and `converge` as `start_converge` when one was chosen. Via sizes are left to the command
/// (net class, else board preference), as for MCP. A corner radius of zero is left out. `None`
/// while the centerline has a single point.
fn params(
    draft: &Draft,
    target: &Target,
    (style, converge): (Style, Option<&str>),
    (width_nm, gap_nm): (i64, i64),
    board: Uuid,
    dry_run: bool,
) -> Option<Value> {
    let (centerline, steps) = centerline(draft, target, style);
    if centerline.len() < 2 {
        return None;
    }
    let mut params = json!({
        "board": board, "pair": draft.pair.id, "layer": draft.layer, "centerline": centerline,
        "width_nm": width_nm, "gap_nm": gap_nm,
        "start_positive": draft.start.positive.address(), "start_negative": draft.start.negative.address(),
        "expected_revision": draft.source.revision,
    });
    if style.sizes.radius_nm > 0 {
        params["corner_radius_nm"] = json!(style.sizes.radius_nm);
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
    let target = target.unwrap_or_else(|| Target::Free(*draft.points.last().unwrap_or(&draft.start.midpoint()), (false, false)));
    let params = params(draft, &target, (pair.style(state.corners), pair.converge), (pair.width_nm, pair.gap_nm), board, false)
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
    (pending, via): (bool, bool),
    offset: bool,
    keys: &[String; 3],
    (corners, corners_key): (Posture, &str),
) -> Option<PairAction> {
    if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        ui.close();
        return Some(PairAction::Cancel);
    }
    if MenuItem::new("Finish pair").tool_icon(ToolIcon::Pair).shortcut("Enter").enabled(routing && !via).show(ui) {
        return Some(PairAction::Finish);
    }
    if MenuItem::new("Remove last vertex").icon(MenuIcon::Undo).shortcut("Backspace").enabled(routing).show(ui) {
        return Some(PairAction::Back);
    }
    if MenuItem::new("Switch layer").tool_icon(ToolIcon::Via).shortcut("V").enabled(routing && switch && !pending && !via).show(ui) {
        return Some(PairAction::SwitchLayer);
    }
    let flip = if joined || !routing { "Flip pair posture" } else { "Switch where the tracks converge" };
    if MenuItem::new(flip).tool_icon(ToolIcon::Pair).shortcut("/").enabled(!pending && !via).show(ui) {
        return Some(PairAction::Posture);
    }
    if MenuItem::new("90° corners").toggle(corners == Posture::Orthogonal).shortcut(corners_key).enabled(!pending && !via).show(ui) {
        return Some(PairAction::Corners);
    }
    if MenuItem::new(if offset { "Turn towards the pointer" } else { "Step sideways" }).shortcut(&keys[2]).enabled(!pending && !via).show(ui) {
        return Some(PairAction::Offset);
    }
    menu::separator(ui);
    for (label, shortcut, steps) in [("Larger corner radius", &keys[0], 1), ("Smaller corner radius", &keys[1], -1)] {
        if MenuItem::new(label).shortcut(shortcut).enabled(!pending && !via).show(ui) {
            return Some(PairAction::Radius(steps));
        }
    }
    menu::separator(ui);
    MenuItem::new("Cancel").icon(MenuIcon::Close).shortcut("Esc").show(ui).then_some(PairAction::Cancel)
}

/// Pair-tool input on the active copper layer. The first click on a pad of a saved pair starts
/// a route, and so does the tool's key (`keys.start`) with the pointer there. Away from any pad the
/// key only leaves the tool armed, where a click explains what to click; later clicks fix centerline vertices, and a click on a pad of the pair finishes on
/// it. Enter or End (`finish`), a double-click or the menu's Finish submits the fixed vertices,
/// Backspace removes the last one with any via pair on it and `/` flips the posture, or
/// switches where the tracks converge until the join is fixed. Clicking compatible open ends finishes the pair there. V, the menu's Switch layer, or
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
        pair_menu(
            ui,
            routing,
            (switch, joined),
            (state.pair.pending.is_some(), state.pair.via_pending()),
            state.pair.offset,
            &state.pair.keys,
            (state.corners, &state.corners_key),
        )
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
            state.pair.requested = None;
            state.preparation.cancel();
        } else {
            settle_via(state, view.target.board, &mut out);
        }
        return out;
    }
    if let Some((_, _, finish)) = &mut state.pair.pending {
        *finish |= keys.finish || action == Some(PairAction::Finish);
        if keys.backspace || action == Some(PairAction::Back) {
            state.pair.pending = None;
            state.pair.requested = None;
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
        state.pair.requested = None;
    }
    if keys.corners || action == Some(PairAction::Corners) {
        let corners = state.switch_corners();
        state.pair.requested = None;
        state.pair.note_corners(corners, ui.ctx());
    }
    if action == Some(PairAction::Offset) {
        state.pair.toggle_offset(ui.ctx());
        return out;
    }
    if let Some(PairAction::Radius(steps)) = action {
        state.pair.radius.steps += steps;
        if steps != 0 {
            state.pair.requested = None;
        }
        ui.ctx().request_repaint();
        return out;
    }
    if (keys.backspace || action == Some(PairAction::Back))
        && let Some(draft) = &mut state.pair.draft
    {
        state.preparation.cancel();
        state.pair.target = None;
        state.pair.off_route = None;
        state.pair.requested = None;
        if draft.back_vertex() {
            out.switch_layer = Some(draft.current_layer().to_owned());
        }
        state.pair.fixed_ink = None;
        state.pair.refresh_fixed = draft.points.len() > 1;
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
        let (at, axes) = free_point(pointer, camera, rect, draft, !ui.input(|input| input.modifiers.ctrl));
        let style = state.pair.style(state.corners);
        // A via pair on the join's stub, or less than a pair pitch past the last fixed vertex, sits
        // on that vertex: a leg that short leaves the tracks no room to step out to the vias. The
        // centerline keeps to the limit that clicks keep to.
        let near = draft.points.last().is_some_and(|last| distance2(*last, at) < i128::from(style.sizes.pitch_nm).pow(2));
        let (points, steps) = if on_stub(&draft.points, at)
            || near
            || (draft.via_target == Some(at) && draft.changes.last().is_some_and(|(i, _)| i + 1 == draft.points.len()))
        {
            (draft.points.clone(), draft.steps.clone())
        } else {
            let (course, steps) = draft.course(&Target::Free(at, axes), style);
            (std::iter::once(draft.points[0]).chain(course).collect(), shifted(&steps, 1))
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
    // The tool's key picks the start pads under the pointer.
    let key_start = keys.start.filter(|_| action.is_none() && !place && state.pair.draft.is_none()).map(|aimed| camera.screen(aimed, rect));
    if !place && key_start.is_none() {
        return out;
    }
    let released = ui.input(|input| {
        input.events.iter().rev().find_map(|event| match event {
            egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers } => Some((*pos, *modifiers)),
            _ => None,
        })
    });
    let clicked = || released.map(|(pos, _)| pos).or_else(|| response.interact_pointer_pos()).filter(|point| pointer_over_canvas(response, *point));
    let Some(pointer) = key_start.or_else(clicked) else {
        return out;
    };
    let snap_to_grid = !released.map_or_else(|| ui.input(|input| input.modifiers.ctrl), |(_, modifiers)| modifiers.ctrl);
    let Ok(layer_id) = Uuid::parse_str(layer) else { return out };
    let Some(draft) = &state.pair.draft else {
        // Start on a pad of a saved pair, or explain why not. The key away from any pad only arms the tool.
        let hit = pad_at(pointer, camera, rect, view, layer_id);
        if key_start.is_some() && hit.is_none() {
            return out;
        }
        let started = hit
            .ok_or_else(|| "Click a pad of a saved differential pair to start routing it.".to_owned())
            .and_then(|hit| start_ends(view, layer_id, hit))
            .and_then(|(pair, start)| state.pair.adopt_defaults(view, &start, layer_id).map(|clearance_nm| (pair, start, clearance_nm)));
        match started {
            Ok((pair, start, clearance_nm)) => {
                let points = vec![start.midpoint()];
                state.pair.drop_draft();
                state.pair.committed = None;
                let open = open_pairs(view, &pair);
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
                    open,
                    end_pads: None,
                    middles: Vec::new(),
                });
            }
            Err(error) => out.error = Some(error),
        }
        return out;
    };
    let (target, refusal) = target_at(pointer, camera, rect, view, draft, (snap_to_grid, state.pair.style(state.corners)));
    if let Some(refusal) = refusal {
        out.error = Some(refusal.message());
        return out;
    }
    match target {
        Target::Pads(_) | Target::Open(_) => match commit(state, view.target.board, Some(target)) {
            Ok(command) => out.command = Some(command),
            Err(error) => out.error = Some(error),
        },
        Target::Free(at, axes) => {
            // A click on a start pad, such as the second click of a double-click there, adds nothing.
            let on_start = pad_at(pointer, camera, rect, view, layer_id).is_some_and(|hit| draft.start.contains(&hit.pad.footprint, &hit.pad.number));
            if !on_start {
                state.pair.pending = Some((at, axes, response.double_clicked()));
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
    let (Some((at, axes, finish)), Some(draft)) = (pair.pending, &mut pair.draft) else { return };
    let target = Target::Free(at, axes);
    let Some(request) = params(draft, &target, (style, pair.converge), (pair.width_nm, pair.gap_nm), board, true) else {
        pair.pending = None;
        // The join and its stub end at the click, so a click with no room for them places nothing.
        if draft.points.len() == 1 {
            out.error = Some("Click farther from the start pads: the pair joins and runs together before the pointer.".into());
        }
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
    let Some(report) = state.preparation.ready_report() else { return };
    pair.pending = None;
    let (points, steps) = centerline(draft, &target, style);
    if points.len() > MAX_CENTERLINE_POINTS {
        out.error = Some(format!("A pair route has at most {MAX_CENTERLINE_POINTS} centerline points. Finish it here and continue with another."));
        return;
    }
    pair.fixed_ink = Shown::from_report(request, &report["route_pair"]);
    pair.refresh_fixed = false;
    draft.points = draft.points.first().copied().into_iter().chain(points).collect();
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
    let target = Target::Free(*draft.points.last()?, (false, false));
    params(draft, &target, (pair.style(corners), pair.converge), (pair.width_nm, pair.gap_nm), board, true)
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
    } else if let Some(report) = state.preparation.ready_report() {
        out.switch_layer = Some(proposed.current_layer().to_owned());
        pair.fixed_ink = Shown::from_report(request, &report["route_pair"]);
        pair.refresh_fixed = false;
        pair.draft = pair.pending_via.take();
        pair.target = None;
        pair.off_route = None;
    }
}

/// Request the dry run for the pointer's current target on the view's copper worker, and adopt
/// its validated tracks once they answer the latest request. A pointer outside the canvas keeps
/// the last target. Nothing is requested while a commit is pending or before a second
/// centerline point exists; a refusal stays in the worker's status for the status bar.
pub(super) fn prepare_preview(response: &Response, camera: &Camera, view: BoardView<'_>, state: &mut State, active: Option<&str>, hatch: bool) {
    let rect = response.rect;
    let Some(draft) = &state.pair.draft else { return };
    if state.preparation.committing() || Some(draft.current_layer()) != active {
        return;
    }
    if let Some((at, axes, _)) = state.pair.pending {
        state.pair.off_route = None;
        state.pair.target = Some(Target::Free(at, axes));
    } else if let Some(pointer) = menu_anchor(response).or_else(|| response.hover_pos()).filter(|point| rect.contains(*point)) {
        let snap_to_grid = !response.ctx.input(|input| input.modifiers.ctrl);
        // A click on a pair pad whose partner cannot be found is refused, so nothing is previewed there.
        let (target, refusal) = target_at(pointer, camera, rect, view, draft, (snap_to_grid, state.pair.style(state.corners)));
        (state.pair.target, state.pair.off_route) = match refusal {
            None => (Some(target), None),
            Some(Refusal::OffRoute(reason) | Refusal::Blocked(reason)) => (Some(target), Some(reason)),
            Some(Refusal::NoEnds(reason)) => (None, Some(reason)),
        };
    }
    let pair = &state.pair;
    let refresh = hatch && pair.refresh_fixed && pair.pending_via.is_none() && pair.pending.is_none();
    let request = match &pair.pending_via {
        None if refresh => via_preview(pair, draft, state.corners, view.target.board),
        Some(proposed) => via_preview(pair, proposed, state.corners, view.target.board),
        None => pair.target.as_ref().and_then(|target| {
            params(draft, target, (pair.style(state.corners), pair.converge), (pair.width_nm, pair.gap_nm), view.target.board, true)
        }),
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
    if refresh {
        pair.requested = None;
        if state.preparation.ready() || state.preparation.refusal().is_some() {
            pair.fixed_ink = shown;
            pair.refresh_fixed = false;
            response.ctx.request_repaint();
        }
        return;
    }
    pair.requested = Some(params);
    if shown.is_some() {
        pair.shown = shown;
    }
}

/// Paint the draft: both tracks of the latest validated preview with their clearance halo, each
/// section in its layer's colour, and its via pairs (all dimmed while a newer request is pending
/// or was refused), the centerline guide, markers on the start and end pads, and the routing
/// crosshair at the target. Before a route starts, only the crosshair follows the pointer. A corner
/// radius that was just stepped shows beside the pointer for a moment, and so does the reason why the
/// pad there cannot end the route, for as long as the pointer is on it.
pub(super) fn paint(
    painter: &egui::Painter,
    response: &Response,
    camera: &Camera,
    view: BoardView<'_>,
    state: &State,
    appearance: &Appearance,
    hatch: bool,
) {
    let rect = response.rect;
    let anchor = menu_anchor(response);
    let pointer = anchor.or_else(|| response.hover_pos()).filter(|point| rect.contains(*point));
    let pair = &state.pair;
    if let Some(draft) = &pair.draft {
        if let Some(shown) = &pair.shown {
            // While a finished route is being published, only its own tracks are current.
            let current = pair.shown_current(state.preparation.committing_params(), state.preparation.refusal().is_some()).is_some();
            let dimmed = pcbcraft_chrome::board::deferred_preview_painter(painter);
            let p = if current { painter } else { &dimmed };
            let width = width_px(camera, rect, shown.width_nm);
            let clearance = width_px(camera, rect, draft.clearance_nm);
            for clearance in [Some(clearance), None] {
                for (layer, track) in &shown.sections {
                    if hatch && current && clearance.is_none() && state.preparation.committing_params().is_none() {
                        let fixed = pair
                            .fixed_ink
                            .as_ref()
                            .and_then(|old| {
                                old.sections.iter().find(|(old_layer, old_track)| old_layer == layer && old_track.first() == track.first())
                            })
                            .map_or(&[][..], |(_, points)| points.as_slice());
                        super::paint_member(p, track, fixed, |pt| camera.screen(pt, rect), width, layer_color(view, appearance, layer));
                    } else {
                        let path = track.iter().map(|point| camera.screen(*point, rect)).collect();
                        pcbcraft_chrome::board::routing_path(p, path, width, clearance, layer_color(view, appearance, layer));
                    }
                }
            }
            for at in &shown.vias {
                pcbcraft_chrome::board::via_with_state(
                    p,
                    camera.screen(*at, rect),
                    width_px(camera, rect, shown.via_diameter_nm) / 2.,
                    width_px(camera, rect, shown.via_drill_nm) / 2.,
                    false,
                    true,
                    None,
                    pcbcraft_chrome::board::PreviewState::commit(
                        hatch
                            && current
                            && state.preparation.committing_params().is_none()
                            && !pair.fixed_ink.as_ref().is_some_and(|old| old.vias.contains(at)),
                    ),
                );
            }
        }
        let target =
            pair.target.as_ref().map_or_else(|| Target::Free(*draft.points.last().unwrap_or(&draft.start.midpoint()), (false, false)), Clone::clone);
        let (points, steps) = centerline(draft, &target, pair.style(state.corners));
        let guide = pair_centerline(&points, &steps, pair.width_nm + pair.gap_nm, pair.radius.nm).unwrap_or(points);
        for segment in guide.windows(2) {
            pcbcraft_chrome::board::airwire(painter, camera.screen(segment[0], rect), camera.screen(segment[1], rect));
        }
        // Where the pair joins, fixed or still following the pointer.
        if let Some(join) = guide.first().filter(|_| !matches!(target, Target::Pads(_)) || draft.points.len() > 1) {
            pcbcraft_chrome::board::drawing_target(painter, camera.screen(*join, rect));
        }
        let end = match &target {
            Target::Pads(end) => Some(end),
            Target::Free(..) | Target::Open(_) => None,
        };
        let landed = !matches!(target, Target::Free(..));
        // Like the outlined pads, the open ends that the route can finish on are marked.
        for at in draft
            .open
            .iter()
            .filter(|open| {
                open.layer.to_string() == draft.current_layer()
                    && open.fits(pair.sizes().pitch_nm)
                    && draft.matches_order(open, pair.style(state.corners))
            })
            .flat_map(|open| open.ends)
        {
            pcbcraft_chrome::board::drawing_target(painter, camera.screen(at, rect));
        }
        // A free point lined up with the middle of a pair of end or start pads shows the line it is on.
        if !painter.ctx().input(|i| i.modifiers.ctrl)
            && let (Target::Free(at, _), Some(aim)) = (&target, guide.last())
        {
            let start = draft.start.midpoint();
            for middle in draft.middles.iter().chain([&start]).filter(|middle| {
                *middle != aim && ((middle.x_nm == at.x_nm && aim.x_nm == at.x_nm) || (middle.y_nm == at.y_nm && aim.y_nm == at.y_nm))
            }) {
                pcbcraft_chrome::board::drawing_alignment(painter, [camera.screen(*middle, rect), camera.screen(*aim, rect)]);
            }
        }
        for pad in [&draft.start.positive, &draft.start.negative].into_iter().chain(end.into_iter().flat_map(|end| [&end.positive, &end.negative])) {
            pcbcraft_chrome::board::drawing_target(painter, camera.screen(pad.center, rect));
        }
        if anchor.is_none()
            && let Some(pointer) = pointer
        {
            painter.ctx().set_cursor_icon(egui::CursorIcon::None);
            // A click fixes the settled point that the guide ends on, not the pointer's grid point.
            let aim = if landed { target.point() } else { guide.last().copied().unwrap_or(target.point()) };
            pcbcraft_chrome::cursor::track(painter, pointer, camera.screen(aim, rect), landed);
        }
    } else if anchor.is_none()
        && let Some(pointer) = pointer
    {
        let snap_to_grid = !painter.ctx().input(|input| input.modifiers.ctrl);
        painter.ctx().set_cursor_icon(egui::CursorIcon::None);
        pcbcraft_chrome::cursor::track(painter, pointer, camera.screen(grid_target(pointer, camera, rect, snap_to_grid), rect), false);
    }
    if let Some(pointer) = pointer {
        match &pair.off_route {
            Some(reason) => label_at(painter, pointer, reason),
            None => pair.note.paint(painter, pointer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A route to end pads comes in centred on them and square to them: a lead one pitch before the
    /// split, which lies back from their midpoint by how far the pads lie outside the pitch plus two
    /// pitches. Without room, or for pads at an odd angle, there is none.
    #[test]
    fn a_route_to_pads_lines_up_square_to_them_before_it_splits() {
        const MM: i64 = 1_000_000;
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let pad = |number: &str, center| Pad { footprint: "C".into(), number: number.into(), center, repeated: false, middle: center, clicked: None };
        let ends = |a, b| Ends { positive: pad("1", a), negative: pad("2", b) };
        let pitch = 400_000;
        // Stacked 4 mm apart, reached from the upper left: 1.8 mm outside the pitch, plus 0.8 mm.
        let stacked = ends(p(20 * MM, -2 * MM), p(20 * MM, 2 * MM));
        assert_eq!(pad_entry(p(0, -5 * MM), &stacked, pitch), Some((p(17 * MM, 0), p(17_400_000, 0))));
        // From the other side the line runs the other way.
        assert_eq!(pad_entry(p(40 * MM, 3 * MM), &stacked, pitch), Some((p(23 * MM, 0), p(22_600_000, 0))));
        // Pads side by side within the pitch still get the straight lead-in.
        let close = ends(p(-150_000, 10 * MM), p(150_000, 10 * MM));
        assert_eq!(pad_entry(p(MM, 0), &close, pitch), Some((p(0, 8_800_000), p(0, 9_200_000))));
        // Too near, or pads at an odd angle, give none.
        assert_eq!(pad_entry(p(19 * MM, 0), &stacked, pitch), None);
        assert_eq!(pad_entry(p(0, 0), &ends(p(20 * MM, -2 * MM), p(21 * MM, 2 * MM)), pitch), None);
    }

    /// A free point snaps onto a middle of end pads near the pointer, else onto the horizontal or
    /// vertical line through one, and stays where it is farther away.
    #[test]
    fn a_free_point_snaps_to_the_middle_of_end_pads() {
        let camera = Camera::default();
        let rect = Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(1000., 800.));
        let middle = camera.unsnapped(egui::pos2(600., 400.), rect);
        let at = |pointer: Pos2| to_middles(pointer, &camera, rect, camera.unsnapped(pointer, rect), (&[middle], &[])).0;
        assert_eq!(at(egui::pos2(603., 402.)), middle, "onto the middle");
        let level = at(egui::pos2(300., 404.));
        assert_eq!(level.y_nm, middle.y_nm, "onto the line through it");
        assert_eq!(level.x_nm, camera.unsnapped(egui::pos2(300., 404.), rect).x_nm);
        let plumb = at(egui::pos2(605., 100.));
        assert_eq!(plumb.x_nm, middle.x_nm);
        let away = camera.unsnapped(egui::pos2(300., 300.), rect);
        assert_eq!(at(egui::pos2(300., 300.)), away, "too far from both lines");
        // The start pads' middle is lined up with but never snapped onto.
        let start = camera.unsnapped(egui::pos2(100., 200.), rect);
        let from_start = |pointer: Pos2| to_middles(pointer, &camera, rect, camera.unsnapped(pointer, rect), (&[], &[start])).0;
        assert_eq!(from_start(egui::pos2(400., 203.)).y_nm, start.y_nm, "level with the start pads");
        assert_ne!(from_start(egui::pos2(101., 201.)), start, "not onto the start pads' middle");
    }

    /// Free targets project ahead or behind the vias, but fixed pads keep their location.
    #[test]
    fn via_exit_keeps_direction_at_every_radius() {
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let fixed = [p(0, 0), p(4_000_000, 0)];
        for radius in [0, 500_000] {
            let sizes = Sizes { pitch_nm: 400_000, span_nm: 400_000, radius_nm: radius };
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
                // Behind the via pair the route turns back along the line, to run under itself.
                let behind = p(1_000_000, 2_000_000);
                let back = course_from_via(&fixed, &[], behind, Style { bend: Bend { flipped, ..Bend::default() }, sizes, offset: false }, true).0;
                assert_eq!(back[2].y_nm, 0);
                assert!(back[2].x_nm < fixed[1].x_nm);
                assert_eq!(back.last(), Some(&behind));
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

    /// User report on 0.3.0: the first click fixed the join there and added the coupled stub past
    /// it, so the pair ran one stub beyond the click. The stub now ends at the click, with the join
    /// before it towards the start pads, straight or at 45°; with less room the stub takes half of
    /// it, and with none the click places nothing.
    #[test]
    fn the_join_stub_ends_at_the_click() {
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let middle = p(0, 0);
        assert_eq!(join_stub(middle, p(0, -2_000_000), 450_000), Some(vec![p(0, -1_550_000), p(0, -2_000_000)]));
        assert_eq!(join_stub(middle, p(30_000, -2_000_000), 450_000), Some(vec![p(30_000, -1_550_000), p(30_000, -2_000_000)]));
        let step = (450_000_f64 / std::f64::consts::SQRT_2).ceil() as i64;
        assert_eq!(join_stub(middle, p(2_000_000, 2_000_000), 450_000), Some(vec![p(2_000_000 - step, 2_000_000 - step), p(2_000_000, 2_000_000)]));
        assert_eq!(join_stub(middle, p(300_000, 0), 450_000), Some(vec![p(150_000, 0), p(300_000, 0)]), "half the room when the stub does not fit");
        assert_eq!(join_stub(middle, middle, 450_000), None);
        assert_eq!(join_stub(middle, p(1, 0), 450_000), None, "no room for a join before the click");
        for end in [p(0, -2_000_000), p(700_000, 3_000_000), p(-200_000, 100_000)] {
            let stub = join_stub(middle, end, 450_000).unwrap();
            assert_eq!(stub.last(), Some(&end), "the pair ends at the click");
            assert!(distance2(middle, stub[0]) < distance2(middle, end), "the join lies before the click: {stub:?}");
        }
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
    /// room for a corner at each end. The stub's end, where the join was clicked, stays.
    #[test]
    fn a_size_change_refits_the_join_stub() {
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let mut points = vec![p(0, 0), p(0, -1_000_000), p(0, -1_450_000)];
        refit_stub(&mut points, 1_050_000);
        assert_eq!(points, [p(0, 0), p(0, -400_000), p(0, -1_450_000)]);
        points.push(p(1_000_000, -1_450_000));
        refit_stub(&mut points, 450_000);
        assert_eq!(points[1..3], [p(0, -400_000), p(0, -1_450_000)], "a stub with vertices after it stays");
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

    /// Length readouts parse uncoupled start/end, coupled length and skew in both mm and mil,
    /// show a dash without end pads, and never prevent preview parsing when a length field is missing.
    #[test]
    fn pair_lengths_format_both_ends_missing_end_units_and_missing_fields() {
        let report = json!({
            "name": "USB_D",
            "width_nm": 200_000,
            "vias": [],
            "positive": {
                "points": [{"x_nm": 0, "y_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0}],
                "sections": [{"layer": "top", "points": [{"x_nm": 0, "y_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0}]}],
                "arcs": [],
                "coupled_nm": 16_000_000,
                "fan_in_nm": {"start": 810_000, "end": 790_000},
            },
            "negative": {
                "points": [{"x_nm": 0, "y_nm": 400_000}, {"x_nm": 1_000_000, "y_nm": 400_000}],
                "sections": [{"layer": "top", "points": [{"x_nm": 0, "y_nm": 400_000}, {"x_nm": 1_000_000, "y_nm": 400_000}]}],
                "arcs": [],
                "coupled_nm": 16_000_000,
                "fan_in_nm": {"start": 810_000, "end": 800_000},
            },
            "skew_nm": -10_000,
        });
        let shown = Shown::from_report(json!({}), &report).expect("full report parses");
        let lengths = shown.lengths.as_ref().expect("lengths present");
        assert_eq!(
            lengths.format(units::Unit::Mm),
            "USB_D · uncoupled start + 0.81 mm / − 0.81 mm, end + 0.79 mm / − 0.8 mm · coupled 16 mm · skew -0.01 mm"
        );
        assert_eq!(
            lengths.format(units::Unit::Mil),
            format!(
                "USB_D · uncoupled start + {} / − {}, end + {} / − {} · coupled {} · skew {}",
                units::label(810_000, units::Unit::Mil),
                units::label(810_000, units::Unit::Mil),
                units::label(790_000, units::Unit::Mil),
                units::label(800_000, units::Unit::Mil),
                units::label(16_000_000, units::Unit::Mil),
                units::label(-10_000, units::Unit::Mil),
            )
        );

        let mut open = report.clone();
        open["positive"]["fan_in_nm"]["end"] = Value::Null;
        open["negative"]["fan_in_nm"]["end"] = Value::Null;
        open["negative"]["coupled_nm"] = json!(15_800_000);
        open["skew_nm"] = json!(200_000);
        let open_lengths = PairLengths::from_report(&open).expect("open end still parses");
        assert_eq!(
            open_lengths.format(units::Unit::Mm),
            "USB_D · uncoupled start + 0.81 mm / − 0.81 mm, end — · coupled + 16 mm / − 15.8 mm · skew 0.2 mm"
        );

        let mut partial = report;
        partial.as_object_mut().unwrap().remove("skew_nm");
        let shown = Shown::from_report(json!({}), &partial).expect("missing length field must not block preview");
        assert!(shown.lengths.is_none());
    }
}
