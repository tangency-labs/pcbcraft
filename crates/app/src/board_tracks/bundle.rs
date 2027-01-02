//! Interactive routing of several nets side by side, the canvas half of `pcb.route_bundle`. The tool
//! owns only view-local state: the pads picked so far and the fixed centerline vertices. As for
//! [`pair`](super::pair), every preview is the shared command run as a `dry_run` on the view's copper
//! worker, and Finish submits the same command with `expected_revision`.
//!
//! **Picking.** A click on a pad adds its net to the group, a second click takes it out again, and a
//! drag adds every pad in the box. With two or more nets the tracks follow the pointer, and a click
//! beside the pads fixes the first vertex. From then on the group stays as it is.
//!
//! **Centerline.** It starts in the middle of the picked pads and is drawn as for a pair, with the
//! same keys for the posture, the corners, sideways steps and the corner radius.
//!
//! **Differential pairs.** Where both nets of a saved pair are picked, the two keep a gap of their
//! own, which the steps of the track gap leave alone.
//!
//! **Wider gaps.** The canvas menu on a picked pad gives its net, or the pair it belongs to, a wider gap
//! on both sides, and can keep all tracks as far apart as their pads until they close up for the end pads.
//!
//! **End pads.** A click on another pad of one of the nets finishes there. Every other net ends on its
//! pad nearest to the clicked one: pads of the same footprint first, then any footprint. A point near
//! the horizontal or vertical line through the middle of such a row of pads moves onto it. Clicking
//! where tracks of all the nets end in the open side by side joins them there.
use super::course::{
    Candidates, EndPads, Hit, NoEnd, Pad, Refusal, Sizes, Style, corner_arc, course_to, grid_from, lands, pad_at, same_route, with_arcs,
};
use super::open_pairs::{Approach, Meeting, OpenGroup, Wanted, open_groups};
use super::pair::{default_gap, to_middles};
use super::planning::Bend;
use super::radius_step::{CornerRadius, GapSteps, Note, label_at, stepped_gap};
use super::*;
use pcbcraft_engine::{
    ROUTE_BUNDLE,
    board::track::{
        MAX_WIDTH_NM, MIN_WIDTH_NM, SidewaysStep,
        bundle_route::{Gaps, MAX_NETS, places_across},
        bundle_span_nm, pair_centerline, run_direction, saved_pairs,
    },
};
use serde_json::Value;
use std::collections::BTreeMap;

/// A shorter drag is a click.
const SMALLEST_BOX_PX: f32 = 4.;

/// One net of the group: the pad its track starts on.
#[derive(Clone, Debug)]
struct Member {
    pad: Pad,
    membership: usize,
    /// The track width its net class asks for, or the board's preferred width.
    width_nm: i64,
    clearance_nm: i64,
    /// The other net of its saved differential pair, picked or not.
    partner: Option<usize>,
    /// Whether it was chosen for the wide gap on both sides.
    wide: bool,
}

/// An unfinished group route captured with its input authority and layer.
#[derive(Clone, Debug)]
struct Draft {
    source: ViewInput,
    layer: String,
    members: Vec<Member>,
    /// Fixed centerline vertices. Empty while pads are picked; then the first is the middle of the pads.
    points: Vec<Point>,
    /// Segments between fixed vertices that step sideways, by the index of their first vertex.
    steps: Vec<SidewaysStep>,
    /// The pads it can end on, once found.
    ends: Option<EndPads>,
    /// The middle of each row of pads that a click on one of `ends` would finish on.
    rows: Vec<Point>,
    /// The nets that open ends were last looked up for, and the places where tracks of all of them
    /// end in the open for this route to meet.
    open: (Vec<usize>, Vec<OpenGroup>),
}

impl Draft {
    /// The middle of the start pads.
    fn middle(&self) -> Point {
        middle(self.members.iter().map(|member| member.pad.center))
    }

    /// The fixed vertices, or the point the centerline starts from while there are none.
    fn course(&self) -> Vec<Point> {
        if self.points.is_empty() { vec![self.middle()] } else { self.points.clone() }
    }

    /// Whether the start pads lie side by side rather than above each other.
    fn side_by_side(&self) -> bool {
        bounds(self.members.iter().map(|member| member.pad.center)).is_some_and(|(low, high)| high.x_nm - low.x_nm > high.y_nm - low.y_nm)
    }

    /// Where the start pads lie across the first leg; until that is fixed, across a leg straight out of
    /// their row.
    fn across(&self) -> Vec<f64> {
        let out = if self.side_by_side() { (0., 1.) } else { (1., 0.) };
        self.across_run(run_direction(&self.points, &self.steps, 0).unwrap_or(out))
    }

    /// Where the start pads lie across a first leg in the unit `direction`.
    fn across_run(&self, direction: (f64, f64)) -> Vec<f64> {
        let pads: Vec<Point> = self.members.iter().map(|member| member.pad.center).collect();
        places_across(&pads, direction)
    }

    /// The index of the member on board net `membership`.
    fn member(&self, membership: usize) -> Option<usize> {
        self.members.iter().position(|member| member.membership == membership)
    }

    /// For each member, the index of the other net of its differential pair; `None` for an ordinary
    /// track, such as a net of a pair whose other net is not picked.
    fn partners(&self) -> Vec<Option<usize>> {
        let mate = |member: &Member| {
            let index = self.member(member.partner?)?;
            (self.members[index].partner == Some(member.membership)).then_some(index)
        };
        self.members.iter().map(mate).collect()
    }

    /// Take back the last step: a fixed vertex, or the last picked pad while there are none. Returns
    /// false when nothing is left.
    fn back(&mut self) -> bool {
        if self.points.is_empty() {
            self.members.pop();
        } else {
            self.points.pop();
            let count = self.points.len();
            self.steps.retain(|step| step.at + 1 < count);
            if count < 2 {
                self.points.clear();
            }
        }
        !self.members.is_empty()
    }
}

/// The lowest and highest corner of the box around `points`; `None` without any.
fn bounds(points: impl Iterator<Item = Point>) -> Option<(Point, Point)> {
    points.fold(None, |bounds: Option<(Point, Point)>, at| {
        let (low, high) = bounds.unwrap_or((at, at));
        Some((
            Point { x_nm: low.x_nm.min(at.x_nm), y_nm: low.y_nm.min(at.y_nm) },
            Point { x_nm: high.x_nm.max(at.x_nm), y_nm: high.y_nm.max(at.y_nm) },
        ))
    })
}

/// The middle of the box around `points`; the origin without any.
fn middle(points: impl Iterator<Item = Point>) -> Point {
    let (low, high) = bounds(points).unwrap_or((Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 0, y_nm: 0 }));
    Point { x_nm: (low.x_nm + high.x_nm).div_euclid(2), y_nm: (low.y_nm + high.y_nm).div_euclid(2) }
}

/// Open ends offered to the group, with how its tracks meet them or why they cannot.
type Offer<'a> = (&'a OpenGroup, Result<Meeting, String>);

/// How a free point lines up with the middle of a row of end pads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OnRow {
    /// The middle of the row.
    row: Point,
    /// Whether the point has the row's x, and whether it has its y.
    axes: (bool, bool),
}

impl OnRow {
    /// Whether `at` still lies on every line through the row that the point was moved onto.
    fn keeps(&self, at: Point) -> bool {
        (!self.axes.0 || at.x_nm == self.row.x_nm) && (!self.axes.1 || at.y_nm == self.row.y_nm)
    }
}

/// What lies under the pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    /// A point for the centerline, and the row of end pads it lines up with, if any.
    Free(Point, Option<OnRow>),
    /// The pads the tracks end on, in the order of the members.
    Pads(Vec<Pad>),
    /// Open ends of tracks of every net, and how the tracks meet them.
    Open(Box<OpenGroup>, Meeting),
    /// A pad that a click picks or takes out, so no tracks are shown.
    Pick(Pad),
}

/// The tracks of the last validated preview, with the request they answer.
#[derive(Clone, Debug)]
struct Shown {
    params: Value,
    /// Each net's path, with its arcs as short lines, and its width.
    tracks: Vec<(Vec<Point>, i64)>,
}

impl Shown {
    /// Read a `route_bundle` dry-run report answering `params`; `None` when it lacks a field.
    fn from_report(params: Value, report: &Value) -> Option<Self> {
        let layer = params["layer"].as_str()?;
        let track = |net: &Value| {
            let arcs = net["arcs"].as_array()?.iter().map(corner_arc).collect::<Option<Vec<_>>>()?;
            let points = serde_json::from_value::<Vec<Point>>(net["points"].clone()).ok()?;
            Some((with_arcs(&points, layer, &arcs), net["width_nm"].as_i64()?))
        };
        let tracks = report["nets"].as_array()?.iter().map(track).collect::<Option<_>>()?;
        Some(Self { params, tracks })
    }
}

