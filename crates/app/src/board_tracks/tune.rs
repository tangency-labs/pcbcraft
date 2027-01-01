//! Route › Tune length, the canvas half of `pcb.tune_track_length` and `pcb.tune_pair_length`
//! (#85). The tool owns only view-local state: the track or pair under the pointer, the
//! matching group chosen for it and the last preview. As for [`pair`](super::pair), every preview
//! is the shared command run as a `dry_run` on the view's copper worker, and a click submits the
//! same command with `expected_revision`, so the canvas and MCP clients place the same meander in
//! one undo step.
//!
//! **Target.** The straight track selected before the tool starts, or the one under the pointer
//! when its key starts it, is the target. Otherwise the straight track under the pointer is only
//! outlined and a click picks it, so crossing other tracks previews nothing. The target stays,
//! whatever the pointer passes over, until the meander is placed or Escape lets it go. A track of a saved differential pair takes the pair's other track with it: the parallel
//! track of the other net beside it on the same layer, along at least [`MIN_OVERLAP_SHARE`] of
//! its length, both highlighted and tuned together.
//!
//! **Side.** The side of the track the pointer is on is the meander's `side`, unless the ribbon's
//! Bumps choice puts them on both sides.
//!
//! **Length.** When the net or pair is a member of a matching group, the group's target sets the
//! length to add, and the command finds the height that fits (`layout: "fit"`) where the pointer is
//! along the track, or as close to it as there is room; G switches between several groups.
//! Otherwise the pointer's distance from the track (from the pair's centerline), in steps of
//! [`HEIGHT_STEP_NM`], is the height, and the meander fills the segment with such bumps
//! (`add_length_nm` with `at_most`).
use super::radius_step::{label_at, refusal_at};
use super::*;
use crate::board_appearance::Connectivity;
use pcbcraft_chrome::units::Unit;
use pcbcraft_engine::board::{
    arc::geometry::ArcGeometry,
    matching_groups::Member,
    track::{MIN_WIDTH_NM, PairRole, TUNE_PAIR_LENGTH, TUNE_TRACK_LENGTH, coupled_gap_nm, meander::PathArc, pair_for_membership},
};
use serde_json::Value;

/// The length a free meander asks for, the commands' largest length; with `at_most` it adds what
/// the segment holds at the pointer's height.
const MOST_ADDED_NM: i64 = 987_300_000;

/// The meander's height follows the pointer in steps this big, 10 µm, so small pointer motion
/// does not ask the worker for a new plan.
pub(crate) const HEIGHT_STEP_NM: i64 = 10_000;

/// The place along the track that the pointer asks for follows it in steps this big, 0.1 mm.
const PLACE_STEP_NM: i64 = 100_000;

/// The height limit of a meander tuned to a group while **Max height** is `Auto`: higher than any
/// useful bump, since the `fit` layout goes no higher than the length calls for.
const FIT_LIMIT_NM: i64 = 20_000_000;

/// A pair track's partner must run beside at least this share of its length, so a short pad
/// stub of the other net next to one end does not stand in for the partner of a long track.
pub(crate) const MIN_OVERLAP_SHARE: f64 = 0.25;

/// A matching group the target is a member of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Group {
    pub(crate) id: Uuid,
    pub(crate) name: String,
}

/// The copper one click tunes.
#[derive(Clone, Debug, PartialEq)]
enum Copper {
    /// One straight track.
    Track(Track),
    /// Both tracks of a saved differential pair, side by side.
    Pair { pair: Uuid, positive: Track, negative: Track },
}

impl Copper {
    /// The tracks to highlight and to replace.
    fn tracks(&self) -> Vec<&Track> {
        match self {
            Self::Track(track) => vec![track],
            Self::Pair { positive, negative, .. } => vec![positive, negative],
        }
    }

    /// How far `at` lies to the left of the track, or of the pair's centerline, looking along the
    /// (positive) track from its start; negative to the right. Left is as the commands' `side`
    /// names it, on screen with y growing down.
    fn offset_nm(&self, at: Point) -> f64 {
        match self {
            Self::Track(track) => left_of((track.start, track.end), track.start, at),
            Self::Pair { positive, negative, .. } => {
                let along = (positive.start, positive.end);
                (left_of(along, positive.start, at) + left_of(along, negative.start, at)) / 2.
            }
        }
    }

    /// How far along the (positive) track `at` lies, as the commands' `near_nm`; see [`along_nm`].
    fn near_nm(&self, at: Point) -> i64 {
        match self {
            Self::Track(track) | Self::Pair { positive: track, .. } => along_nm((track.start, track.end), at),
        }
    }
}

/// How far `at` lies along the line from `start` to `end`, in whole [`PLACE_STEP_NM`] steps from the
/// start and never outside the line. A zero-length line gives 0.
fn along_nm((start, end): (Point, Point), at: Point) -> i64 {
    let (dx, dy) = ((end.x_nm - start.x_nm) as f64, (end.y_nm - start.y_nm) as f64);
    let length = dx.hypot(dy);
    if length == 0. {
        return 0;
    }
    let along = ((at.x_nm - start.x_nm) as f64 * dx + (at.y_nm - start.y_nm) as f64 * dy) / length;
    (along.clamp(0., length) / PLACE_STEP_NM as f64).floor() as i64 * PLACE_STEP_NM
}

/// The track or pair under the pointer and what it is tuned to, for one revision.
#[derive(Clone, Debug)]
struct Target {
    source: ViewInput,
    copper: Copper,
    /// The net's or pair's name for the label.
    name: String,
    /// The matching groups the net or pair is a member of, as `member`, in group UUID order.
    groups: Vec<Group>,
    member: Option<Member>,
}

/// The latest validated preview and the request it answers.
#[derive(Clone, Debug)]
struct Shown {
    params: Value,
    /// The new path of each tuned track.
    paths: Vec<Vec<Point>>,
    width_nm: i64,
    label: String,
}

