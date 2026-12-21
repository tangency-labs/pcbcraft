//! Route › Tune length, the canvas half of `pcb.tune_track_length` and `pcb.tune_pair_length`
//! (#85). The tool owns only view-local state: the track or pair under the pointer, the
//! matching group chosen for it and the last preview. As for [`pair`](super::pair), every preview
//! is the shared command run as a `dry_run` on the view's copper worker, and a click submits the
//! same command with `expected_revision`, so the canvas and MCP clients place the same meander in
//! one undo step.
//!
//! **Target.** A straight, unlocked track on the active layer highlights under the pointer and
//! stays the target while the pointer moves away from it, until the pointer is over another
//! track. A track of a saved differential pair takes the pair's other track with it: the parallel
//! track of the other net beside it on the same layer, both highlighted and tuned together.
//!
//! **Height and side.** The pointer's distance from the track (from the pair's centerline) is the
//! meander's `amplitude_max_nm`, in steps of [`HEIGHT_STEP_NM`], and the side of the track it is on
//! is the meander's `side`, unless the ribbon's Bumps choice puts them on both sides.
//!
//! **Length.** When the net or pair is a member of a matching group, the group's target sets the
//! length to add and the meander is packed, so its bumps are as high as the pointer allows up to
//! what the target needs; G switches between several groups. Otherwise the meander fills the
//! segment with bumps of the pointer's height (`add_length_nm` with `at_most`).
use super::radius_step::{label_at, refusal_at};
use super::*;
use crate::board_appearance::Connectivity;
use pcbcraft_chrome::units::Unit;
use pcbcraft_engine::board::{
    matching_groups::Member,
    track::{PairRole, TUNE_PAIR_LENGTH, TUNE_TRACK_LENGTH, pair_for_membership},
};
use serde_json::Value;

/// The length a free meander asks for, the commands' largest length; with `at_most` it adds what
/// the segment holds at the pointer's height.
const MOST_ADDED_NM: i64 = 987_300_000;

/// The meander's height follows the pointer in steps this big, 10 µm, so small pointer motion
/// does not ask the worker for a new plan.
pub(crate) const HEIGHT_STEP_NM: i64 = 10_000;

/// Two tracks count as parallel when the sine of the angle between them is at most this.
const PARALLEL_SINE: f64 = 1e-3;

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
    /// Why the track under the pointer cannot be tuned.
    off: Option<String>,
    /// Which of the target's groups sets the length; G steps it.
    choice: usize,
    /// The latest dry-run request.
    requested: Option<Value>,
    shown: Option<Shown>,
    /// A click held until the dry run of exactly this request answers.
    pending: Option<Value>,
    /// The meander's edge-to-edge spacing; `None` leaves it to the rules.
    pub(crate) spacing_nm: Option<i64>,
    /// Bumps alternate on both sides instead of following the pointer's side.
    pub(crate) both_sides: bool,
    /// The spacing field's text and whether it is being edited, and changed since it took focus.
    pub(crate) text: String,
    pub(crate) editing: bool,
    pub(crate) edited: bool,
    /// The display unit for the label, from the preferences.
    pub(crate) unit: Unit,
}

impl TuneTool {
    /// Arm the tool with no target, in `unit` for the label. Spacing and side choices stay.
    pub(super) fn start(&mut self, unit: Unit) {
        self.cancel();
        self.tool = true;
        self.unit = unit;
        (self.editing, self.edited) = (false, false);
    }

    /// Drop the tool, its target and preview.
    pub(super) fn cancel(&mut self) {
        self.tool = false;
        self.drop_target();
    }

    /// Forget the target and everything previewed for it, keeping the tool armed.
    fn drop_target(&mut self) {
        self.target = None;
        self.off = None;
        self.choice = 0;
        self.requested = None;
        self.shown = None;
        self.pending = None;
    }