/// Which dimension of the group a ribbon field edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Size {
    Width,
    /// Between neighbouring tracks, the two of a differential pair excepted.
    Gap,
    /// Between the two tracks of every differential pair.
    PairGap,
    /// On both sides of the nets chosen for a wider gap.
    WideGap,
    /// The innermost track's corner radius; zero keeps sharp corners.
    Radius,
}

impl Size {
    /// The place of this size in the fields' state, such as [`BundleTool::text`].
    pub(crate) fn index(self) -> usize {
        match self {
            Self::Width => 0,
            Self::Gap => 1,
            Self::PairGap => 2,
            Self::WideGap => 3,
            Self::Radius => 4,
        }
    }
}

/// The tool that routes several tracks side by side in one board view, never saved in files.
#[derive(Debug, Default)]
pub(crate) struct BundleTool {
    /// The tool is armed; clicks pick pads and extend the route.
    pub(crate) tool: bool,
    draft: Option<Draft>,
    /// The latest pointer target, kept when the pointer leaves the canvas.
    target: Option<Target>,
    /// Why the pad under the pointer cannot end the route, shown at the pointer.
    off_route: Option<String>,
    /// Where a drag that picks pads started.
    box_start: Option<Pos2>,
    /// The pad the tool's key picked, until the next click, which keeps it.
    key_pick: Option<Pad>,
    /// Last refusal from this tool, so an accepted click never clears a different status message.
    pub(crate) notice: Option<String>,
    /// A free click, and whether it finishes the route, held until the dry run for exactly that
    /// course passes, so a refused vertex is never fixed.
    pending: Option<((Point, Option<OnRow>), bool, Style)>,
    #[cfg(test)]
    pub(crate) hold_click: bool,
    /// The latest dry-run request, so painting can tell a current preview from an older one.
    requested: Option<Value>,
    shown: Option<Shown>,
    /// Last validated click, not the newer pointer request.
    fixed_ink: Option<Shown>,
    /// Backspace removes one vertex, not necessarily a whole click.
    refresh_fixed: bool,
    /// Leave each vertex on a 45° diagonal, or with 90° corners vertically, first. Toggled with `/`.
    diagonal_first: bool,
    /// The board's preferred width and clearance, used until a pad is picked.
    board_width_nm: i64,
    board_gap_nm: i64,
    width_override: Option<i64>,
    gap_override: Option<i64>,
    pair_gap_override: Option<i64>,
    wide_gap_override: Option<i64>,
    /// Keep the tracks as far apart as their start pads until they close up for the end pads.
    keep_spacing: bool,
    /// Steps of the gap that wait to be applied.
    pub(crate) gap: GapSteps,
    /// Corner radius of the innermost track.
    pub(crate) radius: CornerRadius,
    /// Whether the next leg steps sideways and keeps its direction, instead of turning.
    offset: bool,
    note: Note,
    /// The keys of the larger and the smaller radius, of the sideways step and of the larger and the
    /// smaller gap, as the menu shows them.
    keys: [String; 5],
    /// Ribbon field text, whether the field is being edited and whether its text was changed
    /// since it took focus, per [`Size`].
    pub(crate) text: [String; 5],
    pub(crate) editing: [bool; 5],
    pub(crate) edited: [bool; 5],
}

impl BundleTool {
    /// Arm the tool with nothing picked. Text left in a size field when the tool was put away is dropped.
    pub(super) fn start(&mut self) {
        self.cancel();
        self.tool = true;
        self.editing = [false; 5];
        self.edited = [false; 5];
    }

    /// Drop the tool, its draft and preview. Size choices remain, and so does `notice`: the host
    /// may still show that refusal, and the next accepted pick clears it only while it does.
    pub(super) fn cancel(&mut self) {
        self.tool = false;
        self.drop_draft();
    }

    /// Drop the draft and everything previewed for it, keeping the tool armed.
    fn drop_draft(&mut self) {
        self.draft = None;
        self.target = None;
        self.off_route = None;
        self.box_start = None;
        self.key_pick = None;
        self.pending = None;
        self.requested = None;
        self.shown = None;
        self.fixed_ink = None;
        self.refresh_fixed = false;
        self.radius.forget_steps();
        self.gap.forget();
        self.note = Note::default();
    }

    /// Switch the next leg between turning towards the pointer and stepping sideways.
    pub(crate) fn toggle_offset(&mut self, ctx: &egui::Context) {
        if self.pending.is_some() {
            return;
        }
        self.offset = !self.offset;
        self.note.show(if self.offset { "Sideways offset" } else { "Angle" }, ctx);
    }

    /// Show the corners just chosen at the pointer for a moment.
    fn note_corners(&mut self, corners: Posture, ctx: &egui::Context) {
        self.note.show(if corners == Posture::Orthogonal { "90° corners" } else { "45° corners" }, ctx);
    }

    /// Apply this frame's steps of the corner radius, as [`super::pair::PairTool::step_radius`] does
    /// for a pair, and of the track gap. Steps taken while a click waits for its dry run are dropped.
    pub(crate) fn step_sizes(&mut self, response: &Response, enabled: bool, unit: units::Unit, keymap: &crate::keymap::Keymap) {
        if !self.tool || !enabled || self.pending.is_some() {
            if self.tool && enabled {
                self.radius.discard_input(response);
                self.gap.take(response);
            } else {
                self.radius.forget_steps();
            }
            self.gap.forget();
            return;
        }
        self.keys = [
            crate::keymap::BOARD_RADIUS_UP,
            crate::keymap::BOARD_RADIUS_DOWN,
            crate::keymap::BOARD_ROUTE_OFFSET,
            crate::keymap::BOARD_GAP_UP,
            crate::keymap::BOARD_GAP_DOWN,
        ]
        .map(|id| keymap.display_or_empty(id));
        let steps = self.gap.take(response);
        if steps != 0 {
            let label = self.step_gap(steps, unit);
            self.text[Size::Gap.index()] = units::edit_label(self.gap_nm(), unit);
            // The wide gap can follow the track gap. Text being entered for it stays.
            if !self.edited[Size::WideGap.index()] {
                self.text[Size::WideGap.index()] = units::edit_label(self.wide_gap_nm(), unit);
            }
            self.note.show(label, &response.ctx);
        }
        if let Some(label) = self.radius.step(response, self.widest_nm(), unit) {
            self.text[Size::Radius.index()] = units::edit_label(self.radius.nm, unit);
            self.note.show(label, &response.ctx);
        }
    }

    /// Move the gap by `steps` round numbers in `unit`, no closer than the gap the rules give. Back
    /// there, the gap follows the rules again. The gap within differential pairs stays as it is.
    /// Returns what to show at the pointer.
    fn step_gap(&mut self, steps: i32, unit: units::Unit) -> String {
        let (before, smallest) = (self.gap_nm(), self.rule_gap_nm());
        let gap = stepped_gap(before, steps, smallest, unit);
        self.gap_override = (gap != smallest).then_some(gap);
        let name = if steps < 0 && gap == before { "Smallest gap" } else { "Gap" };
        format!("{name} {}", units::label(gap, unit))
    }

    /// Find the pads where every track of the route in progress finds its end, if not yet done.
    /// While pads are picked, also after taking the route back, there are none. The open ends that the
    /// picked nets share are looked up again whenever the nets change.
    pub(super) fn find_end_pads(&mut self, view: BoardView<'_>) {
        let Some(draft) = &mut self.draft else { return };
        let nets: Vec<usize> = draft.members.iter().map(|member| member.membership).collect();
        if draft.open.0 != nets {
            let groups = Uuid::parse_str(&draft.layer).ok().filter(|_| nets.len() > 1).map(|layer| open_groups(view, layer, &nets));
            draft.open = (nets, groups.unwrap_or_default());
        }
        if draft.points.is_empty() {
            draft.ends = None;
            draft.rows.clear();
            return;
        }
        if draft.ends.is_some() {
            return;
        }
        let Ok(layer) = Uuid::parse_str(&draft.layer) else { return };
        let pads = other_pads(view, layer, draft);
        draft.ends = Some(EndPads::new(layer, &pads, |net, pad| {
            draft.members.iter().all(|member| member.membership == net || pads.nearest(member.membership, pad).is_ok())
        }));
        draft.rows = end_rows(&pads, &draft.members);
    }

    /// The pads the route in progress can end on; `None` while pads are still picked.
    pub(super) fn end_pads(&self) -> Option<&EndPads> {
        self.draft.as_ref().filter(|draft| !draft.points.is_empty())?.ends.as_ref()
    }

    /// Why the pad under the pointer cannot end the route, if it cannot.
    #[cfg(test)]
    pub(crate) fn off_route(&self) -> Option<&str> {
        self.off_route.as_deref()
    }

    /// Escape drops the picked pads and the unfinished route first, then disarms the tool. Returns
    /// false when the tool was not armed.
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

    /// The published route ends its draft; the tool stays armed for the next group.
    pub(super) fn published(&mut self) {
        if self.tool {
            self.drop_draft();
        }
    }