/// Route › Tune length of one board view, never saved in files.
#[derive(Debug, Default)]
pub(crate) struct TuneTool {
    /// The tool is armed: tracks under the pointer highlight and a click adds the meander.
    pub(crate) tool: bool,
    /// The view input of this frame, captured by [`interact`] for the preview.
    source: Option<ViewInput>,
    target: Option<Target>,
    /// The tracks selected when the tool was armed, the target if they are one straight track or
    /// both tracks of a pair.
    selected: Vec<Uuid>,
    /// The tool's key asks to pick the track under the pointer.
    pub(super) pick: bool,
    /// Where that key was pressed, from the middle of the canvas, which can have moved since.
    pub(super) aimed: Option<Vec2>,
    /// The track under the pointer while there is no target, and what a click on it would pick.
    hover: Option<(ViewInput, Uuid, Result<Target, String>)>,
    /// Why the track that was last picked cannot be tuned, while the pointer is on it, or why the
    /// selection cannot, until the pointer reaches a track that can.
    off: Option<String>,
    /// Which of the target's groups sets the length; G steps it.
    choice: usize,
    /// The latest dry-run request.
    requested: Option<Value>,
    shown: Option<Shown>,
    /// Why the latest answered request was refused. It stays beside the pointer while the next one is
    /// planned, as a shown meander does.
    refused: Option<String>,
    /// The side the meander rises on, kept while the pointer is on the track itself.
    side: Option<&'static str>,
    /// A click held until the dry run of exactly this request answers.
    pending: Option<Value>,
    /// A click on the canvas this frame, which [`prepare_preview`] latches onto the request it
    /// builds at the click's position, so a pointer that moved in the same frame does not place
    /// the previous frame's meander.
    click: Option<Pos2>,
    /// A dry run was requested that the preview has not adopted yet, so the host repaints once it
    /// answers even while the pointer is still.
    awaiting: bool,
    /// The meander's edge-to-edge spacing; `Auto` leaves it to the rules.
    pub(crate) spacing: Field,
    /// The lowest a bump may be, also with the pointer closer to the track; `Auto` leaves it to the
    /// planner.
    pub(crate) min_height: Field,
    /// The highest a bump may be; `Auto` follows the pointer without a cap.
    pub(crate) max_height: Field,
    /// The distance from one bump to the next; `Auto` is as close as the spacing allows, or spread.
    pub(crate) pitch: Field,
    /// Bumps alternate on both sides instead of following the pointer's side.
    pub(crate) both_sides: bool,
    /// The display unit for the label, from the preferences.
    pub(crate) unit: Unit,
}

impl TuneTool {
    /// Arm the tool on the `selected` tracks, in `unit` for the label; without any it waits for a
    /// pick. The ribbon's choices stay.
    pub(super) fn start(&mut self, unit: Unit, selected: Vec<Uuid>) {
        self.cancel();
        self.tool = true;
        self.selected = selected;
        self.unit = unit;
        for field in [&mut self.spacing, &mut self.min_height, &mut self.max_height, &mut self.pitch] {
            (field.editing, field.edited) = (false, false);
        }
    }

    /// Drop the tool, its target and preview.
    pub(super) fn cancel(&mut self) {
        self.tool = false;
        self.drop_target();
    }

    /// Forget the target and everything previewed for it, keeping the tool armed.
    fn drop_target(&mut self) {
        self.target = None;
        self.selected.clear();
        self.pick = false;
        self.aimed = None;
        self.hover = None;
        self.off = None;
        self.choice = 0;
        self.requested = None;
        self.shown = None;
        self.refused = None;
        self.side = None;
        self.pending = None;
        self.click = None;
        self.awaiting = false;
    }

    /// Whether the armed tool waits for a dry run it has not shown yet, for the host's repaint
    /// test: the answer must be painted even when no input arrives to cause a frame.
    pub(super) fn awaiting_preview(&self) -> bool {
        self.tool && self.awaiting
    }

    /// Escape lets the target go, so another track can be picked; without a target it leaves the
    /// tool. Returns false when it was not armed.
    pub(super) fn escape(&mut self) -> bool {
        let armed = self.tool;
        if armed && self.target.is_some() {
            self.drop_target();
        } else {
            self.cancel();
        }
        armed
    }

    /// Make `picked` the target, or keep why it cannot be tuned for the label.
    fn pick(&mut self, picked: Result<Target, String>) {
        self.drop_target();
        match picked {
            Ok(target) => self.target = Some(target),
            Err(reason) => self.off = Some(reason),
        }
    }

    /// The copper the armed tool is on: its target, or while there is none what a click would pick.
    #[cfg(test)]
    pub(crate) fn tracks_for_test(&self) -> (Vec<Uuid>, Vec<Uuid>) {
        let ids = |target: &Target| target.copper.tracks().iter().map(|track| track.id).collect::<Vec<_>>();
        let hovered = self.hover.as_ref().and_then(|(_, _, target)| target.as_ref().ok());
        (self.target.as_ref().map(ids).unwrap_or_default(), hovered.map(ids).unwrap_or_default())
    }

    /// Why the picked track or pair cannot be tuned.
    #[cfg(test)]
    pub(crate) fn refusal_for_test(&self) -> Option<&str> {
        self.off.as_deref()
    }

    /// Whether a dry run was requested, so a meander is or will be previewed.
    #[cfg(test)]
    pub(crate) fn previewing_for_test(&self) -> bool {
        self.requested.is_some()
    }

    /// The published meander replaced the target's tracks; the tool stays armed for the next one.
    pub(super) fn published(&mut self) {
        if self.tool {
            self.drop_target();
        }
    }

    /// Step to the next matching group of the target, when it has more than one.
    pub(crate) fn next_group(&mut self) {
        if self.target.as_ref().is_some_and(|target| target.groups.len() > 1) && self.pending.is_none() {
            self.choice += 1;
        }
    }

    /// Hold a click on `params`, the request built at the click's position, until its dry run
    /// answers. A shown meander planned for another request is dropped, so the canvas never shows
    /// geometry other than what the click will commit while it waits.
    fn latch(&mut self, params: &Value) {
        if self.shown.as_ref().is_some_and(|shown| &shown.params != params) {
            self.shown = None;
        }
        if self.requested.as_ref() != Some(params) || self.shown.is_none() {
            self.refused = None;
        }
        self.pending = Some(params.clone());
    }

    /// Adopt the copper worker's dry-run `report` (the whole reply) answering `params` as the
    /// shown meander, with its label, and stop awaiting it. Does nothing without a target.
    fn adopt(&mut self, params: Value, report: &Value) {
        let Some(target) = &self.target else { return };
        let (command, _) = command_for(&target.copper);
        let report = &report[if command == TUNE_PAIR_LENGTH { "tune_pair_length" } else { "tune_track_length" }];
        let paths: Vec<Vec<Point>> = match &target.copper {
            Copper::Track(_) => vec![drawn_path(report)],
            Copper::Pair { .. } => {
                ["positive", "negative"].iter().map(|role| serde_json::from_value(report[*role]["points"].clone()).unwrap_or_default()).collect()
            }
        };
        let width_nm = target.copper.tracks().first().map_or(0, |track| track.width_nm);
        let group = chosen(&target.groups, self.choice).map(|group| group.name.as_str());
        let label = label(&target.name, report, group, self.unit);
        self.shown = Some(Shown { params, paths, width_nm, label });
        self.refused = None;
        self.awaiting = false;
    }

    /// Keep the copper worker's `reason` for refusing the latest request in place of the meander
    /// shown before it.
    fn refuse(&mut self, reason: &str) {
        self.shown = None;
        self.refused = Some(reason.to_owned());
        self.awaiting = false;
    }

    /// Forget the request and its answer, as where the pointer asks for no meander.
    fn withdraw(&mut self) -> bool {
        self.awaiting = false;
        self.refused = None;
        self.requested.take().is_some()
    }