    /// Escape leaves the tool. Returns false when it was not armed.
    pub(super) fn escape(&mut self) -> bool {
        let armed = self.tool;
        self.cancel();
        armed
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

    /// The group whose target sets the length, if the target is in any.
    fn group(&self) -> Option<&Group> {
        self.target.as_ref().and_then(|target| chosen(&target.groups, self.choice))
    }

    /// A changed spacing field needs its focus-loss pass.
    pub(super) fn has_pending_edit(&self) -> bool {
        self.tool && self.editing && self.edited
    }

    /// What the status bar says while the tool is armed.
    pub(crate) fn prompt(&self) -> String {
        let groups = self.target.as_ref().map_or(0, |target| target.groups.len());
        let next = if groups > 1 { " · G next group" } else { "" };
        format!("Tune length · Point at a straight track, then move to one side to raise the meander · Click to add it{next} · Esc leave")
    }

    /// Accept a spacing typed in the ribbon: empty text or `auto` (any case) leaves it to the
    /// rules; otherwise a positive length in `unit`.
    pub(crate) fn select_spacing(&mut self, text: &str, unit: Unit) -> Result<(), String> {
        self.spacing_nm = parse_spacing(text, unit)?;
        Ok(())
    }

    /// The spacing field's text while it is not edited.
    pub(crate) fn spacing_label(&self, unit: Unit) -> String {
        self.spacing_nm.map_or_else(|| "Auto".to_owned(), |spacing| units::edit_label(spacing, unit))
    }
}

/// Parse the spacing field: empty or `auto` is the rules' spacing (`None`), anything else a
/// positive length in `unit`.
pub(crate) fn parse_spacing(text: &str, unit: Unit) -> Result<Option<i64>, String> {
    let text = text.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    let spacing = units::parse_length(text, unit).map_err(|error| error.to_string())?;
    if spacing <= 0 {
        return Err("The spacing must be above zero, or Auto to follow the rules.".into());
    }
    Ok(Some(spacing))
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

/// The track of `candidates` that runs beside `track` as the other half of a pair: same layer and
/// width, parallel, overlapping it along its length, and nearest to it. `None` when none does.
pub(crate) fn partner_track<'a>(track: &Track, candidates: impl IntoIterator<Item = &'a Track>) -> Option<&'a Track> {
    let (dx, dy) = ((track.end.x_nm - track.start.x_nm) as f64, (track.end.y_nm - track.start.y_nm) as f64);
    let length = dx.hypot(dy);
    if length == 0. {
        return None;
    }
    let (ux, uy) = (dx / length, dy / length);
    let along = |p: Point| (p.x_nm - track.start.x_nm) as f64 * ux + (p.y_nm - track.start.y_nm) as f64 * uy;
    candidates
        .into_iter()
        .filter(|other| other.id != track.id && other.layer == track.layer && other.width_nm == track.width_nm)
        .filter_map(|other| {
            let (ox, oy) = ((other.end.x_nm - other.start.x_nm) as f64, (other.end.y_nm - other.start.y_nm) as f64);
            let other_length = ox.hypot(oy);
            if other_length == 0. || ((ux * oy - uy * ox) / other_length).abs() > PARALLEL_SINE {
                return None;
            }
            let (a, b) = (along(other.start), along(other.end));
            let overlap = a.max(b).min(length) - a.min(b).max(0.);
            (overlap > 0.).then(|| (left_of((track.start, track.end), track.start, other.start).abs(), other))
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
/// and the groups it is in. Refuses a locked track, a pair that awaits review and a pair track
/// with no partner track beside it, with a reason for the pointer label.
fn resolve(view: BoardView<'_>, connectivity: Option<&Connectivity>, track: &Track, source: ViewInput) -> Result<Target, String> {
    if track.locked {
        return Err("This track is locked; unlock it to tune it.".into());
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
        let partner = partner_track(track, candidates).ok_or_else(|| {
            format!("No track of the other net of pair {} runs beside this one; tune a stretch where both run side by side.", pair.name)
        })?;
        let (positive, negative) = if role == PairRole::Positive { (track, partner) } else { (partner, track) };
        if positive.locked || negative.locked {
            return Err("A track of this pair is locked; unlock it to tune the pair.".into());
        }
        let member = Member::Pair { pair: pair.id };
        return Ok(Target {
            source,
            copper: Copper::Pair { pair: pair.id, positive: positive.clone(), negative: negative.clone() },
            name: pair.name.clone(),
            groups: groups_of(&inspected, member),
            member: Some(member),
        });
    }
    let member = Member::Net { net };
    Ok(Target { source, copper: Copper::Track(track.clone()), name, groups: groups_of(&inspected, member), member: Some(member) })
}

/// The dry-run (or, with `dry_run` false, committing) request for `target` with the pointer
/// `offset_nm` from it: the meander's height and side from the pointer, the spacing chosen in the
/// ribbon, and the length from `group` (packed, to the group's target) or, without one, as much
/// as the segment holds at that height. `None` while the pointer is closer than one height step.
pub(crate) fn request(
    target_copper: &Value,
    member: Option<&Value>,
    offset_nm: f64,
    (spacing_nm, both): (Option<i64>, bool),
    group: Option<Uuid>,
    (board, revision): (Uuid, u64),
    dry_run: bool,
) -> Option<Value> {
    let height = height_nm(offset_nm)?;
    let mut params = target_copper.clone();
    params["board"] = json!(board);
    params["expected_revision"] = json!(revision);
    params["amplitude_max_nm"] = json!(height);
    params["side"] = json!(side(offset_nm, both));
    if let Some(spacing) = spacing_nm {
        params["spacing_nm"] = json!(spacing);
    }
    match (group, member) {
        (Some(group), Some(member)) => {
            params["group"] = json!(group);
            params["member"] = member.clone();
            params["layout"] = json!("packed");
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

/// The command and the copper part of its parameters for `copper`.
fn command_for(copper: &Copper) -> (&'static str, Value) {
    match copper {
        Copper::Track(track) => (TUNE_TRACK_LENGTH, json!({"track": track.id})),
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
/// after and what is left to the target (`over` once past it); otherwise the length added.
pub(crate) fn label(name: &str, report: &Value, group: Option<&str>, unit: Unit) -> String {
    let symbol = unit.symbol();
    let length = &report["length"];
    match (length["before_nm"].as_i64(), length["after_nm"].as_i64(), length["target_nm"].as_i64(), group) {
        (Some(before), Some(after), Some(target), Some(group)) => {
            let left = target - after;
            let (amount, word) = if left >= 0 { (left, "left") } else { (-left, "over") };
            format!("{name} {} → {} {symbol}\ngroup {group} {} {symbol} {word}", fixed(before, unit), fixed(after, unit), fixed(amount, unit))
        }
        _ => format!("{name} +{} {symbol}", fixed(report["added_nm"].as_i64().unwrap_or_default(), unit)),
    }
}

/// A command refusal as the pointer label shows it: the first sentence part, before any advice
/// for MCP clients after a semicolon, with `amplitude_max_nm` called the meander's height and
/// whole nanometre figures (`50000 nm`) given in `unit`.
pub(crate) fn readable(reason: &str, unit: Unit) -> String {
    let reason = reason.split("; ").next().unwrap_or(reason).replace("amplitude_max_nm", "the meander height");
    let words: Vec<&str> = reason.split(' ').collect();
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut index = 0;
    while index < words.len() {
        let word = words[index];
        let (open, digits) = word.strip_prefix('(').map_or(("", word), |rest| ("(", rest));
        let next = words.get(index + 1).copied().unwrap_or_default();
        if let (Ok(nm), Some(rest)) = (digits.parse::<i64>(), next.strip_prefix("nm"))
            && rest.chars().all(|c| c.is_ascii_punctuation())
        {
            out.push(format!("{open}{}{rest}", units::label(nm, unit)));
            index += 2;
            continue;
        }
        out.push(word.to_owned());
        index += 1;
    }
    let mut text = out.join(" ");
    if let Some(first) = text.get(..1) {
        text = first.to_uppercase() + &text[1..];
    }
    text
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

/// Tune-tool input on the active copper layer. A click adds the previewed meander: it waits for
/// the dry run of exactly the shown request and then submits the same command, or does nothing
/// when that dry run is refused. The canvas menu's Next matching group steps the group as G does,
/// and its Cancel leaves the tool. A changed revision or view drops the target without editing;
/// a pending commit owns input until it is published or refused.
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
    tune.source = source.filter(|_| enabled || popup_suspended);
    if tune.target.as_ref().is_some_and(|target| Some(target.source) != tune.source) && !state.preparation.committing() {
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
    if response.clicked()
        && let Some(requested) = state.tune.requested.clone()
    {
        state.tune.pending = Some(requested);
        settle_click(state, &mut out);
        if state.tune.pending.is_some() {
            ui.ctx().request_repaint();
        }
    }
    out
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
    if state.preparation.ready_report().is_none() {
        return;
    }
    let (Some(mut params), Some(target)) = (tune.pending.take(), tune.target.as_ref()) else { return };
    if let Some(params) = params.as_object_mut() {
        params.remove("dry_run");
    }
    let (command, _) = command_for(&target.copper);
    out.command = Some(Command::new(target.source, command, params));
}

/// Pick the target under the pointer and request the dry run for the pointer's height and side on
/// the view's copper worker, adopting the preview once it answers the latest request. A pointer
/// outside the canvas keeps the last request; nothing new is requested while a click waits or a
/// commit is pending. `connectivity` names the nets of tracks; without it a track is tuned by
/// itself, without a pair or groups.
pub(super) fn prepare_preview(
    response: &Response,
    camera: &Camera,
    view: BoardView<'_>,
    state: &mut State,
    active: Option<&str>,
    connectivity: Option<&Connectivity>,
) {
    let rect = response.rect;
    if state.preparation.committing() || state.tune.pending.is_some() {
        return;
    }
    let (Some(source), Some(layer)) = (state.tune.source, active.and_then(|layer| Uuid::parse_str(layer).ok())) else { return };
    let Some(pointer) = menu_anchor(response).or_else(|| response.hover_pos()).filter(|point| rect.contains(*point)) else { return };
    let tune = &mut state.tune;
    let hovered =
        view.tracks().iter().filter(|track| track.layer == layer && track.start != track.end && hit(pointer, camera, rect, track)).min_by(|a, b| {
            let distance = |track: &Track| segment_distance_nm(camera.unsnapped(pointer, rect), track.start, track.end);
            distance(a).total_cmp(&distance(b))
        });
    if let Some(track) = hovered
        && !tune.target.as_ref().is_some_and(|target| target.copper.tracks().iter().any(|own| own.id == track.id))
    {
        let previous = tune.target.as_ref().map(|target| target.copper.clone());
        match resolve(view, connectivity, track, source) {
            Ok(target) => {
                if previous.as_ref() != Some(&target.copper) {
                    tune.choice = 0;
                    tune.shown = None;
                }
                tune.target = Some(target);
                tune.off = None;
            }
            Err(reason) => {
                tune.drop_target();
                tune.off = Some(reason);
            }
        }
    } else if hovered.is_none() && tune.target.is_none() {
        tune.off = None;
    }
    let Some(target) = &tune.target else {
        if tune.requested.take().is_some() {
            state.preparation.cancel();
        }
        return;
    };
    let at = camera.unsnapped(pointer, rect);
    let offset = target.copper.offset_nm(at);
    let (command, copper) = command_for(&target.copper);
    let member = target.member.map(|member| json!(member));
    let group = tune.group().map(|group| group.id);
    let Some(params) =
        request(&copper, member.as_ref(), offset, (tune.spacing_nm, tune.both_sides), group, (view.target.board, target.source.revision), true)
    else {
        if tune.requested.take().is_some() {
            state.preparation.cancel();
        }
        return;
    };
    let edit = Command::new(target.source, command, params.clone());
    if state.preparation.request(edit, active.map(str::to_owned), (state.width_nm, state.via_diameter_nm, state.via_drill_nm), false).is_err() {
        return;
    }
    let tune = &mut state.tune;
    tune.requested = Some(params.clone());
    let Some(target) = &tune.target else { return };
    let key = if command == TUNE_PAIR_LENGTH { "tune_pair_length" } else { "tune_track_length" };
    if let Some(report) = state.preparation.ready_report().map(|report| &report[key]) {
        let paths: Vec<Vec<Point>> = match &target.copper {
            Copper::Track(_) => vec![serde_json::from_value(report["points"].clone()).unwrap_or_default()],
            Copper::Pair { .. } => {
                ["positive", "negative"].iter().map(|role| serde_json::from_value(report[*role]["points"].clone()).unwrap_or_default()).collect()
            }
        };
        let width_nm = target.copper.tracks().first().map_or(0, |track| track.width_nm);
        let group = chosen(&target.groups, tune.choice).map(|group| group.name.as_str());
        let label = label(&target.name, report, group, tune.unit);
        tune.shown = Some(Shown { params, paths, width_nm, label });
    }
}

/// Paint the tool: the target's tracks highlighted, the latest validated meander (dimmed while a
/// newer request is pending or was refused) and the label beside the pointer, in the refusal
/// colour with the command's reason when the meander does not fit there.
pub(super) fn paint(painter: &egui::Painter, response: &Response, camera: &Camera, view: BoardView<'_>, state: &State, appearance: &Appearance) {
    let rect = response.rect;
    let pointer = menu_anchor(response).or_else(|| response.hover_pos()).filter(|point| rect.contains(*point));
    let tune = &state.tune;
    let selection = pcbcraft_chrome::canvas_scheme::active().selection;
    if let Some(target) = &tune.target {
        for track in target.copper.tracks() {
            let ends = vec![camera.screen(track.start, rect), camera.screen(track.end, rect)];
            pcbcraft_chrome::board::selection_halo(painter, ends, false, width_px(camera, rect, track.width_nm), selection);
        }
        if let Some(shown) = &tune.shown {
            let current = match state.preparation.committing_params() {
                Some(_) => true,
                None => Some(&shown.params) == tune.requested.as_ref() && state.preparation.refusal().is_none(),
            };
            let dimmed = pcbcraft_chrome::board::deferred_preview_painter(painter);
            let p = if current { painter } else { &dimmed };
            let layer = target.copper.tracks().first().map(|track| track.layer.to_string()).unwrap_or_default();
            let color = layer_color(view, appearance, &layer);
            for path in &shown.paths {
                let points = path.iter().map(|point| camera.screen(*point, rect)).collect();
                pcbcraft_chrome::board::routing_path(p, points, width_px(camera, rect, shown.width_nm), None, color);
            }
        }
    }
    let Some(pointer) = pointer else { return };
    if let Some(reason) = &tune.off {
        refusal_at(painter, pointer, &readable(reason, tune.unit));
        return;
    }
    let refusal = state.preparation.refusal().filter(|_| tune.requested.is_some() && tune.target.is_some());
    if let Some(reason) = refusal {
        refusal_at(painter, pointer, &readable(reason, tune.unit));
    } else if let Some(shown) = tune.shown.as_ref().filter(|_| tune.requested.is_some()) {
        // The last validated label stays while a newer request is planned, as its meander does.
        label_at(painter, pointer, &shown.label);
    } else if let Some(target) = &tune.target {
        // On the track itself there is no height yet.
        label_at(painter, pointer, &format!("{} · move to one side", target.name));
    }
}

#[cfg(test)]
mod tests;