    /// Whether pads are picked or a route is in progress.
    pub(crate) fn routing(&self) -> bool {
        self.draft.is_some()
    }

    /// The latest dry-run request.
    #[cfg(test)]
    pub(crate) fn requested(&self) -> Option<&Value> {
        self.requested.as_ref()
    }

    /// Fixed centerline vertices of the draft, and whether a click waits for its dry run.
    #[cfg(test)]
    pub(crate) fn fixed_centerline(&self) -> (Vec<Point>, bool) {
        (self.draft.as_ref().map_or_else(Vec::new, |draft| draft.points.clone()), self.pending.is_some())
    }

    /// How many nets are picked, and whether the route already left their pads.
    pub(crate) fn progress(&self) -> (usize, bool) {
        self.draft.as_ref().map_or((0, false), |draft| (draft.members.len(), !draft.points.is_empty()))
    }

    /// What the status bar says while the tool is armed: its next clicks and keys, with the shortcuts
    /// that can be changed as they are set. An action without a shortcut is left out.
    pub(crate) fn prompt(&self, keymap: &crate::keymap::Keymap) -> String {
        let key = |id, action: &str| match keymap.display_or_empty(id) {
            keys if keys.is_empty() => String::new(),
            keys => format!(" · {keys} {action}"),
        };
        let keys = || {
            [
                key(crate::keymap::BOARD_ROUTE_OFFSET, "offset"),
                key(crate::keymap::BOARD_RADIUS_DOWN, "smaller radius"),
                key(crate::keymap::BOARD_RADIUS_UP, "larger radius"),
                key(crate::keymap::BOARD_GAP_DOWN, "smaller gap"),
                key(crate::keymap::BOARD_GAP_UP, "larger gap"),
            ]
            .concat()
        };
        let next = match self.progress() {
            (0, _) => "Click the pads to route from, or drag a box around them".to_owned(),
            (1, _) => "Pick more pads · Click a picked pad to take it out".to_owned(),
            (_, false) => format!("Pick more pads, or click beside them to start the tracks · / flip{} · Backspace undo", keys()),
            (_, true) => {
                format!(
                    "Click to fix a vertex · Click an end pad or open ends of the group to finish · / flip{} · Backspace undo · Enter or End finish",
                    keys()
                )
            }
        };
        format!("Track group · {next} · Esc cancel")
    }

    /// Forget explicit width and gap choices, after a board or rule change.
    pub(super) fn reset_sizes(&mut self) {
        self.width_override = None;
        self.gap_override = None;
        self.pair_gap_override = None;
        self.wide_gap_override = None;
    }

    /// The board's preferred width and clearance, which apply until the picked nets' rules do.
    pub(super) fn defaults(&mut self, width_nm: i64, gap_nm: i64) {
        (self.board_width_nm, self.board_gap_nm) = (width_nm, gap_nm);
    }

    /// The width of every track, in the order of the members.
    fn widths(&self) -> Vec<i64> {
        let members = self.draft.iter().flat_map(|draft| &draft.members);
        members.map(|member| self.width_override.unwrap_or(member.width_nm)).collect()
    }

    /// For each member, the index of its partner in a differential pair; see [`Draft::partners`].
    fn partners(&self) -> Vec<Option<usize>> {
        self.draft.as_ref().map_or_else(Vec::new, Draft::partners)
    }

    /// Whether both nets of a saved differential pair are picked.
    pub(crate) fn has_pairs(&self) -> bool {
        self.partners().iter().any(Option::is_some)
    }

    /// Whether a net is chosen for the wide gap.
    pub(crate) fn has_wide(&self) -> bool {
        self.draft.iter().flat_map(|draft| &draft.members).any(|member| member.wide)
    }

    /// The picked pad under `pointer` as the index of its member, and whether that net, or its pair, has the
    /// wide gap.
    fn wide_at(&self, pointer: Pos2, camera: &Camera, rect: Rect, view: BoardView<'_>) -> Option<(usize, bool)> {
        let draft = self.draft.as_ref()?;
        let hit = pad_at(pointer, camera, rect, view, Uuid::parse_str(&draft.layer).ok()?)?;
        let index = draft.members.iter().position(|member| member.pad == hit.pad)?;
        Some((index, self.gaps().is_wide(index)))
    }

    /// Give the member at `index`, and the other net of its pair, the wide gap or take it back.
    fn toggle_wide(&mut self, index: usize) {
        let gaps = self.gaps();
        let wide = !gaps.is_wide(index);
        let Some(draft) = &mut self.draft else { return };
        for index in [Some(index), gaps.partner(index)].into_iter().flatten() {
            if let Some(member) = draft.members.get_mut(index) {
                member.wide = wide;
            }
        }
    }

    /// The open ends offered to the tracks at their present sizes, with how they meet them or why
    /// they cannot; see [`OpenGroup::meet`].
    fn open(&self) -> Vec<Offer<'_>> {
        let wanted = Wanted {
            widths_nm: self.widths(),
            gaps: self.gaps(),
            clearances_nm: [self.clearance_nm().unwrap_or(0), self.pair_clearance_nm(), self.clearance_nm().unwrap_or(0)],
            widen_nm: bundle_span_nm(&[0, 0], &[0], self.radius.nm),
        };
        let groups = self.draft.iter().flat_map(|draft| &draft.open.1);
        groups.filter_map(|group| Some((group, group.meet(&wanted)?))).collect()
    }

    /// The largest clearance of the nets picked as differential pairs; the board's without any.
    fn pair_clearance_nm(&self) -> i64 {
        let paired = self.draft.iter().flat_map(|draft| draft.members.iter().zip(draft.partners()));
        paired.filter(|(_, partner)| partner.is_some()).map(|(member, _)| member.clearance_nm).max().unwrap_or(self.board_gap_nm)
    }

    /// The gap within every differential pair: the one chosen, or the one that the pair tool starts
    /// with for the pair with the largest clearance.
    fn pair_gap_nm(&self) -> i64 {
        self.pair_gap_override.unwrap_or_else(|| default_gap(self.pair_clearance_nm()))
    }

    /// The gap beside the nets chosen for a wider one: the one entered, or twice the track gap. Never less
    /// than the track gap.
    fn wide_gap_nm(&self) -> i64 {
        let gap_nm = self.gap_nm();
        self.wide_gap_override.unwrap_or(gap_nm * 2).max(gap_nm)
    }

    /// The gaps to ask for between the picked tracks, as the command lays them.
    fn gaps(&self) -> Gaps {
        self.gaps_from(&self.draft.as_ref().map_or_else(Vec::new, Draft::across))
    }

    /// [`Self::gaps`] for start pads that lie at `across`.
    fn gaps_from(&self, across: &[f64]) -> Gaps {
        let wide = self.draft.iter().flat_map(|draft| &draft.members).map(|member| member.wide).collect();
        let mut gaps = Gaps::new([self.gap_nm(), self.pair_gap_nm(), self.wide_gap_nm()], self.partners(), wide);
        if self.keep_spacing {
            gaps.keep_starts(across, &self.widths());
        }
        gaps
    }

    /// How far to the left of the centerline `points` with its sideways `steps` the command lays the
    /// middle of the tracks with the gaps `asked_nm`; see [`Gaps::middle_shift`].
    fn middle_shift(&self, (points, steps): (&[Point], &[SidewaysStep]), asked_nm: [i64; 3]) -> f64 {
        let Some((draft, direction)) = self.draft.as_ref().zip(run_direction(points, steps, 0)) else { return 0. };
        let across = draft.across_run(direction);
        self.gaps_from(&across).asking(asked_nm, &self.widths()).middle_shift(&across)
    }

    /// The gaps between the neighbours of the picked tracks, from left to right.
    fn neighbour_gaps(&self) -> Vec<i64> {
        self.draft.as_ref().map_or_else(Vec::new, |draft| self.gaps().between_neighbours(&draft.across(), &self.widths()))
    }

    /// The largest clearance of the picked nets; `None` without any.
    fn clearance_nm(&self) -> Option<i64> {
        self.draft.iter().flat_map(|draft| &draft.members).map(|member| member.clearance_nm).max()
    }

    /// The widest track, or the width that the first one would get.
    fn widest_nm(&self) -> i64 {
        self.widths().into_iter().max().or(self.width_override).unwrap_or(self.board_width_nm)
    }

    /// The gap of the next request: the one chosen, or the one the rules give.
    fn gap_nm(&self) -> i64 {
        self.gap_override.unwrap_or_else(|| self.rule_gap_nm())
    }

    /// The largest clearance of the picked nets. Rules without a clearance give the width of the
    /// widest track, as tracks may not touch.
    fn rule_gap_nm(&self) -> i64 {
        let clearance = self.clearance_nm().unwrap_or(self.board_gap_nm);
        if clearance > 0 { clearance } else { self.widest_nm() }
    }

    /// What a ribbon field shows: the dimension the next request uses, or "By net" for the width
    /// while the nets have different ones of their own.
    pub(crate) fn label(&self, size: Size, unit: units::Unit) -> String {
        let nm = match size {
            Size::Width if self.widths().windows(2).any(|pair| pair[0] != pair[1]) => return "By net".into(),
            Size::Width => self.widest_nm(),
            Size::Gap => self.gap_nm(),
            Size::PairGap => self.pair_gap_nm(),
            Size::WideGap => self.wide_gap_nm(),
            Size::Radius => self.radius.nm,
        };
        units::edit_label(nm, unit)
    }

    /// Choose a width, a gap or the corner radius. It applies to the current draft at once and to later ones
    /// until the board or its rules change. Refused, unchanged, outside the width limits, for a gap
    /// that is not above zero, for a wide gap below the track gap, or for a radius outside the command's
    /// limits.
    pub(crate) fn select(&mut self, size: Size, value: i64) -> Result<(), String> {
        match size {
            Size::Width if !(MIN_WIDTH_NM..=MAX_WIDTH_NM).contains(&value) => {
                Err(format!("Track width must be between {MIN_WIDTH_NM} nm and {MAX_WIDTH_NM} nm."))
            }
            Size::Gap | Size::PairGap | Size::WideGap if value > pcbcraft_engine::schematic::MAX_CENTER_NM => {
                let name = match size {
                    Size::PairGap => "Pair gap",
                    Size::WideGap => "Wide gap",
                    _ => "Track gap",
                };
                Err(format!("{name} must be at most {} nm.", pcbcraft_engine::schematic::MAX_CENTER_NM))
            }
            Size::Gap if value <= 0 => Err("Track gap must be above zero.".into()),
            Size::PairGap if value <= 0 => Err("Pair gap must be above zero.".into()),
            Size::WideGap if value < self.gap_nm() => Err(format!("Wide gap must be at least the track gap of {} nm.", self.gap_nm())),
            Size::Width => {
                self.width_override = Some(value);
                Ok(())
            }
            Size::Gap => {
                self.gap_override = Some(value);
                Ok(())
            }
            Size::PairGap => {
                self.pair_gap_override = Some(value);
                Ok(())
            }
            Size::WideGap => {
                self.wide_gap_override = Some(value);
                Ok(())
            }
            Size::Radius => self.radius.select(value),
        }
    }

    /// How the next leg is drawn, with 45° or 90° `corners`. The widest gap between neighbours sets
    /// the pitch, so a leg that some track has no room for is left out.
    fn style(&self, corners: Posture) -> Style {
        let (gaps, radius_nm) = (self.neighbour_gaps(), self.radius.nm);
        let widest_gap_nm = gaps.iter().copied().max().unwrap_or_else(|| self.gap_nm());
        let sizes = Sizes { pitch_nm: self.widest_nm() + widest_gap_nm, span_nm: bundle_span_nm(&self.widths(), &gaps, radius_nm), radius_nm };
        Style { bend: Bend { posture: corners, flipped: self.diagonal_first }, offset: self.offset, sizes }
    }

    #[cfg(test)]
    pub(crate) fn fixed_tracks(&self) -> Option<Vec<&[Point]>> {
        Some(self.fixed_ink.as_ref()?.tracks.iter().map(|(points, _)| points.as_slice()).collect())
    }

    /// The tracks of the preview validated for the latest request.
    #[cfg(test)]
    pub(crate) fn preview_tracks(&self) -> Option<Vec<&[Point]>> {
        let shown = self.shown.as_ref().filter(|shown| Some(&shown.params) == self.requested.as_ref())?;
        Some(shown.tracks.iter().map(|(points, _)| points.as_slice()).collect())
    }
}