    /// Whether `params` can wait for the dry run in progress to answer: they differ from the one it
    /// plans in height or place along the track only, so its answer is close to what the pointer asks for now. Replacing it
    /// instead would restart the plan on every pointer movement and answer none while it moves.
    fn waits_for_answer(&self, params: &Value) -> bool {
        let without_height = |params: &Value| {
            let mut params = params.clone();
            if let Some(fields) = params.as_object_mut() {
                fields.remove("amplitude_max_nm");
                fields.remove("near_nm");
            }
            params
        };
        self.awaiting && self.requested.as_ref().is_some_and(|planned| planned != params && without_height(planned) == without_height(params))
    }

    /// The side for a pointer `offset_nm` from a target of `width_nm` tracks: the side it is on, or
    /// within one width of the track the side it was on before, so that crossing it by a hair does
    /// not flip the meander.
    fn side_for(&mut self, offset_nm: f64, width_nm: i64) -> &'static str {
        if self.both_sides {
            return side(offset_nm, true);
        }
        let pointed = side(offset_nm, false);
        match self.side {
            Some(kept) if kept != pointed && offset_nm.abs() <= width_nm as f64 => kept,
            _ => self.side.insert(pointed),
        }
    }

    /// The group whose target sets the length, if the target is in any.
    fn group(&self) -> Option<&Group> {
        self.target.as_ref().and_then(|target| chosen(&target.groups, self.choice))
    }

    /// A changed option field needs its focus-loss pass.
    pub(super) fn has_pending_edit(&self) -> bool {
        self.tool && [&self.spacing, &self.min_height, &self.max_height, &self.pitch].iter().any(|field| field.editing && field.edited)
    }

    /// What the status bar says while the tool is armed.
    pub(crate) fn prompt(&self) -> String {
        let Some(target) = &self.target else {
            return "Tune length · Click the straight track to lengthen · Esc leave".into();
        };
        let next = if target.groups.len() > 1 { " · G next group" } else { "" };
        format!("Tune length · Point to the side of {} for the meander · Click to add it{next} · Esc another track", target.name)
    }

    /// Why a click at the pointer adds nothing, in the words the pointer label and the status bar
    /// both use ([`readable`]): why the track under the pointer cannot be tuned, or else the copper
    /// worker's `refusal`, or the last one while a newer request is planned. `None` when neither
    /// applies.
    pub(crate) fn refusal(&self, refusal: Option<&str>) -> Option<String> {
        if let Some(reason) = &self.off {
            return Some(readable(reason, self.unit));
        }
        let reason = refusal.or(self.refused.as_deref());
        let text = reason.filter(|_| self.requested.is_some() && self.target.is_some()).map(|reason| readable(reason, self.unit))?;
        // Moving out does not raise bumps that are already at the chosen height, or that find their
        // height themselves.
        Some(if self.max_height.value_nm.is_some() || self.group().is_some() {
            text.replace("move further out", "raise Max height").replace("Move further out", "Raise Max height")
        } else {
            text
        })
    }

    /// The meander to draw and whether at full strength, as [`shown_ink`] decides from whether a
    /// commit is pending and whether the latest request was refused. `None` draws none.
    fn visible(&self, committing: bool, refused: bool) -> Option<(&Shown, bool)> {
        let shown = self.shown.as_ref().filter(|_| self.target.is_some())?;
        shown_ink(&shown.params, self.requested.as_ref(), committing, refused).map(|full| (shown, full))
    }

    /// The tracks a drawn meander replaces, which the copper painter leaves out so the preview is
    /// not drawn over the straight original; empty while no meander is drawn (see [`Self::visible`]).
    pub(crate) fn replaced(&self, committing: bool, refused: bool) -> Vec<Uuid> {
        match (&self.target, self.visible(committing, refused)) {
            (Some(target), Some(_)) if self.tool => target.copper.tracks().iter().map(|track| track.id).collect(),
            _ => Vec::new(),
        }
    }
}

/// How [`paint`] draws the last validated meander, planned for `shown`: `Some(true)` at full
/// strength while it is being committed or answers the latest request, `Some(false)` dimmed while
/// a newer request is planned, and `None` (not at all) once the latest request was refused or
/// while nothing is requested, as with the pointer on the track itself. So a refusal never leaves
/// an earlier, deeper meander behind its label.
pub(crate) fn shown_ink(shown: &Value, requested: Option<&Value>, committing: bool, refused: bool) -> Option<bool> {
    if committing {
        return Some(true);
    }
    if refused {
        return None;
    }
    requested.map(|requested| requested == shown)
}

/// One of the tool's length options in the ribbon.
#[derive(Debug, Default)]
pub(crate) struct Field {
    /// The chosen length; `None` reads `Auto`.
    pub(crate) value_nm: Option<i64>,
    /// The field's text, and whether it is being edited, and changed since it took focus.
    pub(crate) text: String,
    pub(crate) editing: bool,
    pub(crate) edited: bool,
}

impl Field {
    /// Take the typed `text`: empty or `auto` (any case) is `Auto`, otherwise a positive length in
    /// `unit`. Refused text leaves the value as it was.
    pub(crate) fn select(&mut self, text: &str, unit: Unit) -> Result<(), String> {
        self.value_nm = parse_option(text, unit)?;
        Ok(())
    }

    /// The field's text while it is not edited.
    pub(crate) fn label(&self, unit: Unit) -> String {
        self.value_nm.map_or_else(|| "Auto".to_owned(), |value| units::edit_label(value, unit))
    }
}

/// The ribbon's choices a request carries.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Options {
    pub(crate) spacing_nm: Option<i64>,
    pub(crate) min_height_nm: Option<i64>,
    pub(crate) max_height_nm: Option<i64>,
    pub(crate) pitch_nm: Option<i64>,
}

/// Parse a length option: empty or `auto` is `None`, anything else a positive length in `unit`.
pub(crate) fn parse_option(text: &str, unit: Unit) -> Result<Option<i64>, String> {
    let text = text.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    let length = units::parse_length(text, unit).map_err(|error| error.to_string())?;
    if length <= 0 {
        return Err("Enter a length above zero, or Auto.".into());
    }
    Ok(Some(length))
}

/// The group at `choice`, wrapping around; `None` without groups.
pub(crate) fn chosen(groups: &[Group], choice: usize) -> Option<&Group> {
    (!groups.is_empty()).then(|| &groups[choice % groups.len()])
}

/// How far `at` lies to the left of the line through `origin` that runs along `start` to `end`,
/// in nanometres, negative to the right. Left is as seen looking from `start` to `end` on screen
/// with y growing down, as the meander planner's `side` names it. A zero-length direction gives 0.
pub(crate) fn left_of((start, end): (Point, Point), origin: Point, at: Point) -> f64 {
    let (dx, dy) = ((end.x_nm - start.x_nm) as f64, (end.y_nm - start.y_nm) as f64);
    let length = dx.hypot(dy);
    if length == 0. {
        return 0.;
    }
    // The planner's left normal of direction (ux, uy) is (uy, -ux).
    ((at.x_nm - origin.x_nm) as f64 * dy - (at.y_nm - origin.y_nm) as f64 * dx) / length
}

/// The meander height for a pointer `offset_nm` from the track: its distance rounded down to
/// [`HEIGHT_STEP_NM`]. `None` closer than one step.
pub(crate) fn height_nm(offset_nm: f64) -> Option<i64> {
    let steps = (offset_nm.abs() / HEIGHT_STEP_NM as f64).floor() as i64;
    (steps > 0).then_some(steps * HEIGHT_STEP_NM)
}

/// The commands' `side` for a pointer `offset_nm` from the track: `both` when chosen, otherwise
/// the side the pointer is on.
pub(crate) fn side(offset_nm: f64, both: bool) -> &'static str {
    if both {
        "both"
    } else if offset_nm > 0. {
        "left"
    } else {
        "right"
    }
}

/// The track of `candidates` that runs beside `track`, which plays `role` in its pair, as the
/// other half of the pair: one that `pcb.tune_pair_length` accepts as a coupled run with `track`
/// ([`coupled_gap_nm`], with the positive track as its reference: same layer and width, parallel,
/// not touching and within the widest coupled gap), beside at least [`MIN_OVERLAP_SHARE`] of
/// `track`'s length, and with the smallest gap. Candidates the command would refuse are left out
/// before the nearest is chosen, so a nearer one that is not quite parallel, or touches, cannot
/// hide one that qualifies. `None` when none qualifies, so the track is tuned by itself.
pub(crate) fn partner_track<'a>(track: &Track, role: PairRole, candidates: impl IntoIterator<Item = &'a Track>) -> Option<&'a Track> {
    let (dx, dy) = ((track.end.x_nm - track.start.x_nm) as f64, (track.end.y_nm - track.start.y_nm) as f64);
    let length = dx.hypot(dy);
    if length == 0. {
        return None;
    }
    let (ux, uy) = (dx / length, dy / length);
    let along = |p: Point| (p.x_nm - track.start.x_nm) as f64 * ux + (p.y_nm - track.start.y_nm) as f64 * uy;
    candidates
        .into_iter()
        .filter(|other| other.id != track.id)
        .filter_map(|other| {
            let gap = match role {
                PairRole::Positive => coupled_gap_nm(track, other),
                PairRole::Negative => coupled_gap_nm(other, track),
            }?;
            let (a, b) = (along(other.start), along(other.end));
            let overlap = a.max(b).min(length) - a.min(b).max(0.);
            (overlap > 0. && overlap >= MIN_OVERLAP_SHARE * length).then_some((gap, other))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, other)| other)
}

/// The groups among `inspected` (as `BoardView::inspect_matching_groups` lists them) that hold
/// `member`, in the listed order.
pub(crate) fn groups_of(inspected: &[Value], member: Member) -> Vec<Group> {
    let wanted = json!(member);
    inspected
        .iter()
        .filter(|group| group["members"].as_array().is_some_and(|members| members.contains(&wanted)))
        .filter_map(|group| {
            Some(Group { id: Uuid::parse_str(group["id"].as_str()?).ok()?, name: group["name"].as_str().unwrap_or_default().to_owned() })
        })
        .collect()
}

/// Resolve the track under the pointer into a target: its net or pair, the pair's other track
/// and the groups it is in. A pair track with no partner track close beside it ([`partner_track`])
/// is tuned by itself, as its net, since meandering one side alone is how skew within a pair is
/// matched. Refuses a locked track and a pair that awaits review, with a reason for the pointer
/// label.
fn resolve(view: BoardView<'_>, connectivity: Option<&Connectivity>, track: &Track, source: ViewInput) -> Result<Target, String> {
    if track.locked {
        return Err("This track is locked. Unlock it to tune it.".into());
    }
    let identity = connectivity.and_then(|connectivity| connectivity.copper_identity(&track.id));
    let name = connectivity.and_then(|connectivity| connectivity.nets.get(&track.id).cloned()).unwrap_or_else(|| "Track".into());
    let Some((net, membership)) = identity else {
        return Ok(Target { source, copper: Copper::Track(track.clone()), name, groups: Vec::new(), member: None });
    };
    let inspected = view.inspect_matching_groups();
    if let Some((pair, role)) = pair_for_membership(view, membership)? {
        let other = pair.partner(role);
        let candidates = view.tracks().iter().filter(|candidate| connectivity.and_then(|c| c.copper_membership(&candidate.id)) == Some(other));
        if let Some(partner) = partner_track(track, role, candidates) {
            return pair_target(source, track, partner, role, &pair.name, pair.id, &inspected);
        }
    }
    let member = Member::Net { net };
    Ok(Target { source, copper: Copper::Track(track.clone()), name, groups: groups_of(&inspected, member), member: Some(member) })
}

/// The target for the pair `pair` (named `name`) of which `track` plays `role`, with `partner`
/// the other net's track beside it. Refuses when either track is locked.
fn pair_target(
    source: ViewInput,
    track: &Track,
    partner: &Track,
    role: PairRole,
    name: &str,
    pair: Uuid,
    inspected: &[Value],
) -> Result<Target, String> {
    let (positive, negative) = if role == PairRole::Positive { (track, partner) } else { (partner, track) };
    if positive.locked || negative.locked {
        return Err("A track of this pair is locked. Unlock it to tune the pair.".into());
    }
    let member = Member::Pair { pair };
    Ok(Target {
        source,
        copper: Copper::Pair { pair, positive: positive.clone(), negative: negative.clone() },
        name: name.to_owned(),
        groups: groups_of(inspected, member),
        member: Some(member),
    })
}

/// The dry-run (or, with `dry_run` false, committing) request for `target` with the pointer
/// `offset_nm` from it, on `side`, with the `options` chosen in the ribbon. With a `group` the length
/// is the group's target and the command finds a height within the options' limits that fits
/// (`layout: "fit"`) at `near_nm` along the track, or as close to it as there is room. Without one, the pointer's distance is the
/// height, within the same limits, and the meander adds as much as the segment holds at it: `None`
/// while the pointer is closer than one height step and no smallest height is chosen.
pub(crate) fn request(
    target_copper: &Value,
    member: Option<&Value>,
    (offset_nm, side, near_nm): (f64, &str, i64),
    options: Options,
    group: Option<Uuid>,
    (board, revision): (Uuid, u64),
    dry_run: bool,
) -> Option<Value> {
    let limit = options.max_height_nm.unwrap_or(i64::MAX);
    let height = if group.is_some() && member.is_some() {
        options.max_height_nm.unwrap_or(FIT_LIMIT_NM.max(options.min_height_nm.unwrap_or(0)))
    } else {
        // With a smallest height of its own, a pointer on the track asks for that one.
        height_nm(offset_nm).or(options.min_height_nm)?.max(options.min_height_nm.unwrap_or(0)).min(limit)
    };
    let mut params = target_copper.clone();
    params["board"] = json!(board);
    params["expected_revision"] = json!(revision);
    params["amplitude_max_nm"] = json!(height);
    params["side"] = json!(side);
    if let Some(spacing) = options.spacing_nm {
        params["spacing_nm"] = json!(spacing);
    }
    if let Some(least) = options.min_height_nm {
        params["amplitude_min_nm"] = json!(least);
    }
    if let Some(pitch) = options.pitch_nm {
        params["bump_pitch_nm"] = json!(pitch);
    }
    match (group, member) {
        (Some(group), Some(member)) => {
            params["group"] = json!(group);
            params["member"] = member.clone();
            params["layout"] = json!("fit");
            params["near_nm"] = json!(near_nm);
        }
        _ => {
            params["add_length_nm"] = json!(MOST_ADDED_NM);
            params["at_most"] = json!(true);
        }
    }
    if dry_run {
        params["dry_run"] = json!(true);
    }
    Some(params)
}