/// `hit` as a member of the group, with the width and clearance its net's rules give there. Its
/// partner is left for the caller, who looks up the pairs of all picked nets at once.
fn member(
    view: BoardView<'_>,
    hit: Hit,
    explicit: Option<i64>,
    rules: Option<pcbcraft_engine::board::class_rules::Applied>,
) -> Result<Member, String> {
    let membership = hit.membership.ok_or_else(|| format!("Pad {} has no net. Pick pads with a net to route.", hit.pad.number))?;
    let base = view.effective_rules().values;
    let (mut width_nm, mut clearance_nm) = (base.preferred_track_width_nm, base.clearance_nm);

    if let Some(policy) = rules.filter(|policy| policy.has_dimensions()) {
        width_nm = policy.track_width(explicit).map_err(|error| error.to_string())?;
        clearance_nm = clearance_nm.max(policy.clearance_nm().map_err(|error| error.to_string())?);
    }
    Ok(Member { pad: hit.pad, membership, width_nm, clearance_nm, partner: None, wide: false })
}

/// A net's name for a message.
fn net_name(view: BoardView<'_>, membership: usize) -> String {
    view.net_membership_name(membership).unwrap_or_else(|| "this net".into())
}

/// Every pad with a net and copper on `layer` whose contact point lies in `window`.
fn pads_in(window: Rect, camera: &Camera, rect: Rect, view: BoardView<'_>, layer: Uuid) -> Vec<Hit> {
    let mut hits = Vec::new();
    for footprint in view.footprints() {
        let inside = lands(&footprint, layer).filter(|(land, pad)| land.net_membership.is_some() && window.contains(camera.screen(pad.center, rect)));
        hits.extend(inside.map(|(land, pad)| Hit { pad, membership: land.net_membership, over: true }));
    }
    hits
}

/// The pads on the nets of the group with copper on `layer`, without those it starts from.
fn other_pads(view: BoardView<'_>, layer: Uuid, draft: &Draft) -> Candidates {
    Candidates::group(view, layer, |net, pad| draft.member(net).is_some_and(|index| draft.members[index].pad != *pad))
}

/// The pads that the tracks end on when `hit` is clicked, in the order of the members. Refused when
/// a net has no other pad on the layer, or two that are equally near.
fn end_pads(view: BoardView<'_>, layer: Uuid, draft: &Draft, hit: &Hit) -> Result<Vec<Pad>, String> {
    let pads = other_pads(view, layer, draft);
    let nearest = |member: &Member| {
        if Some(member.membership) == hit.membership {
            return Ok(hit.pad.clone());
        }
        let name = || net_name(view, member.membership);
        pads.nearest(member.membership, &hit.pad).cloned().map_err(|missing| match missing {
            NoEnd::None => format!("{} has no other pad on this layer to end on. Press Enter to finish beside the last point instead.", name()),
            NoEnd::Tie(a, b) => {
                format!("Pads {a} and {b} of {net} are equally near, so its end is ambiguous; click the pad of {net} instead.", net = name())
            }
        })
    };
    draft.members.iter().map(nearest).collect()
}

/// The middle of the pads that the tracks of `members` would end on, for each of `pads` that a click
/// could choose, each place once.
fn end_rows(pads: &Candidates, members: &[Member]) -> Vec<Point> {
    let row = |net: usize, pad: &Pad| {
        let end = |member: &Member| if member.membership == net { Some(pad.center) } else { Some(pads.nearest(member.membership, pad).ok()?.center) };
        members.iter().map(end).collect::<Option<Vec<Point>>>().map(|ends| middle(ends.into_iter()))
    };
    let mut rows: Vec<Point> = Vec::new();
    for net in members.iter().map(|member| member.membership) {
        rows.extend(pads.on(net).filter_map(|pad| row(net, pad)));
    }
    rows.sort_unstable_by_key(|at| (at.x_nm, at.y_nm));
    rows.dedup();
    rows
}

/// The one of `rows` on the visible canvas that is nearest to the pointer. Lines through all the rows of a
/// large board would hold the pointer nearly everywhere.
fn nearest_row(rows: &[Point], pointer: Pos2, camera: &Camera, rect: Rect) -> Option<Point> {
    let distance = |row: Point| camera.screen(row, rect).distance(pointer);
    rows.iter().copied().filter(|row| rect.contains(camera.screen(*row, rect))).min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
}

/// The free centerline point under the pointer: the grid point (see [`grid_from`]), moved onto the
/// [`nearest_row`] or the horizontal or vertical line through it as [`to_middles`] does for a pair. With
/// `snap_to_grid` false (Ctrl held) or snapping off in the pane the exact pointer position is used.
fn free_point(pointer: Pos2, camera: &Camera, rect: Rect, draft: &Draft, snap_to_grid: bool) -> Target {
    let at = grid_from(pointer, camera, rect, draft.middle(), snap_to_grid);
    let Some(row) = nearest_row(&draft.rows, pointer, camera, rect).filter(|_| snap_to_grid && camera.snap_enabled()) else {
        return Target::Free(at, None);
    };
    let (at, axes) = to_middles(pointer, camera, rect, at, (&[row], &[]));
    Target::Free(at, (axes != (false, false)).then_some(OnRow { row, axes }))
}