/// The path of a tune `report` as the canvas draws it: its points, with each half circle in short
/// chords. An arc that does not resolve is drawn as its chord.
fn drawn_path(report: &Value) -> Vec<Point> {
    let points: Vec<Point> = serde_json::from_value(report["points"].clone()).unwrap_or_default();
    let arcs: Vec<PathArc> = serde_json::from_value(report["arcs"].clone()).unwrap_or_default();
    let mut path = Vec::with_capacity(points.len());
    path.extend(points.first());
    for (segment, pair) in points.windows(2).enumerate() {
        let arc = arcs.iter().find(|arc| arc.segment == segment);
        if let Some(arc) = arc.and_then(|arc| ArcGeometry::from_stroke(arc.center, pair[0], pair[1], arc.direction, MIN_WIDTH_NM).ok()) {
            path.extend(super::rounded::arc_points(&arc));
        }
        path.push(pair[1]);
    }
    path.dedup();
    path
}

/// The command and the copper part of its parameters for `copper`. A single track gets half-circle
/// bumps; a pair's tracks keep 45-degree corners.
fn command_for(copper: &Copper) -> (&'static str, Value) {
    match copper {
        Copper::Track(track) => (TUNE_TRACK_LENGTH, json!({"track": track.id, "corners": "round"})),
        Copper::Pair { pair, positive, negative } => {
            (TUNE_PAIR_LENGTH, json!({"pair": pair, "positive_track": positive.id, "negative_track": negative.id}))
        }
    }
}

/// A length with a fixed number of decimals for the label, so it does not jump as the pointer
/// moves: two in millimetres, one in mils.
fn fixed(nm: i64, unit: Unit) -> String {
    let decimals = if unit == Unit::Mm { 2 } else { 1 };
    format!("{:.*}", decimals, nm as f64 / unit.nm_per_unit() as f64)
}

/// The pointer label for a tune `report` of `name`: with a group target, the length before and
/// after and what is left to the target (`over` once past it); otherwise the length added. A last
/// line gives the bumps' height and, with several, the pitch.
pub(crate) fn label(name: &str, report: &Value, group: Option<&str>, unit: Unit) -> String {
    let symbol = unit.symbol();
    let length = &report["length"];
    let height = report["amplitude_nm"]["max"].as_i64().map(|height| format!("\nheight {}", fixed(height, unit)));
    let pitch = report["bump_pitch_nm"].as_i64().map(|pitch| format!(", pitch {}", fixed(pitch, unit)));
    let shape = height.map(|height| format!("{height}{} {symbol}", pitch.unwrap_or_default())).unwrap_or_default();
    let lengths = match (length["before_nm"].as_i64(), length["after_nm"].as_i64(), length["target_nm"].as_i64(), group) {
        (Some(before), Some(after), Some(target), Some(group)) => {
            let left = target - after;
            let (amount, word) = if left >= 0 { (left, "left") } else { (-left, "over") };
            format!("{name} {} → {} {symbol}\ngroup {group} {} {symbol} {word}", fixed(before, unit), fixed(after, unit), fixed(amount, unit))
        }
        _ => format!("{name} +{} {symbol}", fixed(report["added_nm"].as_i64().unwrap_or_default(), unit)),
    };
    lengths + &shape
}

/// `nm` in `unit` with the label's fixed decimals ([`fixed`]) and the unit's symbol.
fn length(nm: i64, unit: Unit) -> String {
    format!("{} {}", fixed(nm, unit), unit.symbol())
}

/// Engine parameter names a refusal can mention, in the words the pointer label uses.
const PARAMETER_WORDS: [(&str, &str); 7] = [
    ("amplitude_max_nm", "the meander height"),
    ("amplitude_min_nm", "the smallest bump height"),
    ("bump_pitch_nm", "the pitch"),
    ("spacing_nm", "the spacing"),
    ("add_length_nm", "the length to add"),
    ("target_length_nm", "the target length"),
    ("chamfer_nm", "the corner cut"),
];

/// Words that join the figures of one list sharing a trailing unit, as in `1500000 to 1600000 nm`.
const LIST_JOINS: [&str; 4] = ["to", "and", "or", "-"];