/// The target under the pointer. A click is refused where end pads cannot be found and, once the
/// route left its pads, on the copper of a pad of another net. Near the `open` ends that the tracks can
/// join, the route runs to them.
fn target_at(
    pointer: Pos2,
    camera: &Camera,
    rect: Rect,
    view: BoardView<'_>,
    (draft, open): (&Draft, &[Offer<'_>]),
    snap_to_grid: bool,
) -> (Target, Option<Refusal>) {
    let free = free_point(pointer, camera, rect, draft, snap_to_grid);
    let Ok(layer) = Uuid::parse_str(&draft.layer) else { return (free, None) };
    let hit = pad_at(pointer, camera, rect, view, layer);
    if !hit.as_ref().is_some_and(|hit| hit.over)
        && let Some((group, meeting)) = open.iter().find(|(group, _)| group.under(pointer, camera, rect))
    {
        return match meeting {
            Ok(meeting) => (Target::Open(Box::new((*group).clone()), *meeting), None),
            Err(reason) => (free, Some(Refusal::Blocked(reason.clone()))),
        };
    }
    let Some(hit) = hit else { return (free, None) };
    let Some(index) = hit.membership.and_then(|membership| draft.member(membership)) else {
        return if draft.points.is_empty() { (Target::Pick(hit.pad), None) } else { (free, hit.off_route(view, "group").map(Refusal::OffRoute)) };
    };
    if draft.members[index].pad == hit.pad || draft.members.len() < 2 {
        return (Target::Pick(hit.pad), None);
    }
    match end_pads(view, layer, draft, &hit) {
        Ok(pads) => (Target::Pads(pads), None),
        Err(error) => (free, Some(Refusal::NoEnds(error))),
    }
}

/// The centerline to `target`, with its sideways steps. `None` without a draft, over a pad to pick, or
/// where no centerline to open ends is found that the tracks meet them from.
/// Where the command lays the tracks beside their centerline, the one to open ends leads as far beside
/// them, so that tracks running straight on meet them.
fn course(tool: &BundleTool, target: &Target, style: Style) -> Option<(Vec<Point>, Vec<SidewaysStep>)> {
    let draft = tool.draft.as_ref()?;
    match target {
        Target::Free(point, on_row) => Some(free_course((&draft.course(), &draft.steps), *point, *on_row, style)),
        Target::Pads(pads) => Some(course_to(&draft.course(), &draft.steps, middle(pads.iter().map(|pad| pad.center)), style, false)),
        Target::Open(group, meeting) => {
            let approach = Approach::new(style, draft.side_by_side(), meeting.room_nm);
            let reach = |left_nm| group.course(&draft.course(), &draft.steps, approach, left_nm);
            // Which side is left follows from the way the route leaves its pads, which the new end can
            // change. Without a course that agrees with its own side, the ends are not met.
            let mut left_nm = 0.;
            for _ in 0..3 {
                let line = reach(left_nm);
                let wanted = tool.middle_shift((&line.0, &line.1), meeting.gaps_nm);
                if (wanted - left_nm).abs() <= 1. {
                    return Some(line);
                }
                left_nm = wanted;
            }
            None
        }
        Target::Pick(_) => None,
    }
}

/// The fixed vertices and steps extended to the free `point`. A short leg beside the route's line is left
/// out as for any free point, unless that would take the point off the row of end pads it lines up
/// with; where rounded bends have no room for that leg, it is left out all the same.
fn free_course((points, steps): (&[Point], &[SidewaysStep]), point: Point, on_row: Option<OnRow>, style: Style) -> (Vec<Point>, Vec<SidewaysStep>) {
    let settled = course_to(points, steps, point, style, true);
    let lost = |on_row: OnRow| settled.0.last().is_some_and(|end| !on_row.keeps(*end));
    if style.offset || !on_row.is_some_and(lost) {
        return settled;
    }
    let exact = Style { sizes: Sizes { pitch_nm: 0, ..style.sizes }, ..style };
    let exact = course_to(points, steps, point, exact, true);
    if arcs_fit(&exact.0[points.len().saturating_sub(1)..], style) { exact } else { settled }
}

/// Whether every leg of `line` has room for a rounded bend of the whole group at both its ends. Always
/// true with sharp corners.
fn arcs_fit(line: &[Point], style: Style) -> bool {
    let Sizes { span_nm, radius_nm, .. } = style.sizes;
    // How much of a leg an arc takes up: the tangent of half the turn times the radius in the middle.
    let turn = if style.bend.posture == Posture::Orthogonal { 1. } else { std::f64::consts::FRAC_PI_8.tan() };
    let room = 2. * turn * (radius_nm as f64 + span_nm as f64 / 2.);
    radius_nm <= 0 || line.windows(2).all(|leg| ((leg[1].x_nm - leg[0].x_nm) as f64).hypot((leg[1].y_nm - leg[0].y_nm) as f64) >= room)
}

/// The `pcb.route_bundle` parameters for the fixed centerline extended to `target`. The width is left
/// to each net's rules unless one was chosen, and a corner radius of zero is left out, as are the gap
/// within pairs while no pair is picked and the wide gap while no net is chosen for it. `None` with
/// fewer than two nets, over a pad to pick, or while the centerline has a single point.
fn params(tool: &BundleTool, target: &Target, corners: Posture, board: Uuid, dry_run: bool) -> Option<Value> {
    let draft = tool.draft.as_ref().filter(|draft| draft.members.len() > 1)?;
    let (centerline, steps) = course(tool, target, tool.pending.map_or_else(|| tool.style(corners), |(_, _, style)| style))?;
    if centerline.len() < 2 {
        return None;
    }
    let [gap_nm, pair_gap_nm, wide_gap_nm] = match target {
        Target::Open(_, meeting) => meeting.gaps_nm,
        _ => tool.gaps().asked_nm,
    };
    let mut params = json!({
        "board": board, "layer": draft.layer, "centerline": centerline, "gap_nm": gap_nm,
        "starts": draft.members.iter().map(|member| member.pad.number_address()).collect::<Vec<_>>(),
        "expected_revision": draft.source.revision,
    });
    if let Some(width_nm) = tool.width_override {
        params["width_nm"] = json!(width_nm);
    }
    if tool.has_pairs() {
        params["pair_gap_nm"] = json!(pair_gap_nm);
    }
    if tool.has_wide() {
        params["wide_starts"] = draft.members.iter().enumerate().filter(|(_, member)| member.wide).map(|(index, _)| index).collect();
        params["wide_gap_nm"] = json!(wide_gap_nm);
    }
    if tool.keep_spacing {
        params["keep_start_spacing"] = json!(true);
    }
    if tool.radius.nm > 0 {
        params["corner_radius_nm"] = json!(tool.radius.nm);
    }
    if !steps.is_empty() {
        params["sideways_steps"] = json!(steps);
    }
    if let Target::Pads(pads) = target {
        params["ends"] = pads.iter().map(Pad::number_address).collect();
    }
    if let Target::Open(group, meeting) = target
        && meeting.ends
    {
        params["ends"] = json!(group.joints.as_ref()?);
    }
    if dry_run {
        params["dry_run"] = json!(true);
    }
    Some(params)
}

/// Build the committing `pcb.route_bundle` for the draft ending at `target`, or at its fixed vertices
/// when `target` is `None`. Refused with fewer than two nets or while no vertex has been fixed.
fn commit(state: &State, board: Uuid, target: Option<Target>) -> Result<Command, String> {
    let tool = &state.bundle;
    let draft = tool.draft.as_ref().ok_or("Pick the pads to route from first.")?;
    if draft.members.len() < 2 {
        return Err("Pick at least two pads on different nets.".into());
    }
    let target = match (target, draft.points.last()) {
        (Some(target), _) => target,
        (None, Some(last)) => Target::Free(*last, None),
        (None, None) => return Err("Fix at least one point of the route before finishing it.".into()),
    };
    let params = params(tool, &target, state.corners, board, false).ok_or("Fix at least one point of the route before finishing it.")?;
    Ok(Command::new(draft.source, ROUTE_BUNDLE, params))
}

/// Actions of the tool's context menu.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BundleAction {
    Finish,
    Back,
    Posture,
    Corners,
    /// Switch between an angle and a step sideways.
    Offset,
    /// Step the corner radius: up as positive.
    Radius(i32),
    /// Step the track gap: up as positive.
    Gap(i32),
    /// Switch between closing up right after the pads and keeping their spacing.
    KeepSpacing,
    /// Give the member with this index the wide gap, or take it back.
    Wide(usize),
    Cancel,
}

/// Present the tool's commands in the shared canvas menu. Escape cancels the same step as the canvas
/// shortcut. `progress` is what [`BundleTool::progress`] gives. `keys` are [`BundleTool::keys`]. `corners` are the
/// corners of the next leg and the key that switches them. `keep_spacing` tells whether the pads' spacing is
/// kept, and `wide` is what [`BundleTool::wide_at`] gives where the menu was opened.
fn bundle_menu(
    ui: &mut Ui,
    progress: (usize, bool),
    offset: bool,
    keys: &[String; 5],
    (corners, corners_key): (Posture, &str),
    (keep_spacing, wide): (bool, Option<(usize, bool)>),
) -> Option<BundleAction> {
    if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        ui.close();
        return Some(BundleAction::Cancel);
    }
    let (picked, left) = progress;
    if MenuItem::new("Finish tracks").tool_icon(ToolIcon::Bus).shortcut("Enter").enabled(picked > 1 && left).show(ui) {
        return Some(BundleAction::Finish);
    }
    let back = if left { "Remove last vertex" } else { "Remove last pad" };
    if MenuItem::new(back).icon(MenuIcon::Undo).shortcut("Backspace").enabled(picked > 0).show(ui) {
        return Some(BundleAction::Back);
    }
    if MenuItem::new("Flip posture").tool_icon(ToolIcon::Bus).shortcut("/").show(ui) {
        return Some(BundleAction::Posture);
    }
    if MenuItem::new("90° corners").toggle(corners == Posture::Orthogonal).shortcut(corners_key).show(ui) {
        return Some(BundleAction::Corners);
    }
    if MenuItem::new(if offset { "Turn towards the pointer" } else { "Step sideways" }).shortcut(&keys[2]).show(ui) {
        return Some(BundleAction::Offset);
    }
    menu::separator(ui);
    for (label, shortcut, steps) in [("Larger track gap", &keys[3], 1), ("Smaller track gap", &keys[4], -1)] {
        if MenuItem::new(label).shortcut(shortcut).show(ui) {
            return Some(BundleAction::Gap(steps));
        }
    }
    if MenuItem::new("Keep pad spacing").toggle(keep_spacing).show(ui) {
        return Some(BundleAction::KeepSpacing);
    }
    // Disabled rather than left out away from a picked pad, so it can be found.
    if MenuItem::new("Wider gap around this net").toggle(wide.is_some_and(|(_, wide)| wide)).enabled(wide.is_some()).show(ui) {
        return wide.map(|(index, _)| BundleAction::Wide(index));
    }
    menu::separator(ui);
    for (label, shortcut, steps) in [("Larger corner radius", &keys[0], 1), ("Smaller corner radius", &keys[1], -1)] {
        if MenuItem::new(label).shortcut(shortcut).show(ui) {
            return Some(BundleAction::Radius(steps));
        }
    }
    menu::separator(ui);
    MenuItem::new("Cancel").icon(MenuIcon::Close).shortcut("Esc").show(ui).then_some(BundleAction::Cancel)
}

/// Add the pads of a drag's `window` to the group. Pads of nets already in it are passed over. Returns
/// what the status bar should say: that there was nothing to add, or which net was left out because it
/// has several pads in the box.
fn pick_box(state: &mut State, view: BoardView<'_>, source: ViewInput, layer: &str, hits: Vec<Hit>) -> Result<(), String> {
    let layer_id = Uuid::parse_str(layer).map_err(|error| error.to_string())?;
    let mut pads_of = BTreeMap::<usize, usize>::new();
    for membership in hits.iter().filter_map(|hit| hit.membership) {
        *pads_of.entry(membership).or_default() += 1;
    }
    let several = |hit: &Hit| hit.membership.is_some_and(|membership| pads_of.get(&membership).is_some_and(|count| *count > 1));
    let ambiguous: Vec<usize> = hits.iter().filter(|hit| several(hit)).filter_map(|hit| hit.membership).collect();
    let empty = hits.is_empty();
    let hits: Vec<_> = hits
        .into_iter()
        .filter(|hit| !several(hit))
        .filter(|hit| !hit.membership.is_some_and(|net| state.bundle.draft.as_ref().is_some_and(|draft| draft.member(net).is_some())))
        .take(MAX_NETS + 1)
        .collect();
    let contacts: Vec<_> = hits.iter().map(|hit| hit.pad.center).collect();
    let policies = view.route_rules_for_points(&contacts, Some(layer_id)).map_err(|error| error.to_string())?;
    let nets: Vec<usize> = hits.iter().filter_map(|hit| hit.membership).collect();
    let pairs = saved_pairs(view, &nets);
    let partner = |net: usize| pairs.iter().find_map(|found| Some(found.pair.partner(found.pair.role(net)?)));
    let mut draft = state.bundle.draft.take().unwrap_or_else(|| Draft {
        source,
        layer: layer.to_owned(),
        members: Vec::new(),
        points: Vec::new(),
        steps: Vec::new(),
        ends: None,
        rows: Vec::new(),
        open: Default::default(),
    });
    let mut refusal = if empty { Some("The box holds no pad with a net on this layer.".to_owned()) } else { None };
    for (hit, rules) in hits.into_iter().zip(policies) {
        if hit.membership.is_some_and(|membership| draft.member(membership).is_some()) {
            continue;
        }
        if draft.members.len() == MAX_NETS {
            refusal = Some(format!("A group has at most {MAX_NETS} tracks."));
            break;
        }
        match member(view, hit, state.bundle.width_override, rules) {
            Ok(member) => draft.members.push(Member { partner: partner(member.membership), ..member }),
            Err(error) => refusal = Some(error),
        }
    }
    let ambiguous = ambiguous.into_iter().find(|membership| draft.member(*membership).is_none());
    state.bundle.draft = Some(draft).filter(|draft| !draft.members.is_empty());
    match (refusal, ambiguous) {
        (Some(refusal), _) => Err(refusal),
        (None, Some(membership)) => {
            Err(format!("{} has several pads in the box, so it was left out; click the one to route from.", net_name(view, membership)))
        }
        (None, None) => Ok(()),
    }
}

/// Add the clicked pad to the group, or take it out when it is already a start.
fn pick(state: &mut State, view: BoardView<'_>, source: ViewInput, layer: &str, hit: Hit) -> Result<(), String> {
    if let Some(draft) = &mut state.bundle.draft
        && let Some(index) = draft.members.iter().position(|member| member.pad == hit.pad)
    {
        draft.members.remove(index);
        if draft.members.is_empty() {
            state.bundle.drop_draft();
        }
        return Ok(());
    }
    if let Some(membership) = hit.membership
        && state.bundle.draft.as_ref().is_some_and(|draft| draft.member(membership).is_some())
    {
        return Err(format!("{} is already in the group; each net gets one track.", net_name(view, membership)));
    }
    pick_box(state, view, source, layer, vec![hit])
}