/// A command refusal as the pointer label and the status bar show it. Refusals the tool can
/// explain better are reworded with what to do about them ([`advice`]); any other keeps its first
/// part, before advice for MCP clients after a semicolon, with parameter names in words
/// ([`PARAMETER_WORDS`], other `…_nm` names spelled out), amplitudes called heights, and
/// nanometre figures in `unit` ([`lengths`]).
pub(crate) fn readable(reason: &str, unit: Unit) -> String {
    let text = advice(reason, unit).unwrap_or_else(|| {
        let first = reason.split("; ").next().unwrap_or(reason);
        let named = PARAMETER_WORDS.iter().fold(first.to_owned(), |text, &(name, words)| text.replace(name, words));
        let spelled: Vec<String> = named.split(' ').map(spelled_out).collect();
        lengths(&spelled.join(" ").replace("amplitudes", "heights").replace("amplitude", "height"), unit)
    });
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// A `snake_case` length parameter name in `word` (as `from_nm,`) spelled as words without its
/// `_nm` unit suffix (`from,`); any other word, such as a net name, unchanged.
fn spelled_out(word: &str) -> String {
    let name = word.trim_end_matches(|c: char| c.is_ascii_punctuation());
    let is_name = name.ends_with("_nm") && name.chars().all(|c| c.is_ascii_lowercase() || c == '_') && !name.starts_with('_');
    if !is_name {
        return word.to_owned();
    }
    format!("{}{}", name.trim_end_matches("_nm").replace('_', " "), &word[name.len()..])
}

/// A whole-nanometre figure in `word`, as `(50000` or `1500000,`: its opening bracket, value and
/// trailing comma. `None` for any other word.
fn figure(word: &str) -> Option<(&str, i64, &str)> {
    let (open, rest) = word.strip_prefix('(').map_or(("", word), |rest| ("(", rest));
    let (digits, trail) = rest.strip_suffix(',').map_or((rest, ""), |digits| (digits, ","));
    Some((open, digits.parse().ok()?, trail))
}

/// `text` with every nanometre figure in `unit`: a figure followed by `nm`, and each figure of a
/// list that shares one trailing `nm` (`1500000 to 1600000 nm`, `1, 2 and 3 nm`), the unit's
/// symbol written once after the last. Punctuation after `nm` stays.
fn lengths(text: &str, unit: Unit) -> String {
    let words: Vec<&str> = text.split(' ').collect();
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut index = 0;
    while index < words.len() {
        if figure(words[index]).is_some() {
            // The list runs over figures and the words joining them, ending at its last figure.
            let (mut last, mut next) = (index, index + 1);
            while let Some(word) = words.get(next) {
                if figure(word).is_some() {
                    last = next;
                } else if !LIST_JOINS.contains(word) {
                    break;
                }
                next += 1;
            }
            let unit_word =
                words.get(last + 1).and_then(|word| word.strip_prefix("nm")).filter(|rest| rest.chars().all(|c| c.is_ascii_punctuation()));
            if let Some(rest) = unit_word {
                for (at, word) in words.iter().enumerate().take(last + 1).skip(index) {
                    out.push(match figure(word) {
                        Some((open, nm, _)) if at == last => format!("{open}{}{rest}", length(nm, unit)),
                        Some((open, nm, trail)) => format!("{open}{}{trail}", fixed(nm, unit)),
                        None => (*word).to_owned(),
                    });
                }
                index = last + 2;
                continue;
            }
        }
        out.push(words[index].to_owned());
        index += 1;
    }
    out.join(" ")
}

/// Designer-facing wording, with what to do at the pointer, for the planner refusals the tool
/// meets most: a pointer too close to the track for the smallest bump, a length that falls
/// between two bump counts, and more length than the stretch holds at the pointer's height.
/// `None` for any other reason.
fn advice(reason: &str, unit: Unit) -> Option<String> {
    let nm = |text: &str| text.strip_suffix(" nm").unwrap_or(text).parse::<i64>().ok().map(|nm| length(nm, unit));
    if let Some((_, rest)) = reason.split_once(" nm long; one bump needs at least ")
        && let Some((least, rest)) = rest.split_once(" nm")
    {
        // Rounded down to what the field shows, so that the shown spacing fits too.
        let step = if unit == Unit::Mil { 2_540 } else { 10_000 };
        let spacing = rest.split_once("; spacing_nm ").and_then(|(_, tail)| tail.split_once(" nm")).and_then(|(nm, _)| nm.parse::<i64>().ok());
        if let Some(spacing) = spacing.map(|nm| nm / step * step).filter(|nm| *nm > 0) {
            return Some(format!(
                "One bump needs {} of straight track: set Spacing to {} or less, or tune a longer track",
                nm(least)?,
                length(spacing, unit)
            ));
        }
        return Some(format!("One bump needs {} of straight track: lower the spacing or tune a longer track", nm(least)?));
    }
    if let Some(rest) = reason.strip_prefix("amplitude_max_nm ")
        && let Some((_, least)) = rest.split_once(" is below the minimum amplitude ")
    {
        return Some(format!("Move further out: a bump needs at least {} of height", nm(least)?));
    }
    if let Some((head, tail)) = reason.split_once(" falls between ") {
        let add = nm(head.rsplit(' ').nth(1).unwrap_or(head))?;
        let (fewer, more) = tail.split_once(" bumps")?.0.split_once(" and ")?;
        let (fewer, more) = (fewer.parse::<u32>().ok()?, more.parse::<u32>().ok()?);
        return Some(format!("{add} to add falls between {fewer} and {more} bumps: move further out for {fewer}, or lower the spacing for {more}"));
    }
    let (subject, rest) = reason.split_once(" holds at most ")?;
    let (bumps, rest) = rest.split_once(" bumps, which add at most ")?;
    let (most, rest) = rest.split_once(" at amplitude_max_nm ")?;
    let needed = rest.split_once("; ")?.1.split_once(" is needed")?.0;
    let noun = if bumps == "1" { "bump" } else { "bumps" };
    Some(format!(
        "{subject} holds {bumps} {noun}, {} at this height; {} is needed: move further out or tune a longer stretch",
        nm(most)?,
        nm(needed)?
    ))
}

/// The tune context menu's actions.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TuneAction {
    NextGroup,
    Cancel,
}

/// Present the tune tool's commands in the shared canvas menu: the next matching group (G),
/// enabled while the target is in several, and Cancel (Esc).
fn tune_menu(ui: &mut Ui, groups: usize) -> Option<TuneAction> {
    if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        ui.close();
        return Some(TuneAction::Cancel);
    }
    if MenuItem::new("Next matching group").tool_icon(ToolIcon::Tune).shortcut("G").enabled(groups > 1).show(ui) {
        return Some(TuneAction::NextGroup);
    }
    menu::separator(ui);
    MenuItem::new("Cancel").icon(MenuIcon::Close).shortcut("Esc").show(ui).then_some(TuneAction::Cancel)
}

/// Tune-tool input on the active copper layer. A click adds the meander at its position: the
/// preview builds that request later in the frame ([`prepare_preview`]), the click waits for the
/// dry run of exactly that request and then submits the same command with its
/// `expected_revision`, or does nothing when that dry run is refused. The canvas menu's Next
/// matching group steps the group as G does, and its Cancel leaves the tool. A changed revision, view or active layer drops the target
/// without editing ([`stale`]); a pending commit owns input until it is published or refused.
#[allow(clippy::too_many_arguments)]
pub(super) fn interact(
    ui: &mut Ui,
    response: &Response,
    view: BoardView<'_>,
    state: &mut State,
    active: Option<&str>,
    hidden: &BTreeSet<String>,
    source: Option<ViewInput>,
    (enabled, popup_suspended): (bool, bool),
) -> Interaction {
    let mut out = Interaction { consumed: true, ..Interaction::default() };
    if !can_route(view, active, hidden) {
        state.cancel();
        out.consumed = false;
        return out;
    }
    if (!enabled || source.is_none()) && response.context_menu_opened() {
        egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(response));
    }
    let tune = &mut state.tune;
    // A click not latched by the previous frame's preview is not carried into this one.
    tune.click = None;
    tune.source = source.filter(|_| enabled || popup_suspended);
    if tune.target.as_ref().is_some_and(|target| stale(target, tune.source, active)) && !state.preparation.committing() {
        state.preparation.cancel();
        state.tune.drop_target();
    }
    if state.preparation.committing() {
        if crate::board_canvas::secondary_pressed_here(response) {
            state.escape();
        }
        return out;
    }
    let Some(source) = source.filter(|_| enabled) else { return out };
    let menu_open = response.context_menu_opened();
    let groups = state.tune.target.as_ref().map_or(0, |target| target.groups.len());
    let action =
        menu::named_context(response, format!("canvas_menu:{}:route_tune", source.view().0), |ui| tune_menu(ui, groups)).and_then(|menu| menu.inner);
    match action {
        Some(TuneAction::Cancel) => {
            state.escape();
            return out;
        }
        Some(TuneAction::NextGroup) => {
            state.tune.next_group();
            return out;
        }
        None if menu_open || response.secondary_clicked() => return out,
        None => {}
    }
    if state.tune.pending.is_some() {
        settle_click(state, &mut out);
        if state.tune.pending.is_some() {
            ui.ctx().request_repaint();
        }
        return out;
    }
    // The second click of a double-click is not meant for the meander the first one's pick previews.
    if response.clicked() && !response.double_clicked() {
        // Without a target the click picks the track there. Otherwise the preview builds the request
        // at the click's position later this frame and latches it; the next frame settles it.
        state.tune.click = crate::canvas_camera::pointer_release(response, PointerButton::Primary).or_else(|| response.interact_pointer_pos());
        ui.ctx().request_repaint();
    }
    out
}