/// Input of the armed tool on the active copper layer; see the module's description. The tool's key
/// (`keys.start`) picks the first pad under the pointer, as a click does; with no pad there it changes
/// nothing and the tool stays armed. Enter, End, a
/// double-click or the menu's Finish submits the fixed vertices, and Backspace takes back the last
/// vertex or pad. A changed revision or view, another active layer or disabled input drops the draft
/// without editing. An open menu or chooser elsewhere (`popup_suspended`) only pauses input and keeps
/// the draft. A pending commit owns input until it is published or refused. Refusals come back in
/// `error` for the status bar.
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
    if let Some(draft) = &state.bundle.draft
        && (!(enabled || popup_suspended) || Some(draft.source) != source || draft.layer != layer)
        && !state.preparation.committing()
    {
        if (enabled || popup_suspended) && draft.layer != layer {
            out.error = Some("The active layer changed, so the unfinished tracks were dropped. A group stays on one layer.".into());
        }
        state.preparation.cancel();
        state.bundle.drop_draft();
    }
    if state.preparation.committing() {
        if crate::board_canvas::secondary_pressed_here(response) {
            state.escape();
        }
        return out;
    }
    let Some(source) = source.filter(|_| enabled) else {
        state.bundle.box_start = None;
        return out;
    };
    let menu_open = response.context_menu_opened();
    let progress = state.bundle.progress();
    // Only while the menu is open or opens, as it looks through the pads of the board.
    let opened = (menu_open || response.secondary_clicked()).then(|| menu_anchor(response).or_else(|| response.hover_pos())).flatten();
    let wide = opened.and_then(|pointer| state.bundle.wide_at(pointer, camera, rect, view));
    let action = menu::named_context(response, format!("canvas_menu:{}:route_bundle", source.view().0), |ui| {
        let corners = (state.corners, state.corners_key.as_str());
        bundle_menu(ui, progress, state.bundle.offset, &state.bundle.keys, corners, (state.bundle.keep_spacing, wide))
    })
    .and_then(|menu| menu.inner);
    if action == Some(BundleAction::Cancel) {
        state.escape();
        return out;
    }
    if action.is_none() && (menu_open || response.secondary_clicked()) {
        return out;
    }
    // A click waiting for its dry run owns input: Backspace drops it, and a double-click, Enter,
    // End or the menu's Finish while it waits finishes the route once it is fixed.
    if let Some(pending) = &mut state.bundle.pending {
        if keys.backspace || action == Some(BundleAction::Back) {
            state.bundle.pending = None;
            state.preparation.cancel();
        } else {
            pending.1 |= response.double_clicked() || keys.finish || action == Some(BundleAction::Finish);
            settle_click(state, view.target.board, &mut out);
            if state.bundle.pending.is_some() {
                ui.ctx().request_repaint();
            }
        }
        return out;
    }
    if keys.posture || action == Some(BundleAction::Posture) {
        state.bundle.diagonal_first = !state.bundle.diagonal_first;
    }
    if keys.corners || action == Some(BundleAction::Corners) {
        let corners = state.switch_corners();
        state.bundle.note_corners(corners, ui.ctx());
    }
    if action == Some(BundleAction::Offset) {
        state.bundle.toggle_offset(ui.ctx());
        return out;
    }
    if let Some(BundleAction::Radius(steps)) = action {
        state.bundle.radius.steps += steps;
        ui.ctx().request_repaint();
        return out;
    }
    if let Some(BundleAction::Gap(steps)) = action {
        state.bundle.gap.steps += steps;
        ui.ctx().request_repaint();
        return out;
    }
    if action == Some(BundleAction::KeepSpacing) {
        state.bundle.keep_spacing = !state.bundle.keep_spacing;
        return out;
    }
    if let Some(BundleAction::Wide(index)) = action {
        state.bundle.toggle_wide(index);
        return out;
    }
    if keys.backspace || action == Some(BundleAction::Back) {
        if let Some(draft) = &mut state.bundle.draft {
            state.preparation.cancel();
            if !draft.back() {
                state.bundle.drop_draft();
            } else {
                state.bundle.fixed_ink = None;
                state.bundle.refresh_fixed = !draft.points.is_empty();
            }
        }
        return out;
    }
    if keys.via || keys.via_side.is_some() {
        out.error = Some("A group stays on one layer. Finish the tracks here, then continue each on another layer.".into());
        return out;
    }
    if keys.finish || action == Some(BundleAction::Finish) {
        if state.bundle.draft.is_some() {
            match commit(state, view.target.board, None) {
                Ok(command) => out.command = Some(command),
                Err(error) => out.error = Some(error),
            }
        }
        return out;
    }
    let left = state.bundle.progress().1;
    if response.drag_started_by(PointerButton::Primary) && !left {
        state.bundle.box_start = ui.input(|input| input.pointer.press_origin()).filter(|at| rect.contains(*at));
    }
    // The tool owns this gesture, so a release beyond the click tolerance still places.
    let place = action.is_none() && (response.clicked() || response.drag_stopped_by(PointerButton::Primary));
    // The tool's key picks the first pad under the pointer; away from any pad it only arms the tool.
    if let Some(aimed) = keys.start
        && action.is_none()
        && !place
        && state.bundle.draft.is_none()
        && let Some(hit) = Uuid::parse_str(layer).ok().and_then(|layer_id| pad_at(camera.screen(aimed, rect), camera, rect, view, layer_id))
    {
        let pad = hit.pad.clone();
        out.error = pick(state, view, source, layer, hit).err();
        out.advanced = out.error.is_none();
        state.bundle.key_pick = out.advanced.then_some(pad);
        return out;
    }
    if !place {
        return out;
    }
    let key_pick = state.bundle.key_pick.take();
    let released = ui.input(|input| {
        input.events.iter().rev().find_map(|event| match event {
            egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers } => Some((*pos, *modifiers)),
            _ => None,
        })
    });
    let box_start = state.bundle.box_start.take();
    let Some(pointer) = released.map(|(pos, _)| pos).or_else(|| response.interact_pointer_pos()) else { return out };
    let Ok(layer_id) = Uuid::parse_str(layer) else { return out };
    if let Some(start) = box_start.filter(|start| start.distance(pointer) >= SMALLEST_BOX_PX) {
        let window = Rect::from_two_pos(start, rect.clamp(pointer));
        let before = state.bundle.progress().0;
        out.error = pick_box(state, view, source, layer, pads_in(window, camera, rect, view, layer_id)).err();
        out.advanced = out.error.is_none() && state.bundle.progress().0 != before;
        return out;
    }
    if !rect.contains(pointer) {
        return out;
    }
    let snap_to_grid = !released.map_or_else(|| ui.input(|input| input.modifiers.ctrl), |(_, modifiers)| modifiers.ctrl);
    let Some(draft) = &state.bundle.draft else {
        out.error = match pad_at(pointer, camera, rect, view, layer_id) {
            Some(hit) => pick(state, view, source, layer, hit).err(),
            None => Some("Click the pads to route from, or drag a box around them.".into()),
        };
        out.advanced = out.error.is_none();
        return out;
    };
    let (target, refusal) = target_at(pointer, camera, rect, view, (draft, &state.bundle.open()), snap_to_grid);
    if let Some(refusal) = refusal {
        out.error = Some(refusal.message());
        return out;
    }
    match target {
        // A click on a start pad after the route left it adds nothing.
        Target::Pick(_) if left => {}
        // Nor does one made out of habit on the pad the tool's key just picked.
        Target::Pick(pad) if key_pick.as_ref() == Some(&pad) => out.advanced = true,
        Target::Pick(_) => {
            out.error = pad_at(pointer, camera, rect, view, layer_id).and_then(|hit| pick(state, view, source, layer, hit).err());
            out.advanced = out.error.is_none();
        }
        Target::Pads(_) | Target::Open(..) => match commit(state, view.target.board, Some(target)) {
            Ok(command) => out.command = Some(command),
            Err(error) => out.error = Some(error),
        },
        Target::Free(..) if draft.members.len() < 2 => out.error = Some("Pick at least two pads on different nets.".into()),
        Target::Free(at, on_row) => {
            state.bundle.pending = Some(((at, on_row), response.double_clicked() && left, state.bundle.style(state.corners)));
            settle_click(state, view.target.board, &mut out);
            if state.bundle.pending.is_some() {
                ui.ctx().request_repaint();
            }
        }
    }
    out
}

/// Fix the pending click's vertex only once the copper worker's dry run for exactly that course
/// has passed, as the pair tool does: pointer motion never substitutes another target while it
/// runs. A refusal drops the click, keeps the fixed vertices and reports why in `out.error`; a
/// course without a new vertex is dropped silently. A finishing click then commits the route.
fn settle_click(state: &mut State, board: Uuid, out: &mut Interaction) {
    let corners = state.corners;
    #[cfg(test)]
    if state.bundle.hold_click {
        return;
    }
    let Some(((at, on_row), finish, style)) = state.bundle.pending else { return };
    let target = Target::Free(at, on_row);
    let Some(request) = params(&state.bundle, &target, corners, board, true) else {
        state.bundle.pending = None;
        return;
    };
    if state.bundle.requested.as_ref() != Some(&request) {
        return;
    }
    if let Some(reason) = state.preparation.refusal() {
        out.error = Some(reason.to_owned());
        state.bundle.pending = None;
        return;
    }
    let Some(report) = state.preparation.ready_report() else { return };
    state.bundle.pending = None;
    let Some((points, steps)) = course(&state.bundle, &target, style).filter(|(points, _)| points.len() > 1) else { return };
    let Some(draft) = &mut state.bundle.draft else { return };
    out.advanced = draft.points != points || draft.steps != steps;
    state.bundle.fixed_ink = Shown::from_report(request, &report["route_bundle"]);
    state.bundle.refresh_fixed = false;
    (draft.points, draft.steps) = (points, steps);
    if finish {
        match commit(state, board, None) {
            Ok(command) => out.command = Some(command),
            Err(error) => out.error = Some(error),
        }
    }
}

/// Request the dry run for the pointer's current target on the view's copper worker, and adopt its
/// tracks once they answer the latest request, as [`super::pair::prepare_preview`] does for a pair.
/// Nothing is requested over a pad to pick or while a box is drawn.
pub(super) fn prepare_preview(response: &Response, camera: &Camera, view: BoardView<'_>, state: &mut State, active: Option<&str>, hatch: bool) {
    let rect = response.rect;
    let Some(draft) = &state.bundle.draft else { return };
    if state.preparation.committing() || Some(draft.layer.as_str()) != active {
        return;
    }
    if let Some(((at, on_row), _, _)) = state.bundle.pending {
        (state.bundle.target, state.bundle.off_route) = (Some(Target::Free(at, on_row)), None);
    } else if let Some(pointer) = menu_anchor(response).or_else(|| response.hover_pos()).filter(|point| rect.contains(*point)) {
        let snap_to_grid = !response.ctx.input(|input| input.modifiers.ctrl);
        // A click on a pad whose group cannot find its ends is refused, so nothing is previewed there.
        let (target, refusal) = target_at(pointer, camera, rect, view, (draft, &state.bundle.open()), snap_to_grid);
        (state.bundle.target, state.bundle.off_route) = match refusal {
            None => (Some(target), None),
            Some(Refusal::OffRoute(reason) | Refusal::Blocked(reason)) => (Some(target), Some(reason)),
            Some(Refusal::NoEnds(_)) => (None, None),
        };
    }
    if let Some(Target::Open(group, _)) = &state.bundle.target {
        let refreshed = state.bundle.open().into_iter().find(|(row, _)| *row == group.as_ref()).and_then(|(_, meeting)| meeting.ok());
        state.bundle.target = refreshed.map(|meeting| Target::Open(group.clone(), meeting));
    }
    let source = draft.source;
    let tool = &state.bundle;
    let refresh = hatch && tool.refresh_fixed && tool.pending.is_none();
    let request = if refresh {
        draft.points.last().and_then(|at| params(tool, &Target::Free(*at, None), state.corners, view.target.board, true))
    } else {
        tool.target.as_ref().filter(|_| tool.box_start.is_none()).and_then(|target| params(tool, target, state.corners, view.target.board, true))
    };
    let Some(params) = request else {
        state.preparation.cancel();
        state.bundle.requested = None;
        return;
    };
    let command = Command::new(source, ROUTE_BUNDLE, params.clone());
    if state.preparation.request(command, active.map(str::to_owned), (state.width_nm, state.via_diameter_nm, state.via_drill_nm), false).is_err() {
        return;
    }
    let shown = state.preparation.ready_report().and_then(|report| Shown::from_report(params.clone(), &report["route_bundle"]));
    let tool = &mut state.bundle;
    if refresh {
        tool.requested = None;
        if state.preparation.ready() || state.preparation.refusal().is_some() {
            tool.fixed_ink = shown;
            tool.refresh_fixed = false;
            response.ctx.request_repaint();
        }
        return;
    }
    tool.requested = Some(params);
    if shown.is_some() {
        tool.shown = shown;
    }
}

/// Paint the draft: the tracks of the latest validated preview with their clearance halo (dimmed while
/// a newer request is pending or was refused), the centerline, markers on the picked and the end pads,
/// the line to a row of end pads that the route lines up with, the box of a drag, and the routing crosshair.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    painter: &egui::Painter,
    response: &Response,
    camera: &Camera,
    view: BoardView<'_>,
    state: &State,
    active: Option<&str>,
    appearance: &Appearance,
    hatch: bool,
) {
    let rect = response.rect;
    let anchor = menu_anchor(response);
    let pointer = anchor.or_else(|| response.hover_pos()).filter(|point| rect.contains(*point));
    let snap_to_grid = !painter.ctx().input(|input| input.modifiers.ctrl);
    let tool = &state.bundle;
    let mut aim = pointer.map(|pointer| (grid_target(pointer, camera, rect, snap_to_grid), false));
    if let Some(draft) = &tool.draft {
        // Over a pad to pick there is no route to show.
        if let Some(shown) = tool.shown.as_ref().filter(|_| tool.requested.is_some()) {
            // While finished tracks are being published, only they are current.
            let current = match state.preparation.committing_params() {
                Some(finished) => same_route(&shown.params, finished),
                None => Some(&shown.params) == tool.requested.as_ref() && state.preparation.refusal().is_none(),
            };
            let dimmed = pcbcraft_chrome::board::deferred_preview_painter(painter);
            let p = if current { painter } else { &dimmed };
            let clearance = width_px(camera, rect, draft.members.iter().map(|member| member.clearance_nm).max().unwrap_or_default());
            let color = layer_color(view, appearance, &draft.layer);
            for clearance in [Some(clearance), None] {
                for (index, (track, width_nm)) in shown.tracks.iter().enumerate() {
                    if hatch && current && clearance.is_none() && state.preparation.committing_params().is_none() {
                        let fixed = tool.fixed_ink.as_ref().and_then(|old| old.tracks.get(index)).map_or(&[][..], |(points, _)| points.as_slice());
                        super::paint_member(p, track, fixed, |pt| camera.screen(pt, rect), width_px(camera, rect, *width_nm), color);
                    } else {
                        let path = track.iter().map(|point| camera.screen(*point, rect)).collect();
                        pcbcraft_chrome::board::routing_path(p, path, width_px(camera, rect, *width_nm), clearance, color);
                    }
                }
            }
        }
        let style = tool.pending.map_or_else(|| tool.style(state.corners), |(_, _, style)| style);
        let mut settled = None;
        if let Some(target) = tool.target.as_ref().filter(|_| draft.members.len() > 1 && tool.box_start.is_none())
            && let Some((points, steps)) = course(tool, target, style)
        {
            let guide = pair_centerline(&points, &steps, style.sizes.span_nm, style.sizes.radius_nm).unwrap_or(points);
            settled = guide.last().copied();
            for segment in guide.windows(2) {
                pcbcraft_chrome::board::airwire(painter, camera.screen(segment[0], rect), camera.screen(segment[1], rect));
            }
        }
        for member in &draft.members {
            pcbcraft_chrome::board::drawing_target(painter, camera.screen(member.pad.center, rect));
        }
        // Like the outlined pads, the open ends that the route can finish on are marked.
        for at in tool.open().iter().filter(|(_, meeting)| meeting.is_ok()).flat_map(|(group, _)| &group.ends) {
            pcbcraft_chrome::board::drawing_target(painter, camera.screen(*at, rect));
        }
        match &tool.target {
            Some(Target::Open(group, _)) => aim = Some((group.middle(), true)),
            Some(Target::Pads(pads)) => {
                for pad in pads {
                    pcbcraft_chrome::board::drawing_target(painter, camera.screen(pad.center, rect));
                }
                aim = Some((middle(pads.iter().map(|pad| pad.center)), true));
            }
            // A click fixes the settled point that the guide ends on, not the pointer's grid point.
            Some(Target::Free(point, on_row)) => {
                let end = settled.unwrap_or(*point);
                // A point lined up with a row of end pads shows the line to the middle of the row.
                if let Some(OnRow { row, .. }) = on_row.filter(|on_row| on_row.keeps(end) && on_row.row != end) {
                    pcbcraft_chrome::board::drawing_alignment(painter, [camera.screen(row, rect), camera.screen(end, rect)]);
                }
                aim = Some((end, false));
            }
            Some(Target::Pick(pad)) => aim = Some((pad.center, true)),
            None => {}
        }
    }
    if let Some(start) = tool.box_start
        && let Some(pointer) = painter.ctx().input(|input| input.pointer.interact_pos())
    {
        let window = Rect::from_two_pos(start, rect.clamp(pointer));
        let count = active.and_then(|layer| Uuid::parse_str(layer).ok()).map_or(0, |layer| pads_in(window, camera, rect, view, layer).len());
        pcbcraft_chrome::selection::board_marquee(painter, window, false, count);
    }
    if let (Some(pointer), Some((aim, landed))) = (pointer, aim) {
        if anchor.is_none() {
            painter.ctx().set_cursor_icon(egui::CursorIcon::None);
            pcbcraft_chrome::cursor::track(painter, pointer, camera.screen(aim, rect), landed);
        }
        match &tool.off_route {
            Some(reason) => label_at(painter, pointer, reason),
            None => tool.note.paint(painter, pointer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MM: i64 = 1_000_000;

    fn p(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// Only the row nearest the pointer counts, and only while it is on the canvas.
    #[test]
    fn the_nearest_visible_row_is_lined_up_with() {
        let camera = Camera::default();
        let rect = Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(1000., 800.));
        let [near, far, outside] = [(600., 400.), (200., 100.), (700., 900.)].map(|(x, y)| camera.unsnapped(egui::pos2(x, y), rect));
        let rows = [far, outside, near];
        assert_eq!(nearest_row(&rows, egui::pos2(650., 780.), &camera, rect), Some(near), "the one below the canvas is nearer");
        assert_eq!(nearest_row(&rows, egui::pos2(200., 300.), &camera, rect), Some(far));
        assert_eq!(nearest_row(&[outside], egui::pos2(700., 790.), &camera, rect), None);
    }

    /// A row a little beside the route's line is reached with a short 45° leg instead of being missed by
    /// that little, unless rounded bends have no room there.
    #[test]
    fn a_course_stays_on_the_line_to_a_row() {
        let fixed = [p(0, 0), p(0, -2 * MM)];
        let at = p(50_000, -6 * MM);
        let on_row = Some(OnRow { row: p(50_000, -20 * MM), axes: (true, false) });
        let end = |on_row, radius_nm| {
            let sizes = Sizes { pitch_nm: 400_000, span_nm: 1_200_000, radius_nm };
            let (line, steps) = free_course((&fixed, &[]), at, on_row, Style { bend: Bend::default(), offset: false, sizes });
            assert!(steps.is_empty() && line.starts_with(&fixed), "{line:?}");
            line[line.len() - 1]
        };
        assert_eq!(end(None, 0), p(0, -6 * MM), "a free point runs straight on");
        assert_eq!(end(on_row, 0), at);
        assert_eq!(end(on_row, 500_000), p(0, -6 * MM), "no room for the arcs");
    }
}