/// Whether `target` no longer applies: it was picked for another view input than `source` (a
/// changed revision or view), or its copper is not on the `active` layer any more, so a click
/// could tune copper on a layer that is not being routed.
fn stale(target: &Target, source: Option<ViewInput>, active: Option<&str>) -> bool {
    let layer = target.copper.tracks().first().map(|track| track.layer);
    Some(target.source) != source || layer.is_none_or(|layer| active.and_then(|active| Uuid::parse_str(active).ok()) != Some(layer))
}

/// Submit the pending click's meander once the copper worker's dry run of exactly that request has
/// passed; drop the click when it was refused, as a refused preview means nothing is placed.
fn settle_click(state: &mut State, out: &mut Interaction) {
    let tune = &mut state.tune;
    let answered = tune.pending.is_some() && tune.requested == tune.pending;
    if !answered || tune.target.is_none() || state.preparation.refusal().is_some() {
        tune.pending = None;
        return;
    }
    let Some(report) = state.preparation.ready_report() else { return };
    let Some(mut params) = tune.pending.take() else { return };
    // Show the meander being committed, which the latch may have cleared while it waited.
    tune.adopt(params.clone(), report);
    let Some(target) = tune.target.as_ref() else { return };
    if let Some(params) = params.as_object_mut() {
        params.remove("dry_run");
    }
    let (command, _) = command_for(&target.copper);
    out.command = Some(Command::new(target.source, command, params));
}

/// The target the tracks `selected` before the tool started make: one straight track on `layer`, or
/// the two side-by-side tracks of a pair ([`selected_pair`]). `None` for any other selection, such as
/// a whole net, which does not say which segment to tune. A refusal is the reason why the selected
/// track or pair cannot be tuned.
fn preselected(
    view: BoardView<'_>,
    connectivity: Option<&Connectivity>,
    selected: &[Uuid],
    layer: Uuid,
    source: ViewInput,
) -> Option<Result<Target, String>> {
    let straight = |id: &Uuid| view.tracks().iter().find(|track| track.id == *id && track.layer == layer && track.start != track.end);
    match selected {
        // A pair's track selected alone stands for the pair.
        [only] => Some(resolve(view, connectivity, straight(only)?, source)),
        [first, second] => selected_pair(view, connectivity?, [straight(first)?, straight(second)?], source),
        _ => None,
    }
}

/// The pair target of two selected `tracks`: they are on the two nets of one saved pair and run side
/// by side ([`partner_track`], from either track). Other tracks of the pair do not matter, even ones
/// that are closer. `None` when the two are not such a pair; a refusal when one of them is locked.
fn selected_pair(view: BoardView<'_>, connectivity: &Connectivity, tracks: [&Track; 2], source: ViewInput) -> Option<Result<Target, String>> {
    let [first, second] = tracks;
    let (pair, role) = pair_for_membership(view, connectivity.copper_membership(&first.id)?).ok()??;
    if connectivity.copper_membership(&second.id)? != pair.partner(role) {
        return None;
    }
    let other = match role {
        PairRole::Positive => PairRole::Negative,
        PairRole::Negative => PairRole::Positive,
    };
    partner_track(first, role, [second]).or_else(|| partner_track(second, other, [first]))?;
    Some(pair_target(source, first, second, role, &pair.name, pair.id, &view.inspect_matching_groups()))
}

/// While the tool has no target: take the selection it was started with, outline the track under the
/// pointer, and pick that one when `pick` (a click, or the tool's key). A reason why a track cannot
/// be tuned stays while the pointer is on that track; one for the selection stays until the pointer
/// reaches a track that can be tuned.
fn find_target(
    (pointer, pick): (Option<Pos2>, bool),
    (camera, rect): (&Camera, egui::Rect),
    view: BoardView<'_>,
    tune: &mut TuneTool,
    (layer, source): (Uuid, ViewInput),
    connectivity: Option<&Connectivity>,
) {
    let selected = std::mem::take(&mut tune.selected);
    if let Some(picked) = preselected(view, connectivity, &selected, layer, source) {
        tune.pick(picked);
        return;
    }
    let hovered = pointer.and_then(|pointer| {
        let at = camera.unsnapped(pointer, rect);
        let distance = |track: &Track| segment_distance_nm(at, track.start, track.end);
        view.tracks()
            .iter()
            .filter(|track| track.layer == layer && track.start != track.end && hit(pointer, camera, rect, track))
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
    });
    let Some(track) = hovered else {
        // The reason for a refused selection stays until the pointer reaches a track.
        if tune.hover.take().is_some() {
            tune.off = None;
        }
        return;
    };
    if tune.hover.as_ref().is_none_or(|(seen, id, _)| (*seen, *id) != (source, track.id)) {
        let picked = resolve(view, connectivity, track, source);
        // Reaching a track that is refused too keeps the reason for the selection.
        let keep = tune.hover.is_none() && picked.is_err();
        tune.off = tune.off.take().filter(|_| keep);
        tune.hover = Some((source, track.id, picked));
    }
    if pick && let Some((_, _, picked)) = tune.hover.clone() {
        let hover = tune.hover.clone();
        tune.pick(picked);
        if tune.target.is_none() {
            // Kept, so the reason stays until the pointer leaves the track.
            tune.hover = hover;
        }
    }
}

/// Find the target while there is none ([`find_target`]) and request the dry run for the pointer's height and side on
/// the view's copper worker, adopting the preview once it answers the latest request. A click
/// that picks the target places nothing. Any other click
/// this frame (set by [`interact`]) is latched onto the request built here, at the click's
/// position, and is dropped when there is none (the pointer on the track itself, or outside the
/// canvas). A pointer outside the canvas keeps the last request; nothing new is requested while a
/// click waits or a commit is pending. `connectivity` names the nets of tracks; without it a track
/// is tuned by itself, without a pair or groups.
pub(super) fn prepare_preview(
    response: &Response,
    camera: &Camera,
    view: BoardView<'_>,
    state: &mut State,
    active: Option<&str>,
    connectivity: Option<&Connectivity>,
) {
    let rect = response.rect;
    // The place of the release counts, also when the pointer moved on in the same frame.
    let clicked = state.tune.click.take();
    let mut click = clicked.is_some();
    let pick = std::mem::take(&mut state.tune.pick);
    let aimed = state.tune.aimed.take().map(|aimed| rect.center() + aimed);
    if state.preparation.committing() || state.tune.pending.is_some() {
        return;
    }
    let (Some(source), Some(layer)) = (state.tune.source, active.and_then(|layer| Uuid::parse_str(layer).ok())) else { return };
    let pointer = clicked.or_else(|| menu_anchor(response)).or_else(|| response.hover_pos()).filter(|point| rect.contains(*point));
    let tune = &mut state.tune;
    if tune.target.is_none() {
        find_target((aimed.or(pointer), pick || click), (camera, rect), view, tune, (layer, source), connectivity);
        click = false;
    }
    if tune.target.is_none() {
        if tune.withdraw() {
            state.preparation.cancel();
        }
        return;
    }
    // Take the answer to the request in progress before the pointer asks for another.
    if tune.awaiting
        && let Some(params) = tune.requested.clone()
    {
        if let Some(reason) = state.preparation.refusal() {
            tune.refuse(reason);
        } else if let Some(report) = state.preparation.ready_report() {
            tune.adopt(params, report);
        }
    }
    let Some(pointer) = pointer else { return };
    let at = camera.unsnapped(pointer, rect);
    let Some((offset, near, width_nm)) = tune
        .target
        .as_ref()
        .map(|target| (target.copper.offset_nm(at), target.copper.near_nm(at), target.copper.tracks().first().map_or(0, |track| track.width_nm)))
    else {
        return;
    };
    let side = tune.side_for(offset, width_nm);
    let Some(target) = &tune.target else { return };
    let (command, copper) = command_for(&target.copper);
    let member = target.member.map(|member| json!(member));
    let group = tune.group().map(|group| group.id);
    let options = Options {
        spacing_nm: tune.spacing.value_nm,
        min_height_nm: tune.min_height.value_nm,
        max_height_nm: tune.max_height.value_nm,
        pitch_nm: tune.pitch.value_nm,
    };
    let Some(params) = request(&copper, member.as_ref(), (offset, side, near), options, group, (view.target.board, target.source.revision), true)
    else {
        if tune.withdraw() {
            state.preparation.cancel();
        }
        return;
    };
    if !click && state.preparation.planning() && tune.waits_for_answer(&params) {
        return;
    }
    let edit = Command::new(target.source, command, params.clone());
    if state.preparation.request(edit, active.map(str::to_owned), (state.width_nm, state.via_diameter_nm, state.via_drill_nm), false).is_err() {
        return;
    }
    let tune = &mut state.tune;
    tune.requested = Some(params.clone());
    tune.awaiting = true;
    if click {
        // Committed by `settle_click` once the dry run of exactly this request passes.
        tune.latch(&params);
    }
    if let Some(report) = state.preparation.ready_report() {
        tune.adopt(params, report);
    }
}

/// Paint the tool: without a target the tracks a click would pick, outlined and named; with one, its tracks highlighted, the meander [`TuneTool::visible`] allows
/// (dimmed while a newer request is planned; none after a refusal, so no earlier meander stays
/// behind the refusal) with the highlight along it in place of the straight tracks it replaces,
/// and the label beside the pointer, in the refusal colour with [`TuneTool::refusal`] when the
/// meander does not fit there.
pub(super) fn paint(painter: &egui::Painter, response: &Response, camera: &Camera, view: BoardView<'_>, state: &State, appearance: &Appearance) {
    let rect = response.rect;
    let pointer = menu_anchor(response).or_else(|| response.hover_pos()).filter(|point| rect.contains(*point));
    let tune = &state.tune;
    let selection = pcbcraft_chrome::canvas_scheme::active().selection;
    let refused = state.preparation.refusal().is_some();
    if let Some(target) = &tune.target {
        let width = target.copper.tracks().first().map_or(0, |track| track.width_nm);
        match tune.visible(state.preparation.committing_params().is_some(), refused) {
            Some((shown, full)) => {
                let dimmed = pcbcraft_chrome::board::deferred_preview_painter(painter);
                let p = if full { painter } else { &dimmed };
                let layer = target.copper.tracks().first().map(|track| track.layer.to_string()).unwrap_or_default();
                let color = layer_color(view, appearance, &layer);
                let paths: Vec<Vec<Pos2>> = shown.paths.iter().map(|path| path.iter().map(|point| camera.screen(*point, rect)).collect()).collect();
                // Every highlight goes under every path, so a pair's second halo cannot cover the first path.
                for points in &paths {
                    pcbcraft_chrome::board::selection_halo(painter, points.clone(), false, width_px(camera, rect, width), selection);
                }
                for points in paths {
                    pcbcraft_chrome::board::routing_path(p, points, width_px(camera, rect, shown.width_nm), None, color);
                }
            }
            None => {
                for track in target.copper.tracks() {
                    let ends = vec![camera.screen(track.start, rect), camera.screen(track.end, rect)];
                    pcbcraft_chrome::board::selection_halo(painter, ends, false, width_px(camera, rect, track.width_nm), selection);
                }
            }
        }
    }
    let hovered = tune.hover.as_ref().filter(|_| tune.target.is_none()).and_then(|(_, _, target)| target.as_ref().ok());
    if let Some(target) = hovered {
        for track in target.copper.tracks() {
            let ends = vec![camera.screen(track.start, rect), camera.screen(track.end, rect)];
            pcbcraft_chrome::board::selection_halo(painter, ends, false, width_px(camera, rect, track.width_nm), selection);
        }
    }
    let Some(pointer) = pointer else { return };
    if let Some(target) = hovered.filter(|_| tune.off.is_none()) {
        label_at(painter, pointer, &format!("{} · click to tune", target.name));
    } else if let Some(reason) = tune.refusal(state.preparation.refusal()) {
        refusal_at(painter, pointer, &reason);
    } else if let Some(shown) = tune.shown.as_ref().filter(|_| tune.requested.is_some()) {
        // The last validated label stays while a newer request is planned, as its meander does.
        label_at(painter, pointer, &shown.label);
    } else if let Some(target) = &tune.target {
        if tune.pending.is_some() {
            // A click waits for its own dry run; the earlier meander was dropped (see `latch`).
            label_at(painter, pointer, &target.name);
        } else {
            // On the track itself there is no height yet.
            label_at(painter, pointer, &format!("{} · move to one side", target.name));
        }
    }
}

#[cfg(test)]
mod tests;
