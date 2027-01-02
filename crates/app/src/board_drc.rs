//! Design rules check results for one board view: a floating card listing findings, canvas
//! markers, and a status summary. Running the check never edits the project.
use egui::{Rect, Ui};
pub(crate) mod jobs;
use pcbcraft_chrome::{automation, controls, properties, shell, units, workspace};
use pcbcraft_engine::{
    board::{
        clipboard::BoardSelection,
        definition::GraphicPurpose,
        drc::{CheckSource, Cursor, FINDING_KINDS, Filter, Kind, LiveChecks, Report, Severity, Violation},
        matching_groups::Member,
        rules::ParallelRun,
        setup::{Layer, LayerPurpose, Side},
        update::TerminalKey,
        view::{BoardTarget, BoardView, CopperLayers, PadView},
    },
    schematic::Point,
};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Concise hint shown when a finding has finite geometry but no uncovered canvas area to frame it.
const NARROW_PANE_HINT: &str = "Narrow view: collapse or move panels to frame the finding.";

/// Passes that keep a chosen row in view: the panels beside the card settle first, then the
/// card and the list each scroll once.
const REVEAL_FRAMES: u8 = 5;

/// Maximum automatic retries for a live check at the same board revision after retryable
/// worker-scheduling failures (such as temporary worker-capacity contention).
const MAX_LIVE_RETRIES: u8 = 8;

/// The last check this view ran, with the revision and board it describes.
#[derive(Debug)]
struct Ran {
    generation: u64,
    source: CheckSource,
    report: Report,
    /// The `next` cursors that led from the first page to this one; empty on the first page.
    trail: Vec<Cursor>,
}

impl Ran {
    /// Rendering can precede the end-of-frame poll that removes an obsolete report.
    fn current(&self, session: &pcbcraft_engine::Session, target: Option<BoardTarget>) -> bool {
        Some(self.source.target()) == target && self.source.is_current(session)
    }
}

/// Shown when paging or focusing is refused because the displayed result no longer describes
/// the board.
pub(super) const OUT_OF_DATE: &str = "This check is out of date. Run it again to inspect its findings.";

/// Stable identity for one finding, including face/layer/detail discriminators for
/// findings that can share `(kind, items, at)`.
#[derive(Debug, PartialEq, Eq)]
struct Identity {
    kind: Kind,
    items: Vec<String>,
    at: Point,
    face: Option<Side>,
    layer: Option<Uuid>,
    zone_layer: Option<String>,
    parallel_place: Option<String>,
    parallel_rule: Option<ParallelRun>,
    matching_group: Option<(Uuid, Option<Member>)>,
    crosses: bool,
    nets: Vec<(String, Vec<TerminalKey>)>,
    detail: Option<String>,
}

impl Identity {
    /// Resolve snapshot-local rule indices before comparing findings across reruns.
    fn of(report: &Report, row: &Violation) -> Self {
        let face = match row.kind {
            Kind::MaskSliver | Kind::SolderMaskBridge | Kind::SilkscreenClearance => {
                if row.message.starts_with("Front ") {
                    Some(Side::Front)
                } else if row.message.starts_with("Back ") {
                    Some(Side::Back)
                } else {
                    None
                }
            }
            _ => None,
        };
        let zone_layer = matches!(row.kind, Kind::ZoneDisconnected | Kind::Clearance | Kind::EdgeClearance | Kind::ZoneFabrication)
            .then(|| {
                [": Filled copper ", ": Minimum-area "]
                    .into_iter()
                    .find_map(|marker| row.message.find(marker).map(|end| row.message[..end].to_owned()))
            })
            .flatten();
        let parallel_place = (row.kind == Kind::ParallelRun)
            .then(|| {
                let after = row.message.split_once(" run side by side for ")?.1;
                let on = after.split_once(" on ")?.1;
                Some(on.split_once(", ")?.0.to_owned())
            })
            .flatten();
        let detail = match row.kind {
            Kind::RuleArea
            | Kind::NetClassConflict
            | Kind::ViaNetUnresolved
            | Kind::UnsupportedGeometry
            | Kind::UnsupportedNetClasses
            | Kind::ZoneNetUnavailable
            | Kind::ZoneFillUnavailable
            | Kind::UnconnectedUnavailable
            | Kind::SilkscreenUnavailable
            | Kind::MaskSliverUnavailable
            | Kind::DecouplingUnavailable => Some(row.message.clone()),
            Kind::AnnularRing => row.message.split_once(" annular ring").map(|(subject, _)| subject.to_owned()),
            _ => None,
        };
        Self {
            kind: row.kind,
            items: row.items.clone(),
            at: row.at,
            face,
            layer: row.measure.and_then(|measure| measure.layer),
            zone_layer,
            parallel_place,
            parallel_rule: report.parallel_rule(row),
            matching_group: row.matching_group(),
            crosses: row.measure.is_some_and(|measure| measure.crosses),
            nets: row.nets.iter().map(|net| (net.name.clone(), net.terminals.clone())).collect(),
            detail,
        }
    }
}

/// Prefer the same physical copper group even when its measurement changes. For other
/// findings, distinguish repeated measurements of the same objects by their numeric value.
#[derive(Debug, PartialEq, Eq)]
enum Preference {
    Land(Option<Uuid>),
    Value(Option<i64>),
}

impl Preference {
    /// A default land is one group, separate from each layer-specific override.
    fn of(row: &Violation) -> Self {
        match row.kind {
            Kind::AnnularRing | Kind::OutsideBoard | Kind::EdgeClearance | Kind::Clearance | Kind::RuleArea => Self::Land(row.land_layer()),
            _ => Self::Value(row.measure.map(|measure| measure.value)),
        }
    }
}

/// Preserve one finding across edits, not a position or an obsolete snapshot.
#[derive(Debug)]
struct Bookmark {
    board: BoardTarget,
    opening: u64,
    filter: Filter,
    identity: Identity,
    preference: Preference,
    /// Final tie-break within one canonical key, independent of earlier unrelated findings.
    tie: usize,
    /// An otherwise exact match whose position within the tie changed.
    preferred: Option<usize>,
    /// First matching object if the selected land disappeared or a measurement changed.
    fallback: Option<usize>,
}

impl Bookmark {
    /// Keep looking across pages for the preferred row before settling for the same object.
    /// Matching-group findings carry a unique `(kind, group_id, member)` identity independent
    /// of display text or tie position, so the first matching row is exact.
    fn find(&mut self, report: &Report) -> Option<usize> {
        if let Some(group) = self.identity.matching_group {
            return report
                .violations
                .iter()
                .position(|row| row.kind == self.identity.kind && row.matching_group() == Some(group))
                .map(|i| report.offset + i);
        }
        for (i, row) in report.violations.iter().enumerate() {
            if row.kind != self.identity.kind || row.at != self.identity.at || row.items != self.identity.items {
                // All rows sharing these fields are contiguous, even across page boundaries.
                if self.preferred.is_some() {
                    return self.preferred;
                }
                continue;
            }
            if Identity::of(report, row) == self.identity {
                let index = report.offset + i;
                if Preference::of(row) == self.preference {
                    let tie = report.tie_index(i)?;
                    if tie == self.tie {
                        return Some(index);
                    }
                    self.preferred.get_or_insert(index);
                    if tie > self.tie {
                        return self.preferred;
                    }
                }
                self.fallback.get_or_insert(index);
            }
        }
        None
    }
}

/// One-shot post-focus scroll state for navigation and rerun restoration.
/// Never reopens a group that was folded after the reveal started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reveal {
    index: usize,
    awaiting_focus: bool,
    scroll_inner: bool,
    remaining: u8,
    /// Whether the finding was clicked: keep its Waive button in view too, for every pass,
    /// because the card can shrink after the row was first in place.
    clicked: bool,
}

/// Per-view DRC state: whether the card is open, the last result and the focused finding, by
/// its global position in the canonical finding order.
#[derive(Debug)]
pub(super) struct Drc {
    pub(super) open: bool,
    collapsed: bool,
    pub(super) rect: Rect,
    pub(super) panel: workspace::panels::Panel,
    pub(super) canvas: Rect,
    pub(super) uncovered: Option<Rect>,
    bookmark: Option<Bookmark>,
    restoring: bool,
    opening: u64,
    #[cfg(test)]
    pub(super) page_limit: Option<usize>,
    result: Option<Ran>,
    /// Presentation only: neither the checker filter nor the navigation cursor sees folds.
    folded: BTreeSet<Kind>,
    /// Manual disclosure changes are not requests to reframe the selected finding.
    pub(super) manual_fold: bool,
    fold_board: Option<BoardTarget>,
    /// Fold control widget IDs rendered by this view's active DRC card in its last frame
    /// (two bulk buttons and at most one heading per kind on the page).
    fold_controls: Vec<egui::Id>,
    /// Viewport that rendered `fold_controls`, preventing cross-window focus spoofing.
    fold_viewport: Option<egui::ViewportId>,
    focus: Option<usize>,
    draft: Filter,
    net: String,
    /// A global position to focus after the requested cursor page arrives.
    destination: Option<usize>,
    reveal: Option<Reveal>,
    reset_scroll: bool,
    /// The selected row of the waived and stale waiver lists.
    waiver: Option<Uuid>,
    /// Remaining frames to keep the newly selected waiver's Remove button in view while
    /// neighboring docked panels settle after focusing its objects.
    reveal_waiver: u8,
    queue: jobs::Queue,
    #[cfg(test)]
    pause_queue: bool,
    generation: u64,
    waiting: bool,
    live: bool,
    selected: LiveChecks,
    attempted_live: Option<(BoardTarget, u64, u64)>,
    live_retries: u8,
    /// Polls remaining before retrying the current revision after a retryable scheduling failure.
    live_retry_wait: Option<u16>,
    /// Finding filters applied to live requests; edits to the draft wait for Apply filters.
    live_filter: Filter,
    notice: Option<String>,
    hidden_layers_hint: Option<String>,
    hidden_layers_synced: Option<BTreeSet<String>>,
    deferred_frame_hint: bool,
    /// `None` for a fresh check; navigation carries a trail, even when returning to page one.
    requested_page: Option<Vec<Cursor>>,
}

impl Default for Drc {
    /// A view starts with no result and the card closed.
    fn default() -> Self {
        Self {
            open: false,
            collapsed: false,
            rect: Rect::NOTHING,
            panel: workspace::panels::Panel::new(workspace::panels::Position::Right),
            canvas: Rect::NOTHING,
            uncovered: None,
            bookmark: None,
            restoring: false,
            opening: 0,
            #[cfg(test)]
            page_limit: None,
            result: None,
            folded: BTreeSet::new(),
            manual_fold: false,
            fold_board: None,
            fold_controls: Vec::new(),
            fold_viewport: None,
            focus: None,
            draft: Filter::default(),
            net: String::new(),
            destination: None,
            reveal: None,
            reset_scroll: false,
            waiver: None,
            reveal_waiver: 0,
            queue: Default::default(),
            #[cfg(test)]
            pause_queue: false,
            generation: 0,
            waiting: false,
            live: false,
            selected: LiveChecks::ALL,
            attempted_live: None,
            live_retries: 0,
            live_retry_wait: None,
            live_filter: Filter::default(),
            notice: None,
            hidden_layers_hint: None,
            hidden_layers_synced: None,
            deferred_frame_hint: false,
            requested_page: None,
        }
    }
}

/// What a person did in the card this frame.
pub(super) enum Action {
    None,
    /// Select and frame a current finding's objects in the view that owns the card, or center
    /// on its representative point when none has bounded geometry. Linked schematic parts are
    /// revealed from the reported item IDs.
    Focus {
        at: Point,
        board: BoardTarget,
        index: usize,
    },
    /// Select and frame the objects of a waived finding.
    FocusItems {
        at: Point,
        board: BoardTarget,
        items: Vec<String>,
    },
    /// Ask for a reason to accept the finding at this global position.
    Waive {
        index: usize,
    },
    RemoveWaiver {
        board: BoardTarget,
        waiver: Uuid,
    },
    Rerun,
    /// An outstanding check was canceled; callers cancel any DRC-owned deferred camera frame so
    /// newly uncovered canvas space does not frame the cleared finding.
    Cancel {
        cancel_deferred_frame: bool,
    },
    /// The card closed; callers cancel any DRC-owned deferred camera frame so newly uncovered
    /// canvas space does not frame the closed finding.
    Close {
        cancel_deferred_frame: bool,
    },
    /// List the page of the displayed result after the last cursor of this trail, or the first
    /// page when the trail is empty.
    Page {
        trail: Vec<Cursor>,
    },
}

/// A short human label for each finding kind.
pub(super) fn label(kind: Kind) -> &'static str {
    match kind {
        Kind::ZoneNetUnavailable => "Zone net unavailable",
        Kind::ZoneDisconnected => "Disconnected zone island",
        Kind::ThermalSpokes => "Too few thermal spokes",
        Kind::ZoneFillUnavailable => "Zone fill unavailable",
        Kind::ZoneFabrication => "Zone fill not writable to Gerber",
        Kind::NetClassConflict => "Conflicting net-class rules",
        Kind::ViaNetUnresolved => "Unresolved via net",
        Kind::UnsupportedNetClasses => "Unsupported net-class rules",
        Kind::UnsupportedGeometry => "Unsupported copper geometry",
        Kind::Short => "Short",
        Kind::Clearance => "Clearance",
        Kind::TrackWidth => "Track width",
        Kind::ViaDiameter => "Via diameter",
        Kind::ViaDrill => "Via drill",
        Kind::PlatedDrill => "Plated drill",
        Kind::PlatedSlotWidth => "Plated slot width",
        Kind::NonPlatedDrill => "Non-plated drill",
        Kind::NonPlatedSlotWidth => "Non-plated slot width",
        Kind::AnnularRing => "Annular ring",
        Kind::HoleToHole => "Hole to hole",
        Kind::HoleToCopper => "Hole to copper",
        Kind::Unconnected => "Unconnected",
        Kind::UnconnectedUnavailable => "Unrouted connections not checked",
        Kind::NoOutline => "No outline",
        Kind::AmbiguousOutline => "Ambiguous outline",
        Kind::OutsideBoard => "Outside board",
        Kind::EdgeClearance => "Edge clearance",
        Kind::CourtyardOverlap => "Courtyard overlap",
        Kind::SilkscreenClearance => "Silkscreen clearance",
        Kind::SilkscreenUnavailable => "Silkscreen check unavailable",
        Kind::SolderMaskBridge => "Solder-mask bridge",
        Kind::MaskSliver => "Solder mask sliver",
        Kind::MaskSliverUnavailable => "Solder mask sliver check unavailable",
        Kind::ParallelRun => "Parallel run",
        Kind::ParallelRunUnavailable => "Parallel run check unavailable",
        Kind::DecouplingDistance => "Decoupling distance",
        Kind::DecouplingUnavailable => "Decoupling tie not checked",
        Kind::MatchingGroupLength => "Matching group length",
        Kind::MatchingGroupPairSkew => "Matching group pair skew",
        Kind::MatchingGroupUnchecked => "Matching group not checked",
        Kind::RuleArea => "Rule area",
        Kind::JumperNets => "Jumper joins nets",
    }
}

/// The page slice is still complete when collapsed. Only the report knows how many
/// matches this kind has on other pages.
fn group_title(kind: Kind, listed: usize, matches: usize) -> String {
    let severity = match kind.severity() {
        Severity::Error => "Error",
        Severity::Warning => "Warning",
    };
    let page = if listed < matches { format!("{listed} on this page of ") } else { String::new() };
    let noun = if matches == 1 { "match" } else { "matches" };
    format!("{} · {severity} · {page}{matches} {noun}", label(kind))
}

/// Use all matching kinds, including those not listed here. Leave filtered-out choices alone.
fn group_controls(ui: &mut Ui, report: &Report, view: crate::ViewId, folded: &mut BTreeSet<Kind>, fold_controls: &mut Vec<egui::Id>) -> bool {
    if report.total == 0 {
        return false;
    }
    let mut changed = false;
    let controls_id = ui.make_persistent_id(("board_drc_group_controls", view.0));
    ui.scope_builder(egui::UiBuilder::new().scope_id(controls_id), |ui| {
        ui.horizontal_wrapped(|ui| {
            for (title, id, collapse) in [("Expand all", "expand_all", false), ("Collapse all", "collapse_all", true)] {
                let handle = format!("board_drc:{}:{id}", view.0);
                let button = egui::UiBuilder::new().scope_id(controls_id.with(&handle));
                let response = ui.scope_builder(button, |ui| controls::named_button(ui, true, title, &handle)).inner;
                fold_controls.push(response.id);
                if response.clicked() {
                    changed = true;
                    for (&kind, &count) in &report.counts {
                        if count > 0 {
                            if collapse {
                                folded.insert(kind);
                            } else {
                                folded.remove(&kind);
                            }
                        }
                    }
                }
            }
        });
    });
    changed
}

/// Release keyboard focus from a fold control that stopped rendering (for example, after
/// stepping to a page without that kind or collapsing/closing the card) so invisible focus
/// cannot block subsequent shortcuts.
fn surrender_vanished_fold_focus(ctx: &egui::Context, previous_viewport: Option<egui::ViewportId>, previous: &[egui::Id], current: &[egui::Id]) {
    if previous_viewport == Some(ctx.viewport_id())
        && let Some(focused) = ctx.memory(|memory| memory.focused())
        && previous.contains(&focused)
        && !current.contains(&focused)
    {
        ctx.memory_mut(|memory| memory.surrender_focus(focused));
    }
}

/// Whether `target` fits vertically inside `bounds`, or aligns its top edge when taller.
fn vertically_visible(target: Rect, bounds: Rect) -> bool {
    if !bounds.is_positive() {
        return false;
    }
    if target.height() > bounds.height() {
        target.top() >= bounds.top() - 0.5 && target.top() <= bounds.top() + 1.0
    } else {
        target.top() >= bounds.top() - 0.5 && target.bottom() <= bounds.bottom() + 0.5
    }
}

/// With no focus, enter at the visible page's near edge. Otherwise step in the full
/// filtered order, wrapping only at the ends of the report.
fn step_index(focus: Option<usize>, offset: usize, listed: usize, total: usize, forward: bool) -> Option<usize> {
    if listed == 0 || total == 0 {
        return None;
    }
    Some(match (focus, forward) {
        (None, true) => offset,
        (None, false) if offset == 0 => total - 1,
        (None, false) => offset + listed - 1,
        (Some(index), true) => (index + 1) % total,
        (Some(0), false) => total - 1,
        (Some(index), false) => index - 1,
    })
}

impl Drc {
    /// Reserved bottom height only for an open, responsively bottom-docked panel.
    pub(super) fn lower_strip(&self, area: Rect) -> Option<f32> {
        self.panel.lower_strip(area, 344., self.collapsed).filter(|_| self.open)
    }

    /// An exact name must be nonblank and contain no control characters.
    fn valid_net(&self) -> bool {
        !self.net.trim().is_empty() && !self.net.chars().any(char::is_control)
    }

    /// Include valid uncommitted net text without changing the saved draft or trimming names.
    fn criteria(&self) -> Filter {
        let mut filter = self.draft.clone();
        if self.valid_net() {
            filter.nets.insert(self.net.clone());
        }
        filter
    }

    fn filter_section(&mut self, ui: &mut Ui, header: &str, view: crate::ViewId) -> bool {
        let apply = self.net_controls(ui);
        pcbcraft_chrome::controls::named_collapsing_unindented(
            ui,
            "finding_filters",
            header,
            false,
            None,
            format!("board_drc:{}:filters", view.0),
            |ui| self.filters(ui),
        );
        apply
    }

    /// Edit draft severity and kind choices, showing kinds present on the board first.
    /// An empty selection means all; the displayed result changes only on application.
    fn filters(&mut self, ui: &mut Ui) {
        let severities = &mut self.draft.severities;
        ui.horizontal_wrapped(|ui| {
            ui.label("Severity");
            if ui.selectable_label(severities.is_empty(), "All").clicked() {
                severities.clear();
            }
            for (severity, title) in [(Severity::Error, "Error"), (Severity::Warning, "Warning")] {
                if ui.selectable_label(severities.contains(&severity), title).clicked() {
                    severities.clear();
                    severities.insert(severity);
                }
            }
        });
        let kinds = &mut self.draft.kinds;
        let selected = match kinds.len() {
            0 => "All kinds".to_owned(),
            1 => kinds.iter().copied().map(label).collect(),
            n => format!("{n} kinds"),
        };
        properties::select(ui, "Kind", ui.scope_id().with("drc_filter_kind"), &selected, |ui| {
            if ui.selectable_label(kinds.is_empty(), "All kinds").clicked() {
                kinds.clear();
            }
            // Put kinds present in the displayed report first, but keep every kind
            // available so a filtered or empty report cannot hide a choice.
            for present in [true, false] {
                for &kind in FINDING_KINDS {
                    if self.result.as_ref().is_some_and(|ran| ran.report.review.overall.counts.contains_key(&kind)) != present {
                        continue;
                    }
                    if ui.selectable_label(kinds.contains(&kind), label(kind)).clicked() && !kinds.remove(&kind) {
                        kinds.insert(kind);
                    }
                }
            }
        });
    }

    /// Edit the exact-name list, flag invalid text and request a new check on Apply or Clear.
    /// Clear resets all three dimensions, including any pending net text.
    fn net_controls(&mut self, ui: &mut Ui) -> bool {
        let mut apply = ui
            .horizontal(|ui| {
                let width = (ui.available_width() - 94.).max(80.);
                ui.allocate_ui(egui::vec2(width, 22.), |ui| {
                    properties::text_hint(ui, "Net", &mut self.net, "Exact name");
                });
                pcbcraft_chrome::controls::button(ui, "Clear filters").clicked()
            })
            .inner;
        if apply {
            self.draft = Filter::default();
            self.net.clear();
        }
        ui.horizontal_wrapped(|ui| {
            if !self.net.is_empty() && !self.valid_net() {
                ui.label("Enter a nonblank net without control characters");
            } else if self.valid_net() && pcbcraft_chrome::controls::button(ui, "Add net").clicked() {
                self.draft.nets.insert(std::mem::take(&mut self.net));
            }
            self.draft.nets.retain(|name| !ui.button(format!("{name} ×")).clicked());
            if !apply && self.result.as_ref().is_some_and(|ran| ran.report.review.filter != self.criteria()) {
                apply = pcbcraft_chrome::controls::button(ui, "Apply filters").clicked();
                ui.label(shell::dim("Filters not yet applied"));
            }
        });
        apply
    }

    /// Only the active board dispatches shortcuts, outside popups and text entry.
    pub(super) fn shortcuts(&mut self, ctx: &egui::Context, keymap: &crate::keymap::Keymap) {
        if !self.open || self.collapsed || self.pending() || self.destination.is_some() {
            return;
        }
        let Some(ran) = &self.result else { return };
        let report = &ran.report;
        let back = keymap.consume(ctx, crate::keymap::BOARD_PREVIOUS_FINDING);
        if back || keymap.consume(ctx, crate::keymap::BOARD_NEXT_FINDING) {
            self.restoring = false;
            self.reveal = None;
            self.destination = step_index(self.focus, report.offset, report.violations.len(), report.total, !back);
        }
    }

    /// Whether keyboard focus rests on one of this view's active DRC fold controls (a group
    /// disclosure heading or `Expand all` / `Collapse all`) in `ctx`'s viewport.
    pub(super) fn has_fold_control_focus(&self, ctx: &egui::Context) -> bool {
        self.open
            && !self.collapsed
            && self.fold_viewport == Some(ctx.viewport_id())
            && ctx.memory(|memory| memory.focused()).is_some_and(|focused| self.fold_controls.contains(&focused))
    }

    /// Dispatch only configured finding-stepping shortcuts while a DRC fold control owns
    /// keyboard focus, leaving native Enter/Space activation for the focused control.
    pub(super) fn shortcuts_from_fold_focus(&mut self, ctx: &egui::Context, keymap: &crate::keymap::Keymap) {
        if !self.has_fold_control_focus(ctx) || ctx.text_edit_focused() {
            return;
        }
        if ctx.input(|input| {
            input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key { key: egui::Key::Enter | egui::Key::Space, pressed: true, modifiers, .. }
                        if !modifiers.ctrl && !modifiers.alt && !modifiers.command && !modifiers.mac_cmd
                )
            })
        }) {
            return;
        }
        self.shortcuts(ctx, keymap);
    }

    /// Identify one board state for live-check deduplication across edits and project reopens.
    fn live_key(session: &pcbcraft_engine::Session, board: BoardTarget) -> (BoardTarget, u64, u64) {
        (board, session.history_root_revision(), session.revision())
    }

    /// Drop live-attempt deduplication and any scheduled retry backoff.
    fn clear_live_attempt(&mut self) {
        self.attempted_live = None;
        self.live_retries = 0;
        self.live_retry_wait = None;
    }

    /// Record an attempt for the current board state, resetting retry counts when the target
    /// board, project opening or revision changed.
    fn begin_live_attempt(&mut self, session: &pcbcraft_engine::Session, board: BoardTarget) {
        let key = Self::live_key(session, board);
        if self.attempted_live != Some(key) {
            self.live_retries = 0;
        }
        self.attempted_live = Some(key);
        self.live_retry_wait = None;
    }

    /// Run a full design check from the first page without preparing geometry on the interactive
    /// path, disabling live monitoring if it was active.
    pub(super) fn run(&mut self, session: &pcbcraft_engine::Session, target: BoardTarget) -> Result<(), String> {
        self.configure_live(false, self.selected);
        self.start_check(session, target)
    }

    /// Refresh the DRC card after an automatic waiver edit without changing live-check mode.
    /// Keeps live monitoring and its applied filter when enabled, or runs a full check otherwise.
    pub(super) fn refresh(&mut self, session: &pcbcraft_engine::Session, target: BoardTarget) -> Result<(), String> {
        if !self.live {
            return self.start_check(session, target);
        }
        self.destination = None;
        self.reveal = None;
        self.restoring = false;
        self.bookmark = None;
        self.result = None;
        if self.fold_board != Some(target) || self.opening != session.history_root_revision() {
            self.folded.clear();
            self.fold_board = Some(target);
        }
        self.opening = session.history_root_revision();
        if self.selected.any() {
            self.begin_live_attempt(session, target);
            self.request(session, target, None, self.live_filter.clone())?;
        } else {
            self.abort();
            self.clear_live_attempt();
            self.clear_focus_hints();
        }
        self.open = true;
        self.collapsed = false;
        Ok(())
    }

    /// Capture read-only full checker work for the first page without preparing geometry on the
    /// interactive path.
    fn start_check(&mut self, session: &pcbcraft_engine::Session, target: BoardTarget) -> Result<(), String> {
        self.destination = None;
        self.reveal = None;
        if !self.valid_net() {
            self.net.clear();
        }
        let filter = self.criteria();
        if self.fold_board != Some(target) || self.opening != session.history_root_revision() {
            self.folded.clear();
            self.fold_board = Some(target);
        }
        self.opening = session.history_root_revision();
        self.restoring = self.bookmark.as_ref().is_some_and(|b| b.board == target && b.opening == self.opening && b.filter == filter);
        if !self.restoring {
            self.bookmark = None;
        } else if let Some(bookmark) = &mut self.bookmark {
            bookmark.preferred = None;
            bookmark.fallback = None;
        }
        self.request(session, target, None, filter)?;
        self.open = true;
        self.collapsed = false;
        Ok(())
    }

    /// List another page of the displayed result by running the same check job after the last
    /// cursor of `trail` (the first page when it is empty). A cursor page retains at most one
    /// page of findings, so late pages cost no more memory than early ones. The result must still
    /// describe `target` at the session's current revision, so the new page comes from the same
    /// board and rules and keeps the same totals; an out-of-date or missing result is refused
    /// with [`OUT_OF_DATE`] and nothing is queued. A board edit while the page is checked
    /// discards it like any other check.
    pub(super) fn turn_page(&mut self, session: &pcbcraft_engine::Session, target: BoardTarget, trail: Vec<Cursor>) -> Result<(), String> {
        let Some(ran) = self.result.as_ref().filter(|ran| ran.current(session, Some(target))) else {
            self.destination = None;
            self.reveal = None;
            self.restoring = false;
            return Err(OUT_OF_DATE.into());
        };
        let result = self.request(session, target, Some(trail), ran.report.review.filter.clone());
        if result.is_err() {
            self.destination = None;
            self.reveal = None;
            self.restoring = false;
        }
        result
    }

    /// Queue a fresh check (`None`) or navigate after the last cursor in a page trail,
    /// superseding pending work and backoff. Keep the displayed page until success.
    fn request(&mut self, session: &pcbcraft_engine::Session, target: BoardTarget, page: Option<Vec<Cursor>>, filter: Filter) -> Result<(), String> {
        let mut params = serde_json::json!({"board":target.board,"severities":filter.severities,"kinds":filter.kinds,"nets":filter.nets});
        #[cfg(test)]
        if let Some(limit) = self.page_limit {
            params["limit"] = serde_json::json!(limit);
        }
        if let Some(after) = page.as_ref().and_then(|trail| trail.last()) {
            params["after"] = serde_json::to_value(after).map_err(|e| e.to_string())?;
        }
        let job = if self.live { session.live_design_check_job(&params, self.selected) } else { session.design_check_job(&params) }
            .map_err(|e| e.to_string())?;
        self.requested_page = page;
        self.live_retry_wait = None;
        self.generation = self.generation.wrapping_add(1);
        self.queue.submit(jobs::Request { id: self.generation, job });
        self.waiting = true;
        self.notice = None;
        self.focus = None;
        self.waiver = None;
        self.reveal_waiver = 0;
        self.clear_focus_hints();
        Ok(())
    }

    /// A mode or selection change retires both the old job and its visible page.
    fn configure_live(&mut self, enabled: bool, selected: LiveChecks) -> bool {
        if (self.live, self.selected) == (enabled, selected) {
            return false;
        }
        let deferred = self.deferred_frame_hint;
        self.abort();
        if enabled && !self.live {
            self.apply_live_filter();
        }
        self.live = enabled;
        self.selected = selected;
        self.clear_live_attempt();
        self.result = None;
        self.notice = None;
        self.focus = None;
        self.destination = None;
        self.restoring = false;
        self.waiver = None;
        self.reveal_waiver = 0;
        self.clear_focus_hints();
        deferred
    }

    /// Use the drafted filters for the next live request and ask for one at this revision.
    fn apply_live_filter(&mut self) {
        if !self.valid_net() {
            self.net.clear();
        }
        self.live_filter = self.criteria();
        self.clear_live_attempt();
    }

    /// Apply the drafted filters without leaving live monitoring; otherwise rerun the full check.
    fn apply_filters(&mut self) -> Action {
        self.reveal = None;
        if self.live {
            self.apply_live_filter();
            // The refresh drops the focused finding, so its waiting camera frame goes too.
            if std::mem::take(&mut self.deferred_frame_hint) { Action::Cancel { cancel_deferred_frame: true } } else { Action::None }
        } else {
            Action::Rerun
        }
    }

    /// Invalidate this view's generation before signaling cooperative worker cancellation.
    /// Returns true when cancellation dropped a DRC-owned deferred camera frame that the owning
    /// camera must cancel.
    pub(super) fn cancel(&mut self) -> bool {
        if self.live { self.configure_live(false, self.selected) } else { self.abort() }
    }

    /// Input cancellation (a dropped gesture or a window losing focus, which repeats every frame
    /// while it is unfocused) stops a manual check but leaves live monitoring alone: a live check
    /// is read-only, is discarded by [`Self::poll`] when the revision changes, and so keeps
    /// running until it publishes its markers. Returns true when the owning camera must cancel a
    /// DRC-owned deferred frame.
    pub(super) fn interrupt(&mut self) -> bool {
        if self.live { false } else { self.abort() }
    }

    /// Stop pending work without disabling live checks or clearing completed markers. A live
    /// check is requested again only after the revision, the board or the selection changes.
    pub(super) fn abort(&mut self) -> bool {
        self.live_retry_wait = None;
        if self.waiting {
            self.generation = self.generation.wrapping_add(1);
            self.waiting = false;
            self.destination = None;
            self.restoring = false;
            self.notice = Some("Check canceled".into());
            self.focus = None;
            let cancel_deferred_frame = self.deferred_frame_hint;
            self.clear_focus_hints();
            self.queue.cancel();
            cancel_deferred_frame
        } else {
            false
        }
    }

    /// Poll without blocking; only a current request for this view/board can publish a report.
    /// Schedules live checks once per board state and drives bounded backoff retries after
    /// retryable worker-scheduling failures.
    pub(super) fn poll(&mut self, session: &pcbcraft_engine::Session, target: Option<BoardTarget>) -> bool {
        let obsolete = self.result.as_ref().is_some_and(|ran| !ran.current(session, target));
        if obsolete {
            self.destination = None;
            self.result = None;
            self.focus = None;
            self.clear_focus_hints();
            if !self.waiting {
                self.restoring = false;
                self.notice = Some(OUT_OF_DATE.into());
            }
        }
        let discard = self.waiting && !self.queue.current(session, target);
        if discard {
            self.abort();
            self.notice = Some("Board changed; check discarded".into());
        }
        if discard || (obsolete && !self.waiting) {
            self.clear_live_attempt();
        }
        let live_ready = self.open && self.live && self.selected.any() && !self.waiting;
        if let Some(board) = target.filter(|_| live_ready) {
            let key = Self::live_key(session, board);
            let retry_due = if self.attempted_live == Some(key) {
                match self.live_retry_wait {
                    Some(wait) if wait > 1 => {
                        self.live_retry_wait = Some(wait - 1);
                        false
                    }
                    Some(_) => {
                        self.live_retry_wait = None;
                        true
                    }
                    None => false,
                }
            } else {
                self.live_retries = 0;
                self.live_retry_wait = None;
                true
            };
            if retry_due {
                self.attempted_live = Some(key);
                if self.fold_board != Some(board) || self.opening != session.history_root_revision() {
                    self.folded.clear();
                    self.fold_board = Some(board);
                }
                self.opening = session.history_root_revision();
                self.destination = None;
                self.restoring = false;
                if let Err(error) = self.request(session, board, None, self.live_filter.clone()) {
                    self.notice = Some(error);
                }
            }
        } else if !self.open || !self.live || !self.selected.any() || target.is_none() {
            self.live_retry_wait = None;
        }
        #[cfg(test)]
        if self.pause_queue {
            return self.queue.busy() || self.live_retry_wait.is_some() || obsolete || discard;
        }
        let completion = self.queue.poll();
        let changed = obsolete || discard || completion.is_some();
        if let Some(completion) = completion
            && completion.id == self.generation
        {
            self.finish_completion(session, target, completion);
        }
        self.queue.busy() || self.live_retry_wait.is_some() || changed
    }

    /// Apply a terminal completion matching the current generation. Only fresh live checks
    /// retry scheduling failures. A failed page turn keeps the displayed page and error so a
    /// first-page refresh cannot replace the user's navigation.
    fn finish_completion(&mut self, session: &pcbcraft_engine::Session, target: Option<BoardTarget>, completion: jobs::Completion) {
        self.waiting = false;
        self.focus = None;
        self.clear_focus_hints();
        let destination = self.destination.take();
        let page = self.requested_page.take();
        if Some(completion.source.target()) != target || !completion.source.is_current(session) {
            self.restoring = false;
            self.live_retry_wait = None;
            self.notice = Some("Board changed; check discarded".into());
        } else {
            let retryable = completion.retryable();
            match completion.report {
                Ok(Some(report)) if report.stale == Some(true) => {
                    self.restoring = false;
                    self.live_retry_wait = None;
                    self.notice = Some(OUT_OF_DATE.into());
                }
                Ok(Some(report)) => {
                    self.live_retries = 0;
                    self.live_retry_wait = None;
                    self.destination = destination.filter(|&index| index < report.total);
                    if self.restoring {
                        self.destination = self.bookmark.as_mut().and_then(|b| b.find(&report));
                        self.restoring = self.destination.is_none() && report.next.is_some() && report.next_offset.is_some();
                        if self.restoring {
                            // Continue through the existing page action, one job at a time.
                            self.destination = report.next_offset;
                        } else if self.destination.is_none() {
                            self.destination = self.bookmark.as_ref().and_then(|b| b.preferred.or(b.fallback));
                            if self.destination.is_none() {
                                self.bookmark = None;
                                self.destination = (report.total > 0).then_some(report.offset);
                            }
                        }
                    }
                    self.reset_scroll = true;
                    let trail = page.unwrap_or_default();
                    self.result = Some(Ran { generation: completion.id, source: completion.source, report, trail });
                    self.notice = None;
                }
                Ok(None) => {
                    self.restoring = false;
                    self.live_retry_wait = None;
                    self.notice = Some("Check canceled".into());
                }
                Err(error) => {
                    self.restoring = false;
                    if page.is_none() && self.open && self.live && self.selected.any() && retryable && self.live_retries < MAX_LIVE_RETRIES {
                        self.live_retries += 1;
                        self.live_retry_wait = Some(1u16 << (self.live_retries - 1));
                    } else {
                        self.live_retry_wait = None;
                    }
                    self.notice = Some(error);
                }
            }
        }
    }

    /// Discard any read-only focus cues (hidden-layer warning and deferred-frame hint).
    fn clear_focus_hints(&mut self) {
        self.reveal = None;
        self.hidden_layers_hint = None;
        self.hidden_layers_synced = None;
        self.deferred_frame_hint = false;
    }

    /// Record read-only cues for the most recently focused finding.
    fn set_focus_hints(&mut self, index: usize, hidden_layers_hint: Option<String>, hidden_layers: &BTreeSet<String>, deferred_frame_hint: bool) {
        self.focus = Some(index);
        if let Some(reveal) = &mut self.reveal {
            if reveal.index == index && reveal.awaiting_focus {
                reveal.awaiting_focus = false;
            } else {
                self.reveal = None;
            }
        }
        self.bookmark = self.result.as_ref().and_then(|ran| {
            let local = index.checked_sub(ran.report.offset)?;
            let row = ran.report.violations.get(local)?;
            let identity = Identity::of(&ran.report, row);
            let preference = Preference::of(row);
            Some(Bookmark {
                board: ran.source.target(),
                opening: self.opening,
                filter: ran.report.review.filter.clone(),
                identity,
                preference,
                tie: ran.report.tie_index(local)?,
                preferred: None,
                fallback: None,
            })
        });
        self.hidden_layers_hint = hidden_layers_hint;
        self.hidden_layers_synced = Some(hidden_layers.clone());
        self.deferred_frame_hint = deferred_frame_hint;
    }

    /// Record whether the frame of a waived finding waits for uncovered canvas, so that closing,
    /// rerunning or invalidating the report cancels it as it does for a focused finding.
    pub(super) fn set_deferred_frame_hint(&mut self, deferred: bool) {
        self.deferred_frame_hint = deferred;
    }

    /// Whether DRC currently owns a deferred narrow-view frame request.
    pub(super) fn has_deferred_frame_hint(&self) -> bool {
        self.deferred_frame_hint
    }

    /// Clear the deferred-frame hint once the camera is no longer waiting for uncovered space.
    /// Returns true when the hint transitioned from shown to cleared so callers can repaint.
    pub(super) fn clear_deferred_frame_hint(&mut self) -> bool {
        std::mem::take(&mut self.deferred_frame_hint)
    }

    /// Whether this view's open DRC report still backs a DRC-owned deferred frame request.
    fn deferred_frame_current(&self, session: &pcbcraft_engine::Session, target: Option<BoardTarget>) -> bool {
        self.open && self.result.as_ref().is_some_and(|ran| ran.current(session, target))
    }

    /// Discard a DRC-owned deferred frame request if its report is no longer open and current
    /// for `target` on `session`. Returns true when callers must cancel the camera's pending
    /// frame before pane layout can consume it.
    pub(super) fn invalidate_stale_deferred_frame(&mut self, session: &pcbcraft_engine::Session, target: Option<BoardTarget>) -> bool {
        if self.deferred_frame_hint && !self.deferred_frame_current(session, target) {
            self.clear_focus_hints();
            return true;
        }
        false
    }

    /// Recompute the focused finding's hidden-layer cue whenever view-local layer visibility
    /// changes without a project edit. Returns true when the displayed cue changed so callers
    /// can repaint status-bar labels rendered earlier in the frame.
    pub(super) fn refresh_hidden_layers_hint(
        &mut self,
        session: &pcbcraft_engine::Session,
        board: Option<BoardTarget>,
        hidden: &BTreeSet<String>,
    ) -> bool {
        let (Some(board), Some(index)) = (board.filter(|_| self.open), self.focus) else {
            let changed = self.hidden_layers_hint.take().is_some();
            self.hidden_layers_synced = None;
            return changed;
        };
        let current = self.result.as_ref().is_some_and(|ran| ran.current(session, Some(board)));
        if !current {
            let changed = self.hidden_layers_hint.take().is_some();
            self.hidden_layers_synced = None;
            return changed;
        }
        if self.hidden_layers_synced.as_ref() == Some(hidden) {
            return false;
        }
        let next = self
            .finding_items(session, board, index)
            .zip(session.project().and_then(|project| project.board_view(board)))
            .and_then(|(items, view)| format_hidden_layers_hint(&finding_hidden_layers(items, view, hidden)));
        let changed = self.hidden_layers_hint != next;
        self.hidden_layers_hint = next;
        self.hidden_layers_synced = Some(hidden.clone());
        changed
    }

    /// Status-bar focus cues shown only while the DRC card is collapsed, so expanded cards keep
    /// one copy of each cue inside the card without duplicating labels in the status bar.
    pub(super) fn collapsed_focus_hint(&self, board: Option<BoardTarget>, session: &pcbcraft_engine::Session, frame_pending: bool) -> Option<String> {
        if !self.open || !self.collapsed {
            return None;
        }
        let ran = self.result.as_ref()?;
        if !ran.current(session, board) {
            return None;
        }
        let mut parts = Vec::new();
        if let Some(hint) = &self.hidden_layers_hint {
            parts.push(hint.as_str());
        }
        if self.deferred_frame_hint && frame_pending {
            parts.push(NARROW_PANE_HINT);
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// The displayed report, for tests that compare the card with the engine's pages.
    #[cfg(test)]
    pub(super) fn report(&self) -> Option<&Report> {
        self.result.as_ref().map(|ran| &ran.report)
    }

    /// Whether live monitoring is enabled on this card, for tests.
    #[cfg(test)]
    pub(super) fn live_enabled(&self) -> bool {
        self.live
    }

    /// Selected live check groups on this card, for tests.
    #[cfg(test)]
    pub(super) fn live_selection(&self) -> LiveChecks {
        self.selected
    }

    /// Whether Escape should cancel an outstanding check or pending live retry in the focused view.
    pub(super) fn pending(&self) -> bool {
        self.waiting || self.live_retry_wait.is_some()
    }

    /// A live report covers only the selected groups, so its verdict never reads as the board's.
    fn verdict(report: &Report) -> &'static str {
        match (report.review.partial(), report.review.overall.passed) {
            (false, true) => "Clean",
            (false, false) => "Not passed",
            (true, true) => "Live checks clean",
            (true, false) => "Live checks not passed",
        }
    }

    /// Format the current report's verdict, incomplete indicator, filtered match count and overall
    /// totals consistently for both the card toolbar and closed-card status-bar summaries.
    fn report_summary(report: &Report) -> String {
        let overall = &report.review.overall;
        let status = Self::verdict(report);
        let incomplete = if overall.warnings > 0 { " · incomplete" } else { "" };
        format!(
            "{status}{incomplete} · {} matches · {} total · {} errors · {} warnings",
            report.total, overall.total, overall.errors, overall.warnings
        )
    }

    /// Width-aware summary candidates for the collapsed DRC card strip, ordered from most detailed
    /// to most compact so the card picks the richest single-line fit and wraps without elision.
    fn report_summary_candidates(prefix: Option<&str>, report: &Report) -> Vec<String> {
        let overall = &report.review.overall;
        let status = Self::verdict(report);
        let incomplete = if overall.warnings > 0 { " · incomplete" } else { "" };
        let head = match prefix {
            Some(prefix) => format!("{prefix} · {status}{incomplete}"),
            None => format!("{status}{incomplete}"),
        };
        vec![
            format!("{head} · {} matches · {} total · {} errors · {} warnings", report.total, overall.total, overall.errors, overall.warnings),
            format!("{head} · {} matches · {} total", report.total, overall.total),
            format!("{head} · {}/{} ({}E {}W)", report.total, overall.total, overall.errors, overall.warnings),
            format!("{head} · {}/{}", report.total, overall.total),
        ]
    }

    /// Dedicated collapsed-card summary candidates independent of the board status bar. Retains
    /// the current verdict, incomplete indicator and match/overall counts across pending reruns,
    /// cancellations and errors, and immediately drops stale counts when the board changes.
    fn collapsed_summary_candidates(&self, board: Option<BoardTarget>, session: &pcbcraft_engine::Session) -> Vec<String> {
        let current = self.result.as_ref().filter(|ran| ran.current(session, board));
        let stale_for_board = self.result.as_ref().is_some_and(|ran| Some(ran.source.target()) == board && !ran.source.is_current(session));
        if self.waiting {
            return match current {
                Some(ran) => Self::report_summary_candidates(Some("Checking…"), &ran.report),
                None => vec!["Checking…".into()],
            };
        }
        if stale_for_board {
            return vec![OUT_OF_DATE.into(), "This check is out of date".into()];
        }
        if let Some(notice) = &self.notice {
            return match current {
                Some(ran) => Self::report_summary_candidates(Some(notice), &ran.report),
                None if notice == OUT_OF_DATE => vec![OUT_OF_DATE.into(), "This check is out of date".into()],
                None => vec![notice.clone()],
            };
        }
        match current {
            Some(ran) => Self::report_summary_candidates(None, &ran.report),
            None => Vec::new(),
        }
    }

    /// A status-bar summary: not run, clean or the finding count, with the number of waived
    /// findings when there are any. When the card is closed, any retained current report for this
    /// board keeps its verdict, incomplete indicator, overall total and filtered match count
    /// visible—including while a rerun is pending or showing a notice. While open (expanded or
    /// collapsed), the DRC card owns that summary so the status bar does not duplicate it. A
    /// result that is out of date or for another board is never shown as current.
    pub(super) fn status(&self, board: Option<BoardTarget>, session: &pcbcraft_engine::Session) -> String {
        let current = self.result.as_ref().filter(|ran| ran.current(session, board));
        let card_closed = !self.open;
        if self.waiting {
            return match current.filter(|_| card_closed) {
                Some(ran) => format!("DRC checking… · {}", Self::report_summary(&ran.report)),
                None => "DRC checking…".into(),
            };
        }
        if let Some(notice) = &self.notice {
            return match current.filter(|_| card_closed) {
                Some(ran) => format!("DRC: {notice} · {}", Self::report_summary(&ran.report)),
                None => format!("DRC: {notice}"),
            };
        }
        match current {
            Some(ran) => {
                let waived = match ran.report.waived.len() {
                    0 => String::new(),
                    count => format!(", {count} waived"),
                };
                let status = match ran.report.review.overall.total {
                    0 if self.live => format!("Live DRC: no selected findings{waived}"),
                    total if self.live => format!("Live DRC: {total} selected findings{waived}"),
                    0 => format!("DRC clean{waived}"),
                    1 => format!("DRC 1 issue{waived}"),
                    total => format!("DRC {total} issues{waived}"),
                };
                if card_closed {
                    format!("{status} · {}", Self::report_summary(&ran.report))
                } else if ran.report.review.filter.active() {
                    let overall = &ran.report.review.overall;
                    format!("{status} · {} errors · {} warnings · {} matches", overall.errors, overall.warnings, ran.report.total)
                } else {
                    status
                }
            }
            None => "DRC not run".into(),
        }
    }

    /// Marker positions of the listed page for this board while the card is open, with the
    /// focused finding flagged. A closed card draws no markers.
    pub(super) fn markers(&self, board: Option<BoardTarget>, session: &pcbcraft_engine::Session) -> Vec<(Point, bool)> {
        self.result
            .as_ref()
            .filter(|ran| self.open && ran.current(session, board))
            .map(|ran| {
                let offset = ran.report.offset;
                ran.report.violations.iter().enumerate().map(|(row, violation)| (violation.at, self.focus == Some(offset + row))).collect()
            })
            .unwrap_or_default()
    }

    /// Borrow the current finding addresses by global finding position, without allocating a
    /// copy on activation. A position outside the listed page, or a result that is out of date
    /// or for another board, gives `None`.
    pub(super) fn finding_items(&self, session: &pcbcraft_engine::Session, board: BoardTarget, index: usize) -> Option<&[String]> {
        let ran = self.result.as_ref()?;
        if !ran.current(session, Some(board)) {
            return None;
        }
        Some(&ran.report.violations.get(index.checked_sub(ran.report.offset)?)?.items)
    }

    /// Generation of the current report for `board`, if `index` is on its listed page.
    pub(super) fn finding_generation(&self, session: &pcbcraft_engine::Session, board: BoardTarget, index: usize) -> Option<u64> {
        let ran = self.result.as_ref()?;
        if !ran.current(session, Some(board)) {
            return None;
        }
        ran.report.violations.get(index.checked_sub(ran.report.offset)?).map(|_| ran.generation)
    }

    /// Replace the draft filter and start a design check in tests.
    #[cfg(test)]
    pub(super) fn run_filtered(&mut self, session: &pcbcraft_engine::Session, target: BoardTarget, filter: Filter) -> Result<(), String> {
        self.draft = filter;
        self.run(session, target)
    }

    /// Global match index when the card is open and a finding has focus, even if collapsed.
    pub(super) fn focused(&self) -> Option<usize> {
        self.open.then_some(self.focus).flatten()
    }

    /// Start a waiver for the finding at a global position of the current result for `board`,
    /// from the card of `view`. `None` when the result is out of date or for another board, does
    /// not list the position or the finding cannot be waived.
    pub(super) fn waive_draft(
        &self,
        session: &pcbcraft_engine::Session,
        board: Option<BoardTarget>,
        index: usize,
        view: crate::ViewId,
    ) -> Option<crate::board_waivers::Draft> {
        let ran = self.result.as_ref().filter(|ran| ran.current(session, board))?;
        let finding = ran.report.violations.get(index.checked_sub(ran.report.offset)?).filter(|finding| finding.can_be_waived())?;
        Some(crate::board_waivers::Draft::new(view, ran.source.target(), ran.source.revision(), finding, &ran.report))
    }

    /// Float the results card inside `area`. Only current findings appear.
    /// Run again requests a fresh check from the
    /// first page. Each listed finding publishes the live target
    /// `board_drc:{view}:finding:{index}`, where `view` is the owning view and `index` the
    /// finding's global position in the canonical order (page offset plus row), so a target
    /// names the same finding on every page. When the findings
    /// span more than one page, a wrapping row shows the listed range and total with Previous
    /// and Next page buttons, published as `board_drc:{view}:page:previous` and `:next`; they are
    /// disabled at the ends and while a check is running. A focused finding that can be waived
    /// offers `board_drc:{view}:waive`; the waived findings and stale waivers follow the findings.
    pub(super) fn show(
        &mut self,
        ui: &Ui,
        area: Rect,
        session: &pcbcraft_engine::Session,
        board: Option<BoardTarget>,
        unit: units::Unit,
        view: crate::ViewId,
    ) -> Action {
        self.manual_fold = false;
        let previous_fold_controls = std::mem::take(&mut self.fold_controls);
        let previous_fold_viewport = self.fold_viewport.take();
        if !self.open {
            surrender_vanished_fold_focus(ui.ctx(), previous_fold_viewport, &previous_fold_controls, &self.fold_controls);
            let cancel_deferred_frame = self.deferred_frame_hint;
            self.panel.cancel_drag();
            self.rect = Rect::NOTHING;
            self.clear_focus_hints();
            return if cancel_deferred_frame { Action::Close { cancel_deferred_frame: true } } else { Action::None };
        }
        if self.collapsed {
            self.reveal = None;
        }
        let mut action = Action::None;
        let mut close = false;
        let mut cancel_deferred_frame = false;
        let short = area.height() < 300. || self.lower_strip(self.canvas).is_some();
        let mut panel = std::mem::take(&mut self.panel);
        let summary = self.result.as_ref().filter(|ran| ran.current(session, board)).map(|ran| Self::report_summary(&ran.report));
        let has_report = summary.is_some();
        let collapsed_summary = if self.collapsed { self.collapsed_summary_candidates(board, session) } else { Vec::new() };
        let id = ui.scope_id().with("board_drc");
        let (rect, collapse, header_close) = panel.show_responsive(
            ui,
            id,
            "DRC",
            self.canvas,
            area,
            self.collapsed,
            344.,
            "board_drc:collapse",
            summary,
            &collapsed_summary,
            |ui, max_body| {
                pcbcraft_chrome::workspace::describe_scroll_viewport(ui);
                let body_top = ui.next_widget_position().y;
                let compact = max_body < 180.;
                let short = short || compact;
                let inline_actions = compact && has_report && !self.waiting && !self.live;
                let mut live = self.live;
                let caption = if self.live { "Run full check" } else { "Run again" };
                let actions = |ui: &mut Ui, action: &mut Action, close: &mut bool, live: &mut bool| {
                    if controls::button(ui, caption).clicked() {
                        *action = Action::Rerun;
                    }
                    if controls::button(ui, "Close").clicked() {
                        *close = true;
                    }
                    controls::checkbox(ui, live, "Live checks");
                };
                let mut selected = self.selected;
                if !inline_actions {
                    // Share the action row with the monitor toggle, wrapping only when the controls
                    // cannot fit, so the first finding stays reachable in short panes.
                    ui.horizontal_wrapped(|ui| {
                        if self.pending() && controls::button(ui, "Cancel check").clicked() {
                            cancel_deferred_frame |= self.cancel();
                            live = self.live;
                        }
                        actions(ui, &mut action, &mut close, &mut live);
                    });
                    if live {
                        ui.horizontal_wrapped(|ui| {
                            controls::checkbox(ui, &mut selected.clearance, "Copper clearance");
                            controls::checkbox(ui, &mut selected.outline, "Board outline and edges");
                            controls::checkbox(ui, &mut selected.courtyards, "Courtyard overlap");
                            controls::checkbox(ui, &mut selected.silkscreen, "Silkscreen");
                            controls::checkbox(ui, &mut selected.holes, "Hole spacing");
                        });
                        let note = if selected.any() { "Other checks run only in a full check." } else { "Select at least one live check." };
                        ui.label(shell::dim(note));
                    }
                    cancel_deferred_frame |= self.configure_live(live, selected);
                }
                if self.waiting {
                    if let Some(progress) = self.queue.progress_for(self.generation) {
                        ui.label(progress.stage);
                        let fraction = progress.completed as f32 / progress.total.max(1) as f32;
                        pcbcraft_chrome::controls::progress(ui, "drc", fraction);
                    }
                } else if let Some(notice) = &self.notice {
                    ui.label(shell::dim(notice));
                }
                let Some(ran) = self.result.as_ref().filter(|ran| ran.current(session, board)) else {
                    if !self.waiting && self.notice.is_none() {
                        ui.label(shell::dim("Not run"));
                    }
                    if self.filter_section(ui, "Finding filters", view) {
                        action = self.apply_filters();
                    }
                    return;
                };
                let report = &ran.report;
                let filter = &report.review.filter;
                let count = filter.kinds.len() + filter.nets.len() + filter.severities.len();
                let header = if count == 0 { "Finding filters".to_owned() } else { format!("Finding filters ({count})") };
                // Keep the first row reachable even when a split pane only has room for
                // the summary and navigation. The card itself scrolls to the controls.
                if !short && self.filter_section(ui, &header, view) {
                    action = self.apply_filters();
                }
                let Some(ran) = &self.result else { return };
                let report = &ran.report;
                let mut rules = format!(
                    "Clearance {} · track ≥ {} · edge {} · ring ≥ {}",
                    units::label(report.rules.clearance_nm, unit),
                    units::label(report.rules.min_track_width_nm, unit),
                    units::label(report.rules.edge_clearance_nm, unit),
                    units::label(report.rules.min_annular_ring_nm, unit),
                );
                for (name, value) in [
                    ("hole to hole", report.hole_spacing.hole_to_hole_nm),
                    ("hole to copper", report.hole_spacing.hole_to_copper_nm),
                    ("mask sliver", report.solder_mask.min_mask_sliver_nm),
                ] {
                    if let Some(value) = value {
                        rules.push_str(&format!(" · {name} ≥ {}", units::label(value, unit)));
                    }
                }
                let details = |ui: &mut Ui| {
                    pcbcraft_chrome::controls::named_collapsing_unindented(
                        ui,
                        "drc_details",
                        "Details",
                        false,
                        None,
                        format!("board_drc:{}:details", view.0),
                        |ui| {
                            ui.label(shell::dim(format!("Revision {}", ran.source.revision())));
                            let summary: Vec<_> =
                                report.review.overall.counts.iter().map(|(kind, count)| format!("{count} {}", label(*kind).to_lowercase())).collect();
                            if !summary.is_empty() {
                                ui.label(format!("Overall: {}", summary.join(", ")));
                            }
                            ui.label(shell::dim(&rules));
                        },
                    );
                };
                if !short {
                    details(ui);
                }
                if report.offset > 0 || report.next_offset.is_some() {
                    let pageable = !self.pending();
                    ui.horizontal_wrapped(|ui| {
                        ui.label(page_range(report));
                        let previous = pcbcraft_chrome::controls::named_button(
                            ui,
                            pageable && !ran.trail.is_empty(),
                            "Previous page",
                            format!("board_drc:{}:page:previous", view.0),
                        );
                        if previous.clicked() {
                            self.restoring = false;
                            self.destination = None;
                            self.reveal = None;
                            let mut trail = ran.trail.clone();
                            trail.pop();
                            action = Action::Page { trail };
                        }
                        let next = pcbcraft_chrome::controls::named_button(
                            ui,
                            pageable && report.next.is_some(),
                            "Next page",
                            format!("board_drc:{}:page:next", view.0),
                        );
                        if next.clicked()
                            && let Some(cursor) = &report.next
                        {
                            self.restoring = false;
                            self.destination = None;
                            self.reveal = None;
                            action = Action::Page { trail: ran.trail.iter().cloned().chain([cursor.clone()]).collect() };
                        }
                    });
                }
                let enabled = !self.pending() && report.total > 0;
                let mut scroll_to = None;
                ui.horizontal_wrapped(|ui| {
                    let previous = controls::enabled_button(ui, enabled, "Previous").on_hover_text("Previous finding");
                    let position = self.focus.map_or(0, |index| index + 1);
                    if report.total == 0 {
                        ui.label(format!("0 matching of {} total", report.review.overall.total));
                    } else {
                        ui.label(format!("{position} of {}", report.total));
                        if !compact {
                            ui.label(format!("matches · {} total", report.review.overall.total));
                        }
                    }
                    let next = controls::enabled_button(ui, enabled, "Next").on_hover_text("Next finding");
                    if inline_actions {
                        actions(ui, &mut action, &mut close, &mut live);
                    }
                    if !enabled || !matches!(action, Action::None) || live != self.live {
                        return;
                    }
                    let back = previous.clicked();
                    let forward = next.clicked();
                    let target = self.destination.take().or_else(|| {
                        if !back && !forward {
                            return None;
                        }
                        self.restoring = false;
                        step_index(self.focus, report.offset, report.violations.len(), report.total, !back)
                    });
                    let Some(index) = target else { return };
                    if let Some(row) = index.checked_sub(report.offset).and_then(|i| report.violations.get(i)) {
                        self.waiver = None;
                        self.reveal_waiver = 0;
                        scroll_to = Some(index);
                        self.reveal = Some(Reveal { index, awaiting_focus: true, scroll_inner: false, remaining: REVEAL_FRAMES, clicked: false });
                        action = Action::Focus { at: row.at, board: ran.source.target(), index };
                    } else {
                        // A backwards wrap from the first page may not have a last-page cursor
                        // yet. Follow one bounded request at a time until that row is listed.
                        let mut trail = ran.trail.clone();
                        if index < report.offset {
                            // The fixed-size cursor pages already include the route back to a
                            // changed measurement, even if the search ended several pages later.
                            trail.truncate(index / report.limit);
                        } else if let Some(next) = &report.next {
                            trail.push(next.clone());
                        } else {
                            return;
                        }
                        self.reveal = None;
                        self.destination = Some(index);
                        action = Action::Page { trail };
                    }
                });
                let stale_reveal = scroll_to.is_none()
                    && self.reveal.is_some_and(|reveal| reveal.awaiting_focus || self.waiting || self.focus != Some(reveal.index));
                if close || stale_reveal || live != self.live || !matches!(action, Action::None | Action::Focus { .. }) {
                    self.reveal = None;
                }
                // Keep the controls still when a new selection replaces a framing hint.
                if let Some(hint) = &self.hidden_layers_hint {
                    ui.label(shell::dim(hint));
                }
                if self.deferred_frame_hint {
                    ui.label(shell::dim(NARROW_PANE_HINT));
                }
                // In very short columns put bulk actions below the list so the heading and
                // first row can still be used without scrolling the containing card.
                if !compact && group_controls(ui, report, view, &mut self.folded, &mut self.fold_controls) {
                    self.manual_fold = true;
                    self.reveal = None;
                    self.reveal_waiver = 0;
                }
                // Manual page turns and new filters start at the first row, even after
                // stepping backwards scrolled this page to its last finding. Size the inner
                // scroll area from the card's maximum body height, not its drawn height, which
                // shrinks with the list, and never make it taller than the visible card.
                let outer_clip = ui.clip_rect();
                let controls_height = (ui.next_widget_position().y - body_top).max(0.);
                let viewport_cap = if outer_clip.height() > 0. { outer_clip.height().min(max_body) } else { max_body };
                let floor = 96.0_f32.min(viewport_cap);
                let list_height = (max_body - controls_height - 4.).max(floor).min(viewport_cap);
                let mut list = egui::ScrollArea::vertical()
                    .id_salt("board_drc_list")
                    .min_scrolled_height(list_height)
                    .max_height(list_height)
                    .auto_shrink([false, true]);
                if std::mem::take(&mut self.reset_scroll) && scroll_to.is_none() {
                    list = list.vertical_scroll_offset(0.);
                }
                let post_reveal = if scroll_to.is_none() { self.reveal } else { None };
                let shown = list.show(ui, |ui| {
                    pcbcraft_chrome::workspace::describe_scroll_viewport(ui);
                    let mut target_row = None;
                    // The checker orders by kind first. Advance past hidden slices too: neither
                    // automation nor a waiver may acquire a different absolute row on folding.
                    let mut start = report.offset;
                    for group in report.violations.chunk_by(|a, b| a.kind == b.kind) {
                        let kind = group[0].kind;
                        let indices = start..start + group.len();
                        start = indices.end;
                        // Only an actual focus action reveals a group, never a cursor en route
                        // to a bookmark or a selection retained from a previous frame.
                        if scroll_to.is_some_and(|index| indices.contains(&index)) {
                            self.folded.remove(&kind);
                        }
                        let title = group_title(kind, group.len(), report.counts[&kind]);
                        let handle = format!("board_drc:{}:group:{kind:?}", view.0);
                        let open = !self.folded.contains(&kind);
                        let heading = controls::disclosure_heading(ui, handle, &title, open);
                        self.fold_controls.push(heading.id);
                        if heading.clicked() {
                            self.manual_fold = true;
                            self.reveal = None;
                            self.reveal_waiver = 0;
                            if !self.folded.remove(&kind) {
                                self.folded.insert(kind);
                            }
                        }
                        if self.folded.contains(&kind) {
                            if post_reveal.is_some_and(|reveal| indices.contains(&reveal.index)) {
                                self.reveal = None;
                            }
                            continue;
                        }
                        for (index, violation) in indices.zip(group) {
                            let text = format!("{} · {}", label(violation.kind), violation.message);
                            let handle = format!("board_drc:{}:finding:{index}", view.0);
                            let row = ui
                                .push_id(&handle, |ui| {
                                    ui.add_enabled(!self.waiting, egui::Button::selectable(self.focus == Some(index), text).wrap())
                                })
                                .inner;
                            automation::publish(ui, &row, handle);
                            if scroll_to == Some(index) {
                                // Settle both nested viewports without spending the correction
                                // passes waiting for time-based scroll animations.
                                row.scroll_to_me_animation(Some(egui::Align::Center), egui::style::ScrollAnimation::none());
                                target_row = Some(row.rect);
                            }
                            if row.clicked() && !self.waiting {
                                self.restoring = false;
                                self.destination = None;
                                self.reveal =
                                    Some(Reveal { index, awaiting_focus: true, scroll_inner: false, remaining: REVEAL_FRAMES, clicked: true });
                                self.focus = Some(index);
                                self.waiver = None;
                                self.reveal_waiver = 0;
                                action = Action::Focus { at: violation.at, board: ran.source.target(), index };
                            }
                            let mut bounds = row.rect;
                            if self.focus == Some(index) && violation.can_be_waived() {
                                let button = controls::named_button(ui, !self.waiting, "Waive…", format!("board_drc:{}:waive", view.0));
                                let both = bounds.union(button.rect);
                                if post_reveal.is_some_and(|reveal| reveal.clicked) && both.height() <= list_height {
                                    bounds = both;
                                }
                                if button.clicked() {
                                    action = Action::Waive { index };
                                }
                            }
                            if let Some(reveal) = post_reveal
                                && reveal.index == index
                                && self.reveal.is_some()
                            {
                                if reveal.scroll_inner {
                                    ui.scroll_to_rect_animation(bounds, Some(egui::Align::Center), egui::style::ScrollAnimation::none());
                                }
                                target_row = Some(bounds);
                            }
                        }
                    }
                    let usable = !self.waiting;
                    let before = self.waiver;
                    let reveal = self.reveal_waiver > 0;
                    let (picked, waiver_clicked, remove_button) =
                        crate::board_waivers::lists(ui, report, ran.source.target(), usable, view.0, &mut self.waiver, reveal);
                    if waiver_clicked {
                        self.reveal_waiver = REVEAL_FRAMES;
                    } else if self.reveal_waiver > 0 {
                        self.reveal_waiver -= 1;
                    }
                    // Selecting any waiver row, stale ones included, ends the finding's focus and its Waive… control.
                    if picked.is_some() || self.waiver != before {
                        self.focus = None;
                        self.bookmark = None;
                        self.restoring = false;
                        self.reveal = None;
                    }
                    if let Some(picked) = picked {
                        action = picked;
                    }
                    (target_row, remove_button)
                });
                let (target_row, remove_button) = shown.inner;
                // The list consumes its own scroll request, so bring the button's part of the
                // list into the card's view as well.
                if let Some(button) = remove_button {
                    if vertically_visible(button, shown.inner_rect) && !vertically_visible(button, outer_clip) {
                        ui.scroll_to_rect_animation(button, None, egui::style::ScrollAnimation::none());
                    }
                    ui.ctx().request_repaint();
                }
                if close || !matches!(action, Action::None | Action::Focus { .. }) {
                    self.reveal = None;
                }
                if scroll_to.is_some() {
                    if let Some(row_rect) = target_row {
                        let inner_fits = shown.inner_rect.height() <= outer_clip.height() + 0.5;
                        let target = if inner_fits || !vertically_visible(row_rect, shown.inner_rect) { shown.inner_rect } else { row_rect };
                        if !vertically_visible(target, outer_clip) {
                            ui.scroll_to_rect_animation(target, Some(egui::Align::Center), egui::style::ScrollAnimation::none());
                        }
                    }
                } else if let Some(mut reveal) = self.reveal
                    && !reveal.awaiting_focus
                {
                    if let Some(row_rect) = target_row {
                        let inner_ok = vertically_visible(row_rect, shown.inner_rect);
                        let inner_fits = shown.inner_rect.height() <= outer_clip.height() + 0.5;
                        let outer_aligned = !inner_fits || vertically_visible(shown.inner_rect, outer_clip);
                        let outer_ok = vertically_visible(row_rect, outer_clip.intersect(shown.inner_rect)) && outer_aligned;
                        let visible = inner_ok && outer_ok;
                        if visible && !reveal.clicked {
                            self.reveal = None;
                        } else {
                            // Only scroll the inner list once its viewport sits inside the outer
                            // clip; otherwise egui scrolls against the clipped outer bounds.
                            reveal.scroll_inner = !inner_ok && outer_aligned;
                            let target = if inner_fits || !inner_ok { shown.inner_rect } else { row_rect };
                            if !visible && !vertically_visible(target, outer_clip) {
                                ui.scroll_to_rect_animation(target, Some(egui::Align::Center), egui::style::ScrollAnimation::none());
                            }
                            if reveal.remaining > 1 {
                                reveal.remaining -= 1;
                                self.reveal = Some(reveal);
                                ui.ctx().request_repaint();
                            } else {
                                self.reveal = None;
                            }
                        }
                    } else {
                        self.reveal = None;
                    }
                }
                if compact && group_controls(ui, report, view, &mut self.folded, &mut self.fold_controls) {
                    self.manual_fold = true;
                    self.reveal = None;
                    self.reveal_waiver = 0;
                }
                if short {
                    details(ui);
                    if self.filter_section(ui, &header, view) {
                        action = self.apply_filters();
                    }
                }
                if inline_actions {
                    cancel_deferred_frame |= self.configure_live(live, selected);
                }
            },
        );
        self.panel = panel;
        self.rect = rect;
        if collapse {
            self.collapsed = !self.collapsed;
            self.reveal = None;
        }
        if close || header_close || self.collapsed {
            self.fold_controls.clear();
        } else if !self.fold_controls.is_empty() {
            self.fold_viewport = Some(ui.ctx().viewport_id());
        }
        surrender_vanished_fold_focus(ui.ctx(), previous_fold_viewport, &previous_fold_controls, &self.fold_controls);
        if close || header_close {
            self.panel.cancel_drag();
            if !self.valid_net() {
                self.net.clear();
            }
            self.bookmark = None;
            self.restoring = false;
            self.reveal_waiver = 0;
            cancel_deferred_frame |= self.deferred_frame_hint;
            cancel_deferred_frame |= self.cancel();
            self.clear_focus_hints();
            self.focus = None;
            self.destination = None;
            self.open = false;
            self.rect = Rect::NOTHING;
            action = Action::Close { cancel_deferred_frame };
        } else if cancel_deferred_frame && matches!(action, Action::None) {
            action = Action::Cancel { cancel_deferred_frame: true };
        }
        action
    }
}

/// The listed range and total of a paged report, such as "1001–2000 of 2500 findings", counted
/// from one. A page past the last finding names only the total.
fn page_range(report: &Report) -> String {
    match report.violations.len() {
        0 => format!("{} findings", report.total),
        listed => format!("{}–{} of {} findings", report.offset + 1, report.offset + listed, report.total),
    }
}

/// Resolve a finding's reported addresses on `board` into an editing selection. Footprint IDs,
/// pads and mechanical openings select their owning footprint; track, circular track, via, zone
/// and board graphic UUIDs select those objects. Unknown or malformed addresses are skipped, so a
/// finding never selects unrelated objects.
fn finding_selection(items: &[String], board: BoardView<'_>) -> BoardSelection {
    let mut selection = BoardSelection::default();
    let mut ids = BTreeSet::new();
    for item in items {
        let owner = item.split_once(':').map_or(item.as_str(), |(owner, _)| owner);
        // A canonical placement lookup, without resolving footprint geometry.
        if board.footprint_locked(owner).is_some() {
            selection.footprints.insert(owner.to_owned());
        } else if let Ok(id) = Uuid::parse_str(item) {
            ids.insert(id);
        }
    }
    if ids.is_empty() {
        return selection;
    }
    selection.tracks = board.tracks().iter().map(|track| track.id).filter(|id| ids.contains(id)).collect();
    selection.arcs = board.arc_tracks().iter().map(|arc| arc.id).filter(|id| ids.contains(id)).collect();
    selection.vias = board.vias().iter().map(|via| via.id).filter(|id| ids.contains(id)).collect();
    selection.zones = board.zones().iter().map(|zone| zone.id).filter(|id| ids.contains(id)).collect();
    selection.drawings = board.drawings_for_ids(&ids).into_iter().map(|drawing| drawing.id).collect();
    selection
}

/// Record hidden copper layer IDs for one pad when none of its effective copper lands are
/// visible, using the same per-layer override/default rule as [`PadView::copper_land_on`].
fn record_hidden_pad(
    pad: &PadView,
    board: BoardView<'_>,
    hidden: &BTreeSet<String>,
    copper_layers: &[Uuid],
    all_copper_hidden: bool,
    hidden_ids: &mut BTreeSet<Uuid>,
) {
    match &pad.copper_layers {
        Some(CopperLayers::Resolved { layers: pad_layers, .. }) => {
            let mut hidden_land_layers = Vec::new();
            for &id in pad_layers {
                if pad.copper_land_on(id).is_some() {
                    if hidden.contains(&id.to_string()) {
                        hidden_land_layers.push(id);
                    } else {
                        return;
                    }
                }
            }
            hidden_ids.extend(hidden_land_layers);
        }
        Some(CopperLayers::Unconfigured { .. }) => {}
        None if !crate::board_canvas::pad_visible(pad, board, hidden) && all_copper_hidden => {
            hidden_ids.extend(copper_layers.iter().copied());
        }
        None => {}
    }
}

/// Record hidden technical layer IDs for one footprint graphic/courtyard item when every matching
/// board layer for its `(purpose, side)` is currently hidden.
fn record_hidden_technical(purpose: GraphicPurpose, side: Side, layers: &[Layer], hidden: &BTreeSet<String>, hidden_ids: &mut BTreeSet<Uuid>) {
    let target = match purpose {
        GraphicPurpose::Fabrication => LayerPurpose::Fabrication,
        GraphicPurpose::Silkscreen => LayerPurpose::Silkscreen,
        GraphicPurpose::Courtyard => LayerPurpose::Courtyard,
    };
    let matching: Vec<Uuid> =
        layers.iter().filter(|layer| layer.purpose == target && (layer.side == Some(side) || layer.side.is_none())).map(|layer| layer.id).collect();
    if !matching.is_empty() && matching.iter().all(|id| hidden.contains(&id.to_string())) {
        hidden_ids.extend(matching);
    }
}

/// Collect the display names of currently hidden layers containing any resolved object from a
/// finding's reported addresses, in the Layers panel's deterministic stackup and group order.
/// Tracks, arc tracks, zones and drawings check their own layer; pads (`owner:pad`) check their
/// effective copper lands via [`PadView::copper_land_on`]; bare footprint IDs check every pad,
/// technical/courtyard graphic and user graphic on the footprint; vias count as hidden only when
/// every copper layer on the board is hidden.
fn finding_hidden_layers(items: &[String], board: BoardView<'_>, hidden: &BTreeSet<String>) -> Vec<String> {
    if hidden.is_empty() || items.is_empty() {
        return Vec::new();
    }
    let mut owner_ids = BTreeSet::new();
    let mut whole_owners = BTreeSet::new();
    let mut owner_pads: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut ids = BTreeSet::new();
    for item in items {
        if let Some((owner, suffix)) = item.split_once(':') {
            if board.footprint_locked(owner).is_some()
                && !suffix.starts_with("slot:")
                && !suffix.starts_with("np_slot:")
                && !suffix.starts_with("hole:")
                && !suffix.starts_with("npth:")
            {
                owner_ids.insert(owner.to_owned());
                owner_pads.entry(owner).or_default().push(suffix);
            }
        } else if board.footprint_locked(item).is_some() {
            owner_ids.insert(item.clone());
            whole_owners.insert(item.as_str());
        } else if let Ok(id) = Uuid::parse_str(item) {
            ids.insert(id);
        }
    }
    let layers = crate::board_panels::ordered_layers(board);
    let copper_layers: Vec<Uuid> = layers.iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
    let all_copper_hidden = !copper_layers.is_empty() && copper_layers.iter().all(|id| hidden.contains(&id.to_string()));
    let mut hidden_ids = BTreeSet::new();
    if !owner_ids.is_empty() {
        let configured = board.setup().is_some();
        for footprint in board.footprints_for_ids(&owner_ids) {
            if whole_owners.contains(footprint.id.as_str()) {
                for pad in &footprint.pads {
                    record_hidden_pad(pad, board, hidden, &copper_layers, all_copper_hidden, &mut hidden_ids);
                }
                if configured {
                    for graphic in &footprint.graphics {
                        record_hidden_technical(graphic.purpose, graphic.side, &layers, hidden, &mut hidden_ids);
                    }
                }
                for graphic in &footprint.user_graphics {
                    if hidden.contains(&graphic.layer.to_string()) {
                        hidden_ids.insert(graphic.layer);
                    }
                }
            } else {
                for pad_number in owner_pads.get(footprint.id.as_str()).into_iter().flatten() {
                    for pad in footprint.pads.iter().filter(|pad| pad.number == *pad_number) {
                        record_hidden_pad(pad, board, hidden, &copper_layers, all_copper_hidden, &mut hidden_ids);
                    }
                }
            }
        }
    }
    if !ids.is_empty() {
        for track in board.tracks().iter().filter(|track| ids.contains(&track.id)) {
            if hidden.contains(&track.layer.to_string()) {
                hidden_ids.insert(track.layer);
            }
        }
        for arc in board.arc_tracks().iter().filter(|arc| ids.contains(&arc.id)) {
            if hidden.contains(&arc.layer.to_string()) {
                hidden_ids.insert(arc.layer);
            }
        }
        for zone in board.zones().iter().filter(|zone| ids.contains(&zone.id)) {
            hidden_ids.extend(zone.layers.iter().copied().filter(|layer| hidden.contains(&layer.to_string())));
        }
        for drawing in board.drawings_for_ids(&ids) {
            if hidden.contains(&drawing.layer.to_string()) {
                hidden_ids.insert(drawing.layer);
            }
        }
        if all_copper_hidden && board.vias().iter().any(|via| ids.contains(&via.id)) {
            hidden_ids.extend(copper_layers.iter().copied());
        }
    }
    if hidden_ids.is_empty() {
        return Vec::new();
    }
    layers.into_iter().filter(|layer| hidden_ids.contains(&layer.id)).map(|layer| layer.name).collect()
}

/// Format the read-only hidden-layer cue for a finding's hidden layer names.
fn format_hidden_layers_hint(hidden_layers: &[String]) -> Option<String> {
    (!hidden_layers.is_empty()).then(|| format!("Finding includes objects on hidden layer(s): {}.", hidden_layers.join(", ")))
}

impl crate::PcbApp {
    /// Select the objects a report names in the active board view and frame them, or center on
    /// `at` when they have no drawable bounds. Filters, tools in use and hidden layers are
    /// treated as for a design check finding. A comparison that shows the earlier board returns to
    /// the current one, which the report describes. A view that shows another board is left alone.
    pub(super) fn focus_reported_items(&mut self, at: Point, board: BoardTarget, items: &[String]) {
        let Some(view) = self.session.project().and_then(|project| project.board_view(board)) else { return };
        if self.views.active.board.target != Some(board) {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.views.active.board.compare.leave_earlier();
        let mut editable = finding_selection(items, view);
        let bounds = self.views.active.camera.board_finding_bounds(view, items);
        let hidden = finding_hidden_layers(items, view, &self.views.active.board.hidden_layers);
        let filters = self.views.active.filters;
        let excluded = filters.retain_board(view, &mut editable);
        if !crate::board_clipboard::busy(&self.views.active.board) {
            self.select_board_items(editable);
            self.views.active.board.filter_hint = filters.excluded_hint(crate::editor_view::Workspace::Board, excluded);
        }
        // A frame that a design check finding still waited for is replaced by this one.
        self.views.active.board.drc.clear_deferred_frame_hint();
        let camera = &mut self.views.active.camera;
        if !bounds.is_finite() {
            camera.center_on(at);
        } else if !camera.frame_bounds(bounds) {
            camera.request_frame(bounds);
        }
        if !hidden.is_empty() {
            self.message = Some(format!("Shown objects are on hidden layers: {}.", hidden.join(", ")));
        }
    }

    /// Select a finding's objects in the active board view, which owns the results card, and
    /// frame their exact reported bounds with Zoom to selection's margin and zoom limits. The
    /// editable selection keeps only what the view's selection filters allow, with the click
    /// path's status hint naming any excluded categories; framing and the report highlight still
    /// cover every object. When bounded objects cannot be framed immediately because floating
    /// panels leave no uncovered canvas, queue a deferred frame request and show a narrow-view
    /// hint; center on the representative point only when the finding has no bounded geometry.
    /// Hidden layers involved in the finding are surfaced as a read-only cue without unhiding
    /// them. While a canvas tool owns the view the selection is left to that tool and only the
    /// camera moves. Peer views keep their cameras. A result that is out of date, addresses
    /// another board or was replaced is refused with a status message, leaving the camera and
    /// selection alone. `index` is the finding's global position in the canonical order; a
    /// position outside the listed page is refused the same way. A comparison that shows the
    /// earlier board returns to the current one. The project, its revision and
    /// history never change.
    pub(super) fn focus_drc_finding(&mut self, at: Point, board: BoardTarget, index: usize) {
        let source = self.views.active.id();
        let (resolved, bounds, hidden_layers) = match (
            self.views.active.board.target == Some(board),
            self.session.project().and_then(|project| project.board_view(board)),
            self.views.active.board.drc.finding_items(&self.session, board, index),
        ) {
            (true, Some(view), Some(items)) => (
                finding_selection(items, view),
                self.views.active.camera.board_finding_bounds(view, items),
                finding_hidden_layers(items, view, &self.views.active.board.hidden_layers),
            ),
            _ => {
                self.message = Some(OUT_OF_DATE.into());
                return;
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        self.views.active.board.compare.leave_earlier();
        if !crate::board_clipboard::busy(&self.views.active.board)
            && let Some(view) = self.session.project().and_then(|project| project.board_view(board))
        {
            // Framing and the highlight cover the whole finding; editing honours the filters.
            let mut editable = resolved;
            let filters = self.views.active.filters;
            let excluded = filters.retain_board(view, &mut editable);
            self.select_board_items(editable);
            self.views.active.board.filter_hint = filters.excluded_hint(crate::editor_view::Workspace::Board, excluded);
        }
        // The report highlight replaces the selection broadcast, so peers do not follow it.
        self.views.probe_drc_finding(source, board, index, &self.session);
        let camera = &mut self.views.active.camera;
        let deferred_frame = if bounds.is_finite() {
            if camera.frame_bounds(bounds) { false } else { camera.request_frame(bounds) }
        } else {
            camera.center_on(at);
            false
        };
        let hidden_hint = format_hidden_layers_hint(&hidden_layers);
        let hidden = self.views.active.board.hidden_layers.clone();
        self.views.active.board.drc.set_focus_hints(index, hidden_hint, &hidden, deferred_frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::Session;
    use serde_json::json;
    /// Include an empty report, a singleton, full pages and a short last page.
    #[test]
    fn stepping_visits_each_filtered_position_once_in_either_direction() {
        assert_eq!(step_index(None, 0, 0, 0, true), None);
        for total in [1, 2, 1000, 1001, 2105] {
            for forward in [false, true] {
                let mut focus = None;
                let mut offset = if forward { 0 } else { (total - 1) / 1000 * 1000 };
                for step in 0..=total {
                    focus = step_index(focus, offset, (total - offset).min(1000), total, forward);
                    let expected = if forward { step % total } else { total - 1 - step % total };
                    assert_eq!(focus, Some(expected));
                    offset = expected / 1000 * 1000;
                }
            }
        }
    }

    /// Reported addresses select only objects that exist on the board: unknown placements,
    /// malformed text and unknown UUIDs are skipped rather than matched to something else.
    #[test]
    fn finding_addresses_select_only_existing_objects() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let top =
            session.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.name == "Top").unwrap().id.to_string();
        let points = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_080_000, y_nm: 0 }];
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":points,"expected_revision":session.revision()}))
            .unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        let track = board.tracks()[0].id;
        let items = [track.to_string(), "footprint-999:1".into(), "not-an-address".into(), Uuid::from_u128(1).to_string()];
        let selection = finding_selection(&items, board);
        assert_eq!(selection, BoardSelection { tracks: BTreeSet::from([track]), ..Default::default() });
        assert!(finding_selection(&[], board).is_empty());
    }

    /// An edit invalidates live markers before polling, then refreshes only selected checks.
    #[test]
    fn live_markers_follow_selection_and_current_revision() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let top = session.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.name == "Top").unwrap().id;
        let outline = LiveChecks { outline: true, ..Default::default() };
        let mut view = crate::editor_view::EditorView::default();
        let drc = &mut view.board.drc;
        drc.open = true;
        drc.configure_live(true, outline);
        let finish = |drc: &mut Drc, session: &Session| {
            for _ in 0..100 {
                drc.poll(session, Some(target));
            }
            assert!(!drc.pending());
        };
        finish(drc, &session);
        assert_eq!(drc.status(Some(target), &session), "Live DRC: no selected findings");
        let points = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }];
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":50_000,"points":points,"expected_revision":session.revision()}))
            .unwrap();
        finish(drc, &session);
        assert_eq!(drc.markers(Some(target), &session).len(), 1);
        let generation = drc.generation;
        view.release_input();
        let drc = &mut view.board.drc;
        assert!(drc.live);
        assert_eq!(drc.selected, outline);
        assert_eq!(drc.markers(Some(target), &session).len(), 1);
        drc.poll(&session, Some(target));
        assert_eq!(drc.generation, generation);
        drc.request(&session, target, None, Filter::default()).unwrap();
        let requested = drc.generation;
        view.cancel_gesture();
        let drc = &mut view.board.drc;
        assert!(drc.pending());
        assert!(drc.live);
        finish(drc, &session);
        assert_eq!(drc.generation, requested);
        assert_eq!(drc.markers(Some(target), &session).len(), 1);
        // An unfocused window cancels gestures every frame; the live check must still finish
        // with one request for the new revision instead of restarting each frame.
        let points = [Point { x_nm: 0, y_nm: 1_000_000 }, Point { x_nm: 5_000_000, y_nm: 1_000_000 }];
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":50_000,"points":points,"expected_revision":session.revision()}))
            .unwrap();
        assert!(view.board.drc.markers(Some(target), &session).is_empty());
        let before = view.board.drc.generation;
        for _ in 0..100 {
            view.cancel_gesture();
            view.board.drc.poll(&session, Some(target));
        }
        let drc = &mut view.board.drc;
        assert!(!drc.pending());
        assert!(drc.live);
        assert_eq!(drc.generation, before.wrapping_add(1));
        assert_eq!(drc.markers(Some(target), &session).len(), 1);
        session.open_snapshot(session.snapshot().unwrap());
        assert!(drc.markers(Some(target), &session).is_empty());
        finish(drc, &session);
        assert_eq!(drc.markers(Some(target), &session).len(), 1);
        // Drafted filters wait for Apply, which refreshes the markers without leaving live checks.
        drc.net = "THIS_NET_DOES_NOT_EXIST".into();
        drc.poll(&session, Some(target));
        assert_eq!(drc.markers(Some(target), &session).len(), 1);
        assert!(matches!(drc.apply_filters(), Action::None));
        finish(drc, &session);
        assert!(drc.live);
        assert!(drc.markers(Some(target), &session).is_empty());
        assert_eq!(drc.report().unwrap().review.overall.total, 1);
        assert!(Drc::report_summary(drc.report().unwrap()).starts_with("Live checks not passed"));
        drc.net.clear();
        assert!(matches!(drc.apply_filters(), Action::None));
        finish(drc, &session);
        assert_eq!(drc.markers(Some(target), &session).len(), 1);
        drc.configure_live(true, LiveChecks { outline: false, courtyards: true, ..outline });
        assert!(drc.markers(Some(target), &session).is_empty());
        finish(drc, &session);
        assert_eq!(drc.status(Some(target), &session), "Live DRC: no selected findings");
        assert!(Drc::report_summary(drc.report().unwrap()).starts_with("Live checks clean"));
        drc.run(&session, target).unwrap();
        finish(drc, &session);
        assert!(!drc.live);
        assert!(drc.report().unwrap().total > 1);
    }

    const CAPACITY: &str = "Snapshot worker capacity reached; retry after a running job completes";

    /// Replace the current queued job with a deterministic failure from the same source.
    fn fail_in_flight(drc: &mut Drc, session: &Session, schedule_failure: Option<jobs::ScheduleFailure>, message: &str) {
        assert!(drc.waiting);
        let source = drc.queue.source().unwrap().clone();
        drc.queue.cancel();
        while drc.queue.poll().is_some() {}
        drc.finish_completion(
            session,
            Some(source.target()),
            jobs::Completion { id: drc.generation, source, report: Err(message.into()), schedule_failure, queue_wait_ns: 0, run_ns: 0 },
        );
    }

    /// A busy worker must not turn a failed page request into an automatic first-page refresh.
    #[test]
    fn live_page_failure_keeps_current_markers_and_allows_manual_retry() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let top = session.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.name == "Top").unwrap().id;
        // Four parallel tracks with a 50 µm gap give three adjacent clearance violations.
        for row in 0..4 {
            let y_nm = row * 250_000;
            let points = [Point { x_nm: 0, y_nm }, Point { x_nm: 5_000_000, y_nm }];
            session
                .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":200_000,"points":points,"expected_revision":session.revision()}))
                .unwrap();
        }
        let mut drc = Drc { open: true, page_limit: Some(1), ..Default::default() };
        drc.configure_live(true, LiveChecks { clearance: true, ..Default::default() });
        let finish = |drc: &mut Drc| {
            for _ in 0..100 {
                if !drc.poll(&session, Some(target)) {
                    break;
                }
            }
            assert!(!drc.pending());
        };
        finish(&mut drc);
        let first = drc.report().unwrap();
        assert_eq!(first.total, 3);
        let mut trail = vec![first.next.clone().unwrap()];
        drc.turn_page(&session, target, trail.clone()).unwrap();
        finish(&mut drc);
        let second = drc.report().unwrap();
        assert_eq!(second.offset, 1);
        trail.push(second.next.clone().unwrap());
        let markers = drc.markers(Some(target), &session);
        assert_eq!(markers.len(), 1);

        // Next page, then a backwards finding step to page one (an empty cursor trail).
        for (page, destination) in [(trail.clone(), None), (Vec::new(), Some(0))] {
            drc.destination = destination;
            drc.turn_page(&session, target, page).unwrap();
            let generation = drc.generation;
            fail_in_flight(&mut drc, &session, Some(jobs::ScheduleFailure::Capacity), CAPACITY);
            finish(&mut drc);
            assert_eq!(drc.generation, generation);
            assert_eq!(drc.notice.as_deref(), Some(CAPACITY));
            assert_eq!(drc.destination, None);
            assert_eq!(drc.report().unwrap().offset, 1);
            assert_eq!(drc.markers(Some(target), &session), markers);
        }
        drc.turn_page(&session, target, trail).unwrap();
        finish(&mut drc);
        assert_eq!(drc.report().unwrap().offset, 2);
        assert_eq!(drc.notice, None);
        assert!(drc.live);
    }

    /// Retryable worker-capacity failures schedule a bounded retry for the same board revision
    /// without permanently suppressing live checks; non-retryable and manual failures do not.
    #[test]
    fn live_checks_retry_bounded_after_retryable_scheduling_failure() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let top = session.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.name == "Top").unwrap().id;
        let outline = LiveChecks { outline: true, ..Default::default() };

        let mut drc = Drc { open: true, pause_queue: true, ..Default::default() };
        drc.configure_live(true, outline);

        // 1. A temporary capacity failure recovers on the same revision once capacity frees up.
        assert!(drc.poll(&session, Some(target)));
        let first_gen = drc.generation;
        fail_in_flight(&mut drc, &session, Some(jobs::ScheduleFailure::Capacity), CAPACITY);
        assert!(drc.live);
        assert!(drc.pending());
        assert_eq!(drc.live_retries, 1);
        assert_eq!(drc.live_retry_wait, Some(1));
        assert_eq!(drc.notice.as_deref(), Some(CAPACITY));
        assert!(drc.result.is_none());

        drc.pause_queue = false;
        for _ in 0..100 {
            if !drc.poll(&session, Some(target)) {
                break;
            }
        }
        assert!(!drc.pending());
        assert_eq!(drc.generation, first_gen.wrapping_add(1));
        assert!(drc.result.is_some());
        assert_eq!(drc.notice, None);
        assert_eq!(drc.live_retries, 0);
        assert_eq!(drc.live_retry_wait, None);
        assert!(!drc.poll(&session, Some(target)));

        // 2. Persistent capacity failures are strictly bounded by MAX_LIVE_RETRIES with backoff.
        let points = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }];
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":50_000,"points":points,"expected_revision":session.revision()}))
            .unwrap();
        drc.pause_queue = true;
        assert!(drc.poll(&session, Some(target)));
        fail_in_flight(&mut drc, &session, Some(jobs::ScheduleFailure::Capacity), CAPACITY);
        for retry in 1..=MAX_LIVE_RETRIES {
            let expected_wait = 1u16 << (retry - 1);
            assert_eq!(drc.live_retries, retry);
            assert_eq!(drc.live_retry_wait, Some(expected_wait));
            let before = drc.generation;
            let mut polls = 0u16;
            while !drc.waiting {
                assert!(drc.poll(&session, Some(target)));
                polls += 1;
                assert!(polls <= expected_wait);
            }
            assert_eq!(polls, expected_wait);
            assert_eq!(drc.generation, before.wrapping_add(1));
            fail_in_flight(&mut drc, &session, Some(jobs::ScheduleFailure::Capacity), CAPACITY);
        }
        assert!(drc.live);
        assert!(!drc.pending());
        assert_eq!(drc.live_retries, MAX_LIVE_RETRIES);
        assert_eq!(drc.live_retry_wait, None);
        assert_eq!(drc.notice.as_deref(), Some(CAPACITY));
        let exhausted_gen = drc.generation;
        assert!(!drc.poll(&session, Some(target)));
        assert_eq!(drc.generation, exhausted_gen);

        // A later edit resets retry state and resumes live monitoring.
        let points = [Point { x_nm: 0, y_nm: 1_000_000 }, Point { x_nm: 5_000_000, y_nm: 1_000_000 }];
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":50_000,"points":points,"expected_revision":session.revision()}))
            .unwrap();
        drc.pause_queue = false;
        for _ in 0..100 {
            if !drc.poll(&session, Some(target)) {
                break;
            }
        }
        assert!(!drc.pending());
        assert_eq!(drc.live_retries, 0);
        assert_eq!(drc.live_retry_wait, None);
        assert_eq!(drc.markers(Some(target), &session).len(), 1);

        // 3. Non-retryable failures keep the attempt marker and never auto-retry.
        let points = [Point { x_nm: 0, y_nm: 2_000_000 }, Point { x_nm: 5_000_000, y_nm: 2_000_000 }];
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":50_000,"points":points,"expected_revision":session.revision()}))
            .unwrap();
        drc.pause_queue = true;
        assert!(drc.poll(&session, Some(target)));
        let non_retry_gen = drc.generation;
        fail_in_flight(&mut drc, &session, None, "Snapshot worker stopped before completing");
        assert!(!drc.pending());
        assert_eq!(drc.live_retries, 0);
        assert_eq!(drc.live_retry_wait, None);
        assert_eq!(drc.notice.as_deref(), Some("Snapshot worker stopped before completing"));
        assert!(!drc.poll(&session, Some(target)));
        assert_eq!(drc.generation, non_retry_gen);

        // 4. Canceling while waiting on a scheduled retry stops live monitoring cleanly.
        let points = [Point { x_nm: 0, y_nm: 3_000_000 }, Point { x_nm: 5_000_000, y_nm: 3_000_000 }];
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":50_000,"points":points,"expected_revision":session.revision()}))
            .unwrap();
        assert!(drc.poll(&session, Some(target)));
        fail_in_flight(&mut drc, &session, Some(jobs::ScheduleFailure::Capacity), CAPACITY);
        assert!(drc.pending());
        drc.cancel();
        assert!(!drc.live);
        assert!(!drc.pending());
        assert_eq!(drc.live_retry_wait, None);
        assert!(!drc.poll(&session, Some(target)));

        // 5. Manual full checks do not auto-retry even on retryable scheduling failures.
        drc.run(&session, target).unwrap();
        let manual_gen = drc.generation;
        fail_in_flight(&mut drc, &session, Some(jobs::ScheduleFailure::Capacity), CAPACITY);
        assert!(!drc.live);
        assert!(!drc.pending());
        assert_eq!(drc.live_retry_wait, None);
        assert_eq!(drc.notice.as_deref(), Some(CAPACITY));
        assert!(!drc.poll(&session, Some(target)));
        assert_eq!(drc.generation, manual_gen);
    }

    /// A circular track is selected like a straight one, and the Tracks filter covers both.
    #[test]
    fn a_reported_circular_track_is_selected_under_the_tracks_filter() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let top = session.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.name == "Top").unwrap().id;
        let at = |x: i64, y: i64| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 };
        session
            .apply(
                pcbcraft_engine::board::radius_route::ROUTE_RADIUS,
                &json!({"board":target.board,"layer":top,"width_nm":250_000,"start":at(10, 10),"tangent":at(12, 10),"toward":at(15, 15),
                    "radius_nm":5_000_000,"dry_run":false,"expected_revision":session.revision()}),
            )
            .unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        let arc = board.arc_tracks()[0].id;
        let mut selection = finding_selection(&[arc.to_string()], board);
        assert_eq!(selection, BoardSelection { arcs: BTreeSet::from([arc]), ..Default::default() });
        let filters = crate::selection_filters::Filters { tracks: false, ..Default::default() };
        assert_eq!(filters.retain_board(board, &mut selection), ["tracks"]);
        assert!(selection.is_empty());
    }

    #[test]
    fn drc_folds_belong_to_one_physical_board_and_one_opening() {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let create = |session: &mut Session| {
            session.apply("pcb.create_board", &json!({"expected_revision":session.revision()})).unwrap();
            session.project().unwrap().board_target().unwrap()
        };
        let first = create(&mut session);
        let opening = session.history_root_revision();
        let mut drc = Drc::default();
        drc.run(&session, first).unwrap();
        drc.folded.insert(Kind::NoOutline);
        drc.cancel();
        drc.run(&session, first).unwrap();
        assert!(drc.folded.contains(&Kind::NoOutline));
        drc.cancel();

        // A new physical board in the same project must not inherit the old board's folds.
        session.apply("edit.undo", &json!({})).unwrap();
        let second = create(&mut session);
        assert_eq!(session.history_root_revision(), opening);
        assert_eq!(second.project, first.project);
        assert_ne!(second.board, first.board);
        drc.run(&session, second).unwrap();
        assert!(drc.folded.is_empty());
        drc.folded.insert(Kind::NoOutline);
        drc.cancel();

        // Conversely, reopening the same board must start expanded even with identical IDs.
        session.open_snapshot(session.snapshot().unwrap());
        assert_eq!(session.project().unwrap().board_target(), Some(second));
        drc.run(&session, second).unwrap();
        assert!(drc.folded.is_empty());
        drc.cancel();
    }

    /// Checks for separate views never share a completion generation or a report slot.
    #[test]
    fn independent_views_replacements_stale_edits_and_focus_cancellation() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let snapshot = session.snapshot().unwrap();
        let mut first = Drc::default();
        let mut second = Drc::default();
        first.run(&session, target).unwrap();
        second.run(&session, target).unwrap();
        first.cancel();
        for _ in 0..100 {
            first.poll(&session, Some(target));
            second.poll(&session, Some(target));
        }
        assert!(first.result.is_none());
        assert!(second.result.is_some());
        first.run(&session, target).unwrap();
        first.run(&session, target).unwrap();
        for _ in 0..100 {
            first.poll(&session, Some(target));
        }
        assert!(first.result.is_some());
        assert!(!first.pending());
        first.run(&session, target).unwrap();
        session.open_snapshot(snapshot);
        for _ in 0..100 {
            first.poll(&session, Some(target));
        }
        assert!(!first.pending());
        assert!(first.result.is_none());
        assert!(first.markers(Some(target), &session).is_empty());
        assert_eq!(first.notice.as_deref(), Some("Board changed; check discarded"));
    }
    /// Drill range findings carry distinct labels for plated pads, plated slots, non-plated holes,
    /// non-plated slots and vias in the GUI DRC presentation.
    #[test]
    fn drill_range_finding_labels_are_distinct() {
        assert_eq!(label(Kind::ViaDrill), "Via drill");
        assert_eq!(label(Kind::PlatedDrill), "Plated drill");
        assert_eq!(label(Kind::PlatedSlotWidth), "Plated slot width");
        assert_eq!(label(Kind::NonPlatedDrill), "Non-plated drill");
        assert_eq!(label(Kind::NonPlatedSlotWidth), "Non-plated slot width");
    }

    /// Check the label, focus pad addresses and marker before and after baseline initialization.
    #[test]
    fn jumper_nets_finding_shows_label_marker_and_focus_items() {
        assert_eq!(label(Kind::JumperNets), "Jumper joins nets");
        let manifest = json!({
            "format": pcbcraft_engine::library::LIBRARY_FORMAT,
            "id": "jumper-card",
            "name": "Jumper card",
            "license": "MIT OR Apache-2.0"
        });
        let footprint = json!({
            "format": "pcbcraft-footprint/14",
            "library": "jumper-card",
            "id": "jumper-2",
            "revision": 1,
            "name": "jumper-2",
            "license": "MIT OR Apache-2.0",
            "source": {"kind": "original", "reference": "test", "locator": "test"},
            "pads": [
                {
                    "number": "1",
                    "center": {"x_nm": -2_500_000, "y_nm": 0},
                    "width_nm": 1_000_000,
                    "height_nm": 1_000_000,
                    "rotation": 0,
                    "shape": "rectangle",
                    "copper": "component_side"
                },
                {
                    "number": "2",
                    "center": {"x_nm": 2_500_000, "y_nm": 0},
                    "width_nm": 1_000_000,
                    "height_nm": 1_000_000,
                    "rotation": 0,
                    "shape": "rectangle",
                    "copper": "component_side"
                }
            ],
            "graphics": [],
            "jumper_groups": [{"id": "j1", "pads": ["1", "2"]}]
        });
        let documents = json!({
            "library.json": manifest.to_string(),
            "footprints/jumper-2.json": footprint.to_string()
        });
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board": true})).unwrap();
        session.apply("library.load_source", &json!({"source": "jumper-card", "documents": documents})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
        session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
        let symbol = &session.project().unwrap().symbols()[0];
        let (component, pins) = (symbol.component_id(), symbol.pins());
        for (name, pin) in ["GND_A", "GND_B"].iter().zip(&pins) {
            session
                .apply(
                    pcbcraft_engine::net_labels::ADD,
                    &json!({"name": name, "style": "global", "x_nm": pin.x_nm, "y_nm": pin.y_nm, "expected_revision": session.revision()}),
                )
                .unwrap();
        }
        session
            .apply(
                pcbcraft_engine::ASSIGN_FOOTPRINT,
                &json!({"component": component, "library": "jumper-card", "definition": "jumper-2", "definition_revision": 1,
                    "mapping": {"1": "1", "2": "2"}, "expected_revision": session.revision()}),
            )
            .unwrap();
        session
            .apply(
                pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component": component, "x_nm": 10_000_000, "y_nm": 10_000_000, "expected_revision": session.revision()}),
            )
            .unwrap();
        let target = session.project().unwrap().board_target().unwrap();

        for accept in [false, true] {
            if accept {
                session.apply(pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision": session.revision()})).unwrap();
            }
            let mut drc = Drc::default();
            drc.run(&session, target).unwrap();
            for _ in 0..200 {
                drc.poll(&session, Some(target));
                if !drc.pending() {
                    break;
                }
            }
            assert!(!drc.pending());
            let ran = drc.result.as_ref().unwrap();
            assert_eq!(ran.report.counts.get(&Kind::JumperNets), Some(&1));
            let (index, finding) = ran.report.violations.iter().enumerate().find(|(_, v)| v.kind == Kind::JumperNets).unwrap();
            assert!(finding.message.contains("GND_A") && finding.message.contains("GND_B"));
            assert_eq!(finding.nets.len(), 2);
            let fp_id = session.project().unwrap().board_view(target).unwrap().footprints().next().unwrap().id;
            assert_eq!(drc.finding_items(&session, target, index), Some([format!("{fp_id}:1"), format!("{fp_id}:2")].as_slice()));
            assert!(drc.markers(Some(target), &session).iter().any(|&(at, focused)| at == finding.at && !focused));
        }
    }

    /// Mechanical opening addresses (`slot:N`, `np_slot:N`, `hole:N`, `npth:N`) and pad addresses
    /// frame only their referenced sub-feature, while bare footprints and out-of-range indices
    /// fall back to the whole footprint extent.
    #[test]
    fn board_finding_bounds_resolves_pads_openings_and_falls_back_cleanly() {
        use pcbcraft_engine::board::{definition::CircularNpth, slot::MechanicalSlot};
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let mut definition = (*session.libraries().footprint("basic-components", "resistor-0402", 4).unwrap()).clone();
        definition.format = "pcbcraft-footprint/21".into();
        definition.library = "parts-demo".into();
        definition.id = "openings-wide".into();
        definition.revision = 1;
        definition.pads[0].center = Point { x_nm: -20_000_000, y_nm: 0 };
        definition.pads[1].center = Point { x_nm: 20_000_000, y_nm: 0 };
        definition.non_plated_holes.push(CircularNpth {
            center: Point { x_nm: 0, y_nm: 15_000_000 },
            diameter_nm: 2_000_000,
            machining: Vec::new(),
            finished_hole: None,
        });
        definition.mechanical_slots.push(MechanicalSlot {
            center: Point { x_nm: 0, y_nm: -15_000_000 },
            width_nm: 1_000_000,
            length_nm: 4_000_000,
            rotation_mdeg: 0,
            mounting_mask: false,
            opposite_mask: false,
        });
        let documents = pcbcraft_engine::library::sources::Documents::from([
            ("library.json".into(), include_str!("../../../examples/native-parts/library.json").into()),
            ("footprints/openings-wide.json".into(), serde_json::to_string(&definition).unwrap()),
        ]);
        session.execute("library.load_source", &json!({"source":"openings-wide","documents":documents})).unwrap();
        session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let component = session.project().unwrap().components().next().unwrap().id();
        session
            .apply(
                pcbcraft_engine::ASSIGN_FOOTPRINT,
                &json!({
                    "component":component,"library":"parts-demo","definition":"openings-wide","definition_revision":1,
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
        let camera = crate::canvas_camera::Camera::board();

        let whole = camera.board_finding_bounds(board, std::slice::from_ref(&fp));
        let pad1 = camera.board_finding_bounds(board, &[format!("{fp}:1")]);
        let slot1 = camera.board_finding_bounds(board, &[format!("{fp}:slot:1")]);
        let np_slot1 = camera.board_finding_bounds(board, &[format!("{fp}:np_slot:1")]);
        let hole1 = camera.board_finding_bounds(board, &[format!("{fp}:hole:1")]);
        let npth1 = camera.board_finding_bounds(board, &[format!("{fp}:npth:1")]);
        assert!(pad1.is_finite() && pad1.width() < whole.width() / 4.0);
        assert!(slot1.is_finite() && slot1 == np_slot1 && slot1.height() < whole.height() / 4.0);
        assert!(hole1.is_finite() && hole1 == npth1 && hole1.height() < whole.height() / 4.0);
        assert!(slot1.contains(camera.screen(Point { x_nm: 0, y_nm: -15_000_000 }, Rect::ZERO)));
        assert!(hole1.contains(camera.screen(Point { x_nm: 0, y_nm: 15_000_000 }, Rect::ZERO)));
        for fallback in [format!("{fp}:99"), format!("{fp}:slot:0"), format!("{fp}:slot:2"), format!("{fp}:hole:2"), format!("{fp}:npth:2")] {
            assert_eq!(camera.board_finding_bounds(board, &[fallback]), whole);
        }
        assert!(!camera.board_finding_bounds(board, &[]).is_finite());
    }

    /// Hidden-layer detection reports tracks, arc tracks, zones, drawings, pads and vias (when
    /// all copper layers are hidden) in board layer order, omitting visible objects.
    #[test]
    fn finding_hidden_layers_covers_copper_pads_vias_and_graphics() {
        use pcbcraft_engine::board::arc::{ArcTrack, Direction, SET_ARCS};
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let layers = session.project().unwrap().board_view(target).unwrap().layers();
        let top = layers.iter().find(|layer| layer.name == "Top").unwrap().id;
        let bottom = layers.iter().find(|layer| layer.name == "Bottom").unwrap().id;
        let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let track_pts = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }];
        let outline_pts = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 10_000_000, y_nm: 0 }];
        session
            .apply(
                pcbcraft_engine::ADD_TRACKS,
                &json!({"layer":bottom.to_string(),"width_nm":250_000,"points":track_pts,"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                pcbcraft_engine::ADD_VIA,
                &json!({"at":{"x_nm":0,"y_nm":5_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &json!({"layer":outline.to_string(),"closed":false,"points":outline_pts,"expected_revision":session.revision()}),
            )
            .unwrap();
        let arc = ArcTrack {
            id: Uuid::from_u128(0xa11c),
            layer: bottom,
            width_nm: 250_000,
            center: Point { x_nm: 10_000_000, y_nm: 10_000_000 },
            start: Point { x_nm: 15_000_000, y_nm: 10_000_000 },
            end: Point { x_nm: 10_000_000, y_nm: 15_000_000 },
            direction: Direction::Clockwise,
        };
        session.apply(SET_ARCS, &json!({"board":target.board,"arcs":[arc],"expected_revision":session.revision()})).unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        let track_id = board.tracks()[0].id.to_string();
        let arc_id = board.arc_tracks()[0].id.to_string();
        let via_id = board.vias()[0].id.to_string();
        let drawing_id = board.drawings()[0].id.to_string();

        let only_bottom = BTreeSet::from([bottom.to_string()]);
        assert_eq!(finding_hidden_layers(std::slice::from_ref(&track_id), board, &only_bottom), vec!["Bottom"]);
        assert_eq!(finding_hidden_layers(&[arc_id], board, &only_bottom), vec!["Bottom"]);
        assert!(finding_hidden_layers(std::slice::from_ref(&via_id), board, &only_bottom).is_empty(), "via stays visible while Top is shown");
        let both_copper = BTreeSet::from([top.to_string(), bottom.to_string()]);
        assert_eq!(finding_hidden_layers(&[via_id], board, &both_copper), vec!["Top", "Bottom"]);
        let hidden_outline = BTreeSet::from([outline.to_string()]);
        assert_eq!(finding_hidden_layers(&[drawing_id], board, &hidden_outline), vec!["Board Outline"]);
        assert!(finding_hidden_layers(&[track_id], board, &BTreeSet::new()).is_empty());
    }

    /// Bare footprint IDs (such as courtyard overlap items) report hidden pad copper, technical
    /// graphic and courtyard layers in stackup/group order without altering qualified-pad checks.
    #[test]
    fn finding_hidden_layers_covers_bare_footprint_pads_graphics_and_courtyard() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        let documents = pcbcraft_engine::library::sources::Documents::from([
            ("library.json".into(), include_str!("../../../examples/native-parts/library.json").into()),
            ("footprints/resistor-0603.json".into(), include_str!("../../../examples/native-parts/footprints/resistor-0603.json").into()),
        ]);
        session.execute("library.load_source", &json!({"source":"resistor-0603","documents":documents})).unwrap();
        for x_nm in [0_i64, 10_000_000] {
            session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()})).unwrap();
            let component = session.project().unwrap().components().last().unwrap().id();
            session
                .apply(
                    pcbcraft_engine::ASSIGN_FOOTPRINT,
                    &json!({
                        "component":component,"library":"parts-demo","definition":"resistor-0603","definition_revision":1,
                        "mapping":{"1":"1","2":"2"},"expected_revision":session.revision()
                    }),
                )
                .unwrap();
            session
                .apply(
                    pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT,
                    &json!({"component":component,"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        session
            .apply(
                pcbcraft_engine::INITIALIZE_BOARD_SETUP,
                &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}),
            )
            .unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let (front_fp, back_fp) = {
            let board = session.project().unwrap().board_view(target).unwrap();
            let mut ids = board.footprint_ids();
            (ids.next().unwrap(), ids.next().unwrap())
        };
        session
            .apply(
                pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
                &json!({"footprint":back_fp,"x_nm":10_000_000,"y_nm":0,"rotation":0,"side":"back","expected_revision":session.revision()}),
            )
            .unwrap();

        let board = session.project().unwrap().board_view(target).unwrap();
        let layers = board.layers();
        let layer_id = |purpose: LayerPurpose, side: Option<Side>| {
            layers.iter().find(|layer| layer.purpose == purpose && layer.side == side).unwrap().id.to_string()
        };
        let bottom = layer_id(LayerPurpose::Copper, Some(Side::Back));
        let back_courtyard = layer_id(LayerPurpose::Courtyard, Some(Side::Back));
        let back_fab = layer_id(LayerPurpose::Fabrication, Some(Side::Back));
        let back_silk = layer_id(LayerPurpose::Silkscreen, Some(Side::Back));

        let hide_courtyard = BTreeSet::from([back_courtyard.clone()]);
        assert_eq!(finding_hidden_layers(std::slice::from_ref(&back_fp), board, &hide_courtyard), vec!["Back courtyard"]);
        assert!(finding_hidden_layers(std::slice::from_ref(&front_fp), board, &hide_courtyard).is_empty());
        assert!(
            finding_hidden_layers(&[format!("{back_fp}:1")], board, &hide_courtyard).is_empty(),
            "qualified pad addresses still check only pad copper"
        );

        let hide_bottom = BTreeSet::from([bottom.clone()]);
        assert_eq!(finding_hidden_layers(std::slice::from_ref(&back_fp), board, &hide_bottom), vec!["Bottom"]);
        assert_eq!(finding_hidden_layers(&[format!("{back_fp}:1")], board, &hide_bottom), vec!["Bottom"]);
        assert!(finding_hidden_layers(std::slice::from_ref(&front_fp), board, &hide_bottom).is_empty());

        let hide_all_back = BTreeSet::from([back_silk, bottom, back_courtyard, back_fab]);
        assert_eq!(
            finding_hidden_layers(std::slice::from_ref(&back_fp), board, &hide_all_back),
            vec!["Bottom", "Back courtyard", "Back fabrication", "Back silkscreen"]
        );
    }

    /// Pad framing uses `pad.copper_lands()` so a fully overridden default land is excluded while
    /// an inherited default land on another copper layer, drills and center fallbacks stay intact.
    #[test]
    fn board_finding_bounds_excludes_fully_overridden_default_pad_land() {
        use pcbcraft_engine::board::{
            definition::{CopperBinding, PadShape},
            padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
        };
        let rect_land = |size_nm| LayerFeature::Shape {
            land: OffsetLand {
                geometry: LandGeometry { width_nm: size_nm, height_nm: size_nm, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
                offset: Point { x_nm: 0, y_nm: 0 },
            },
        };

        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let mut definition = (*session.libraries().footprint("basic-components", "resistor-0402", 4).unwrap()).clone();
        definition.format = "pcbcraft-footprint/21".into();
        definition.library = "parts-demo".into();
        definition.id = "overridden-lands".into();
        definition.revision = 1;
        // Pad 1: SMD with a 10 mm default land completely replaced by a 0.5 mm mounting land.
        definition.pads[0].center = Point { x_nm: -10_000_000, y_nm: 0 };
        definition.pads[0].width_nm = 10_000_000;
        definition.pads[0].height_nm = 10_000_000;
        definition.pads[0].corner_radius_nm = 0;
        definition.pads[0].shape = PadShape::Rectangle;
        definition.pads[0].copper = CopperBinding::ComponentSide;
        definition.pads[0].pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: rect_land(500_000) }],
            ..PadStack::default()
        }));
        // Pad 2: Through-hole with a 4 mm default land inherited on Bottom and a 0.5 mm Top override.
        definition.pads[1].center = Point { x_nm: 10_000_000, y_nm: 0 };
        definition.pads[1].width_nm = 4_000_000;
        definition.pads[1].height_nm = 4_000_000;
        definition.pads[1].corner_radius_nm = 0;
        definition.pads[1].shape = PadShape::Rectangle;
        definition.pads[1].copper = CopperBinding::AllCopper;
        definition.pads[1].drill_nm = Some(300_000);
        definition.pads[1].pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: rect_land(500_000) }],
            ..PadStack::default()
        }));
        let documents = pcbcraft_engine::library::sources::Documents::from([
            ("library.json".into(), include_str!("../../../examples/native-parts/library.json").into()),
            ("footprints/overridden-lands.json".into(), serde_json::to_string(&definition).unwrap()),
        ]);
        session.execute("library.load_source", &json!({"source":"overridden-lands","documents":documents})).unwrap();
        session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let component = session.project().unwrap().components().next().unwrap().id();
        session
            .apply(
                pcbcraft_engine::ASSIGN_FOOTPRINT,
                &json!({
                    "component":component,"library":"parts-demo","definition":"overridden-lands","definition_revision":1,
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
        let fp = session.project().unwrap().board_view(target).unwrap().footprint_ids().next().unwrap();

        let board = session.project().unwrap().board_view(target).unwrap();
        let camera = crate::canvas_camera::Camera::board();
        let footprint = board.footprint(&fp).unwrap();
        let pad1_center = footprint.pads.iter().find(|pad| pad.number == "1").unwrap().center;
        let pad2_center = footprint.pads.iter().find(|pad| pad.number == "2").unwrap().center;

        let pad1_bounds = camera.board_finding_bounds(board, &[format!("{fp}:1")]);
        assert!(pad1_bounds.contains(camera.screen(Point { x_nm: pad1_center.x_nm + 200_000, y_nm: pad1_center.y_nm }, Rect::ZERO)));
        assert!(
            !pad1_bounds.contains(camera.screen(Point { x_nm: pad1_center.x_nm + 1_000_000, y_nm: pad1_center.y_nm }, Rect::ZERO)),
            "fully overridden 10 mm default land must not inflate 0.5 mm pad bounds"
        );

        let pad2_bounds = camera.board_finding_bounds(board, &[format!("{fp}:2")]);
        assert!(
            pad2_bounds.contains(camera.screen(Point { x_nm: pad2_center.x_nm + 1_900_000, y_nm: pad2_center.y_nm }, Rect::ZERO)),
            "through-hole pad still frames its inherited 4 mm opposite-layer default land"
        );

        // Omitting mounting copper on the SMD pad falls back to pad.center (not the 10 mm default).
        let mut pad1 = board.pad_properties(&fp, "1").unwrap().effective.clone();
        pad1.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
            mounting_mask: Some(rect_land(500_000)),
            ..PadStack::default()
        }));
        session.apply(SET_PAD_PROPERTIES, &json!({"footprint":fp,"pad":"1","properties":pad1,"expected_revision":session.revision()})).unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        let omitted_bounds = camera.board_finding_bounds(board, &[format!("{fp}:1")]);
        assert_eq!(omitted_bounds, Rect::from_pos(camera.screen(pad1_center, Rect::ZERO)));
    }

    /// Bare-footprint framing includes `footprint.user_graphics` expanded by stroke half-width so
    /// the camera frames assigned user artwork that the hidden-layer cue can report.
    #[test]
    fn bare_footprint_bounds_include_user_graphics_and_stroke_half_width() {
        let schematic = r#"(kicad_sch (version 20231120)
            (lib_symbols (symbol "Test:Guide" (property "Reference" "U")
                (symbol "Guide_1_1"
                    (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
            (symbol (lib_id "Test:Guide") (at 20 20 0) (unit 1) (property "Reference" "U1")))"#;
        let board = r#"(kicad_pcb (version 20260206)
            (footprint "Test:Guide" (layer "F.Cu") (at 0 0) (property "Reference" "U1")
                (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask"))
                (fp_line (start 10 0) (end 14 0) (stroke (width 1.0) (type solid)) (layer "Dwgs.User"))))"#;
        let imported = pcbcraft_engine::kicad_import::import(schematic, "Footprint artwork").unwrap();
        let imported = pcbcraft_engine::kicad_import::board::import(imported, board).unwrap();
        let mut session = Session::default();
        session.open_snapshot(imported.project);
        let target = session.project().unwrap().board_target().unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        let footprint = board.footprints().next().unwrap();
        let fp = footprint.id.clone();
        assert_eq!(footprint.user_graphics.len(), 1);
        let user_layer = footprint.user_graphics[0].layer;
        let user_layer_name = board.layers().into_iter().find(|layer| layer.id == user_layer).unwrap().name;

        let camera = crate::canvas_camera::Camera::board();
        let whole = camera.board_finding_bounds(board, std::slice::from_ref(&fp));
        let pad1 = camera.board_finding_bounds(board, &[format!("{fp}:1")]);

        // Centerline ends at x = 14 mm with 1.0 mm stroke (0.5 mm half-width -> x = 14.5 mm, y = ±0.5 mm).
        assert!(whole.contains(camera.screen(Point { x_nm: 14_500_000, y_nm: 500_000 }, Rect::ZERO)));
        assert!(whole.contains(camera.screen(Point { x_nm: 14_500_000, y_nm: -500_000 }, Rect::ZERO)));
        assert!(
            !whole.contains(camera.screen(Point { x_nm: 14_600_000, y_nm: 0 }, Rect::ZERO)),
            "extent should stop at the user graphic's stroke half-width"
        );
        assert!(
            !pad1.contains(camera.screen(Point { x_nm: 14_000_000, y_nm: 0 }, Rect::ZERO)),
            "pad-only framing still excludes distant user artwork"
        );

        let hide_user = BTreeSet::from([user_layer.to_string()]);
        assert_eq!(finding_hidden_layers(&[fp], board, &hide_user), vec![user_layer_name]);
    }

    /// A through-hole pad whose Top copper land is omitted only has copper on Bottom: hiding
    /// Bottom while Top stays shown reports Bottom in the hidden-layer cue, hiding only Top
    /// reports nothing, hiding both reports only Bottom, and ordinary pads without omissions keep
    /// their existing behavior.
    #[test]
    fn finding_hidden_layers_omitted_top_land_reports_hidden_bottom_copper() {
        use pcbcraft_engine::board::{
            definition::{CopperBinding, PadShape},
            padstack::{CopperOverride, CopperSelector, LayerFeature, PadStack, SET_PAD_PROPERTIES},
        };
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let mut definition = (*session.libraries().footprint("basic-components", "resistor-0402", 4).unwrap()).clone();
        definition.format = "pcbcraft-footprint/21".into();
        definition.library = "parts-demo".into();
        definition.id = "omitted-top-th".into();
        definition.revision = 1;
        for pad in &mut definition.pads {
            pad.width_nm = 1_600_000;
            pad.height_nm = 1_600_000;
            pad.corner_radius_nm = 0;
            pad.shape = PadShape::Circle;
            pad.copper = CopperBinding::AllCopper;
            pad.drill_nm = Some(800_000);
        }
        definition.pads[0].pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
            ..PadStack::default()
        }));
        let documents = pcbcraft_engine::library::sources::Documents::from([
            ("library.json".into(), include_str!("../../../examples/native-parts/library.json").into()),
            ("footprints/omitted-top-th.json".into(), serde_json::to_string(&definition).unwrap()),
        ]);
        session.execute("library.load_source", &json!({"source":"omitted-top-th","documents":documents})).unwrap();
        session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let component = session.project().unwrap().components().next().unwrap().id();
        session
            .apply(
                pcbcraft_engine::ASSIGN_FOOTPRINT,
                &json!({
                    "component":component,"library":"parts-demo","definition":"omitted-top-th","definition_revision":1,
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
        let layers = board.layers();
        let top = layers.iter().find(|layer| layer.name == "Top").unwrap().id.to_string();
        let bottom = layers.iter().find(|layer| layer.name == "Bottom").unwrap().id.to_string();
        let hide_top = BTreeSet::from([top.clone()]);
        let hide_bottom = BTreeSet::from([bottom.clone()]);
        let hide_both = BTreeSet::from([top, bottom]);

        assert_eq!(finding_hidden_layers(&[format!("{fp}:1")], board, &hide_bottom), vec!["Bottom"]);
        assert!(finding_hidden_layers(&[format!("{fp}:1")], board, &hide_top).is_empty(), "Bottom copper is still visible when only Top is hidden");
        assert_eq!(
            finding_hidden_layers(&[format!("{fp}:1")], board, &hide_both),
            vec!["Bottom"],
            "omitted Top layer must not be named as hidden copper"
        );
        assert_eq!(finding_hidden_layers(std::slice::from_ref(&fp), board, &hide_bottom), vec!["Bottom"]);

        // Ordinary through-hole pad (no omitted layers) keeps existing visibility behavior.
        assert!(finding_hidden_layers(&[format!("{fp}:2")], board, &hide_bottom).is_empty());
        assert!(finding_hidden_layers(&[format!("{fp}:2")], board, &hide_top).is_empty());
        assert_eq!(finding_hidden_layers(&[format!("{fp}:2")], board, &hide_both), vec!["Top", "Bottom"]);

        // Omitting every copper layer leaves no hidden copper layer to report.
        let mut pad1 = board.pad_properties(&fp, "1").unwrap().effective.clone();
        pad1.pad_stack = Some(Box::new(PadStack {
            copper: vec![
                CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted },
                CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Omitted },
            ],
            ..PadStack::default()
        }));
        session.apply(SET_PAD_PROPERTIES, &json!({"footprint":fp,"pad":"1","properties":pad1,"expected_revision":session.revision()})).unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        assert!(finding_hidden_layers(&[format!("{fp}:1")], board, &hide_both).is_empty());
    }

    /// Canceling a rerun clears focused row state and signals deferred-frame cancellation so
    /// subsequent sync cannot recreate a hidden-layer cue; installing a replacement report also
    /// clears focus; and stale deferred frames are invalidated only when the report stops being
    /// current.
    #[test]
    fn drc_cancel_replacement_and_stale_invalidation_clear_focus_state() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let bottom =
            session.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.name == "Bottom").unwrap().id.to_string();
        let points = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }];
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":bottom,"width_nm":50_000,"points":points,"expected_revision":session.revision()}))
            .unwrap();

        let mut drc = Drc::default();
        drc.run(&session, target).unwrap();
        for _ in 0..200 {
            drc.poll(&session, Some(target));
            if !drc.pending() && drc.result.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!drc.pending());
        let initial_total = drc.result.as_ref().unwrap().report.total;
        assert!(initial_total > 0);
        let index = drc
            .result
            .as_ref()
            .unwrap()
            .report
            .violations
            .iter()
            .position(|violation| violation.kind == Kind::TrackWidth)
            .expect("expected narrow Bottom track violation");
        let hide_bottom = BTreeSet::from([bottom.clone()]);

        // 1. Focus a retained row during a rerun, then cancel: focus, cue and deferred frame clear
        //    and a follow-up hidden-layer refresh does not recreate the cue.
        drc.run(&session, target).unwrap();
        assert!(drc.pending());
        drc.set_focus_hints(index, format_hidden_layers_hint(&["Bottom".into()]), &hide_bottom, true);
        assert!(drc.cancel(), "canceling while a deferred frame is owned must signal camera cancellation");
        assert_eq!(drc.focus, None);
        assert_eq!(drc.hidden_layers_hint, None);
        assert!(!drc.has_deferred_frame_hint());
        assert!(drc.markers(Some(target), &session).iter().all(|(_, focused)| !focused));
        assert!(!drc.refresh_hidden_layers_hint(&session, Some(target), &hide_bottom));
        assert_eq!(drc.hidden_layers_hint, None);

        // 2. Focus a retained row during a rerun, then let the replacement report finish: focus
        //    and cues do not carry into the replacement report.
        // Mark the retained report so only a newly published replacement report can restore its
        // expected total at the same revision.
        drc.result.as_mut().unwrap().report.total = 0;
        drc.run(&session, target).unwrap();
        assert!(drc.pending());
        drc.set_focus_hints(index, format_hidden_layers_hint(&["Bottom".into()]), &hide_bottom, true);
        for _ in 0..200 {
            drc.poll(&session, Some(target));
            if !drc.pending() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!drc.pending());
        assert_eq!(drc.notice, None, "replacement DRC check must publish without error or cancellation");
        let replaced = drc.result.as_ref().expect("expected replacement DRC report");
        assert_eq!(replaced.source.revision(), session.revision());
        assert_eq!(replaced.source.target(), target);
        assert!(replaced.source.is_current(&session));
        assert_eq!(replaced.report.total, initial_total, "expected Drc::poll to install the replacement report");
        assert_eq!(drc.focus, None);
        assert_eq!(drc.hidden_layers_hint, None);
        assert!(!drc.has_deferred_frame_hint());
        assert!(drc.markers(Some(target), &session).iter().all(|(_, focused)| !focused));
        assert!(!drc.refresh_hidden_layers_hint(&session, Some(target), &hide_bottom));
        assert_eq!(drc.hidden_layers_hint, None);

        // 3. Stale deferred-frame validation preserves current reports and invalidates once the
        //    board revision changes.
        drc.set_focus_hints(index, None, &BTreeSet::new(), true);
        assert!(!drc.invalidate_stale_deferred_frame(&session, Some(target)));
        assert!(drc.has_deferred_frame_hint());
        let extra = [Point { x_nm: 0, y_nm: 2_000_000 }, Point { x_nm: 5_000_000, y_nm: 2_000_000 }];
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":bottom,"width_nm":250_000,"points":extra,"expected_revision":session.revision()}))
            .unwrap();
        // The canvas and status bar can render before the end-of-frame poll.
        assert!(drc.markers(Some(target), &session).is_empty());
        assert_eq!(drc.status(Some(target), &session), "DRC not run");
        assert!(drc.finding_items(&session, target, index).is_none());
        assert!(drc.invalidate_stale_deferred_frame(&session, Some(target)));
        assert!(!drc.has_deferred_frame_hint());
        assert!(!drc.invalidate_stale_deferred_frame(&session, Some(target)));
    }

    /// An aborted or failed page during multi-page bookmark restoration must clear `restoring`
    /// so later manual page turns and cross-page keyboard steps are not hijacked by the stale
    /// bookmark scan.
    #[test]
    fn drc_aborted_multi_page_restore_does_not_hijack_subsequent_navigation() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let bottom =
            session.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.name == "Bottom").unwrap().id.to_string();
        for row in 0..3 {
            let y_nm = row * 2_000_000;
            let points = [Point { x_nm: 0, y_nm }, Point { x_nm: 5_000_000, y_nm }];
            session
                .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":bottom,"width_nm":50_000,"points":points,"expected_revision":session.revision()}))
                .unwrap();
        }

        let poll_done = |drc: &mut Drc, session: &Session| {
            for _ in 0..200 {
                drc.poll(session, Some(target));
                if !drc.pending() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(!drc.pending());
        };

        let mut drc = Drc { page_limit: Some(1), ..Drc::default() };
        drc.run(&session, target).unwrap();
        poll_done(&mut drc, &session);
        let page0 = drc.result.as_ref().expect("expected page 0");
        assert_eq!(page0.report.offset, 0);
        assert!(page0.report.total >= 3);
        let page0_next = page0.report.next.clone().expect("expected page 1 cursor");
        let page0_source = page0.source.clone();

        drc.turn_page(&session, target, vec![page0_next.clone()]).unwrap();
        poll_done(&mut drc, &session);
        let page1_next = drc.result.as_ref().expect("expected page 1").report.next.clone().expect("expected page 2 cursor");
        let page2_trail = vec![page0_next.clone(), page1_next];

        drc.turn_page(&session, target, page2_trail.clone()).unwrap();
        poll_done(&mut drc, &session);
        assert_eq!(drc.result.as_ref().unwrap().report.offset, 2);
        drc.set_focus_hints(2, None, &BTreeSet::new(), false);

        drc.folded.insert(Kind::TrackWidth);
        // 1. Worker error on page 1 during multi-page restore clears `restoring` so manual page
        //    turns and cross-page keyboard steps are honored.
        drc.run(&session, target).unwrap();
        assert!(drc.restoring);
        poll_done(&mut drc, &session);
        assert!(drc.restoring);
        assert_eq!(drc.destination, Some(1));

        drc.waiting = true;
        drc.finish_completion(
            &session,
            Some(target),
            jobs::Completion {
                id: drc.generation,
                source: page0_source.clone(),
                report: Err("worker disconnected".into()),
                schedule_failure: None,
                queue_wait_ns: 0,
                run_ns: 0,
            },
        );
        assert!(!drc.waiting);
        assert!(!drc.restoring);
        assert_eq!(drc.destination, None);
        assert_eq!(drc.notice.as_deref(), Some("worker disconnected"));
        assert!(drc.folded.contains(&Kind::TrackWidth));

        drc.turn_page(&session, target, vec![page0_next.clone()]).unwrap();
        poll_done(&mut drc, &session);
        assert_eq!(drc.result.as_ref().unwrap().report.offset, 1);
        assert!(!drc.restoring);
        assert_eq!(drc.destination, None);

        drc.destination = Some(0);
        drc.turn_page(&session, target, Vec::new()).unwrap();
        poll_done(&mut drc, &session);
        assert_eq!(drc.result.as_ref().unwrap().report.offset, 0);
        assert!(!drc.restoring);
        assert_eq!(drc.destination, Some(0));

        // 2. Internal cancellation (`Ok(None)`) during multi-page restore also clears `restoring`.
        drc.turn_page(&session, target, page2_trail).unwrap();
        poll_done(&mut drc, &session);
        drc.set_focus_hints(2, None, &BTreeSet::new(), false);
        drc.run(&session, target).unwrap();
        poll_done(&mut drc, &session);
        assert!(drc.restoring);
        assert_eq!(drc.destination, Some(1));

        drc.waiting = true;
        drc.finish_completion(
            &session,
            Some(target),
            jobs::Completion {
                id: drc.generation,
                source: page0_source.clone(),
                report: Ok(None),
                schedule_failure: None,
                queue_wait_ns: 0,
                run_ns: 0,
            },
        );
        assert!(!drc.waiting);
        assert!(!drc.restoring);
        assert_eq!(drc.destination, None);
        assert_eq!(drc.notice.as_deref(), Some("Check canceled"));
        assert!(drc.folded.contains(&Kind::TrackWidth));

        drc.turn_page(&session, target, vec![page0_next]).unwrap();
        poll_done(&mut drc, &session);
        assert_eq!(drc.result.as_ref().unwrap().report.offset, 1);
        assert!(!drc.restoring);
        assert_eq!(drc.destination, None);

        // 3. An unrecoverable cursor cannot reveal its replacement page's row.
        let mut stale = drc.report().unwrap().clone();
        stale.stale = Some(true);
        drc.destination = Some(stale.offset);
        drc.finish_completion(
            &session,
            Some(target),
            jobs::Completion {
                id: drc.generation,
                source: page0_source.clone(),
                report: Ok(Some(stale)),
                schedule_failure: None,
                queue_wait_ns: 0,
                run_ns: 0,
            },
        );
        assert_eq!(drc.notice.as_deref(), Some(OUT_OF_DATE));
        assert_eq!(drc.destination, None);
        assert!(drc.folded.contains(&Kind::TrackWidth));

        // 4. Stale completion, `turn_page` error, and obsolete report while idle all clear
        //    `restoring`.
        drc.restoring = true;
        drc.waiting = true;
        drc.destination = Some(1);
        drc.finish_completion(
            &session,
            None,
            jobs::Completion { id: drc.generation, source: page0_source, report: Ok(None), schedule_failure: None, queue_wait_ns: 0, run_ns: 0 },
        );
        assert!(!drc.restoring);
        assert_eq!(drc.destination, None);

        let extra = [Point { x_nm: 0, y_nm: 6_000_000 }, Point { x_nm: 5_000_000, y_nm: 6_000_000 }];
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":bottom,"width_nm":50_000,"points":extra,"expected_revision":session.revision()}))
            .unwrap();
        drc.restoring = true;
        drc.destination = Some(1);
        drc.reveal = Some(Reveal { index: 1, awaiting_focus: false, scroll_inner: true, remaining: 2, clicked: false });
        assert!(drc.turn_page(&session, target, Vec::new()).is_err());
        assert!(!drc.restoring);
        assert_eq!(drc.destination, None);
        assert_eq!(drc.reveal, None);

        drc.restoring = true;
        drc.destination = Some(1);
        drc.reveal = Some(Reveal { index: 1, awaiting_focus: false, scroll_inner: true, remaining: 2, clicked: false });
        drc.poll(&session, Some(target));
        assert!(!drc.restoring);
        assert_eq!(drc.destination, None);
        assert_eq!(drc.reveal, None);
        assert!(drc.result.is_none());
    }

    /// Collapsed DRC status must keep a current failing/incomplete report's verdict, incomplete
    /// indicator, overall total and zero-match count visible while a rerun is pending, canceled,
    /// or errored, while excluding stale or wrong-board reports.
    #[test]
    fn drc_collapsed_status_retains_current_summary_across_waiting_cancel_error_and_drops_stale() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let bottom =
            session.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.name == "Bottom").unwrap().id.to_string();
        let points = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }];
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":bottom,"width_nm":50_000,"points":points,"expected_revision":session.revision()}))
            .unwrap();

        let poll_done = |drc: &mut Drc, session: &Session| {
            for _ in 0..200 {
                drc.poll(session, Some(target));
                if !drc.pending() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(!drc.pending());
        };

        let mut drc = Drc::default();
        drc.draft.nets.insert("missing".into());
        drc.run(&session, target).unwrap();
        poll_done(&mut drc, &session);
        let ran = drc.result.as_mut().expect("expected current zero-match report");
        assert_eq!(ran.report.total, 0);
        assert!(!ran.report.review.overall.passed);
        assert!(ran.report.review.overall.total >= 1);
        // Exercise the incomplete indicator explicitly when warnings are present.
        if ran.report.review.overall.warnings == 0 {
            ran.report.review.overall.warnings = 1;
            ran.report.review.overall.total += 1;
        }
        let expected_summary = Drc::report_summary(&ran.report);
        assert!(expected_summary.starts_with("Not passed · incomplete · 0 matches · "));
        let source = ran.source.clone();
        let other_board = BoardTarget { board: Uuid::from_u128(target.board.as_u128().wrapping_add(1)), ..target };

        // 1. Settled collapsed card keeps verdict, incomplete indicator, matches and overall total.
        drc.collapsed = true;
        let settled = drc.collapsed_summary_candidates(Some(target), &session);
        assert_eq!(settled.first().map(String::as_str), Some(expected_summary.as_str()));
        assert!(settled.last().is_some_and(|s| s.starts_with("Not passed · incomplete · 0/")));
        assert!(drc.collapsed_summary_candidates(Some(other_board), &session).is_empty());
        assert!(drc.collapsed_summary_candidates(None, &session).is_empty());

        // Closed card falls back to the status bar without duplicating an open card's summary.
        drc.open = false;
        assert!(drc.status(Some(target), &session).ends_with(&expected_summary));
        assert_eq!(drc.status(Some(other_board), &session), "DRC not run");
        assert_eq!(drc.status(None, &session), "DRC not run");
        drc.open = true;

        // 2. Pending unchanged rerun while collapsed keeps the retained current report visible.
        drc.run(&session, target).unwrap();
        drc.collapsed = true;
        let waiting = drc.collapsed_summary_candidates(Some(target), &session);
        assert_eq!(waiting.first().map(String::as_str), Some(format!("Checking… · {expected_summary}").as_str()));
        assert_eq!(drc.collapsed_summary_candidates(Some(other_board), &session), vec!["Checking…"]);

        // 3. Canceling the unchanged rerun and collapsing keeps the retained current report visible.
        drc.cancel();
        drc.collapsed = true;
        let canceled = drc.collapsed_summary_candidates(Some(target), &session);
        assert_eq!(canceled.first().map(String::as_str), Some(format!("Check canceled · {expected_summary}").as_str()));
        assert_eq!(drc.collapsed_summary_candidates(Some(other_board), &session), vec!["Check canceled"]);

        // 4. Worker error on an unchanged rerun while collapsed keeps the retained current report.
        drc.waiting = true;
        drc.finish_completion(
            &session,
            Some(target),
            jobs::Completion {
                id: drc.generation,
                source,
                report: Err("worker disconnected".into()),
                schedule_failure: None,
                queue_wait_ns: 0,
                run_ns: 0,
            },
        );
        drc.collapsed = true;
        let errored = drc.collapsed_summary_candidates(Some(target), &session);
        assert_eq!(errored.first().map(String::as_str), Some(format!("worker disconnected · {expected_summary}").as_str()));
        assert_eq!(drc.collapsed_summary_candidates(Some(other_board), &session), vec!["worker disconnected"]);

        // 5. Editing the board immediately excludes the stale report before and after poll().
        let extra = [Point { x_nm: 0, y_nm: 2_000_000 }, Point { x_nm: 5_000_000, y_nm: 2_000_000 }];
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":bottom,"width_nm":50_000,"points":extra,"expected_revision":session.revision()}))
            .unwrap();
        assert_eq!(drc.collapsed_summary_candidates(Some(target), &session), vec![OUT_OF_DATE, "This check is out of date"]);
        assert_eq!(drc.collapsed_summary_candidates(Some(other_board), &session), vec!["worker disconnected"]);
        drc.waiting = true;
        assert_eq!(drc.collapsed_summary_candidates(Some(target), &session), vec!["Checking…"]);
        drc.waiting = false;
        drc.notice = None;
        assert_eq!(drc.collapsed_summary_candidates(Some(target), &session), vec![OUT_OF_DATE, "This check is out of date"]);
        drc.poll(&session, Some(target));
        assert_eq!(drc.collapsed_summary_candidates(Some(target), &session), vec![OUT_OF_DATE, "This check is out of date"]);
        assert_eq!(drc.status(Some(target), &session), format!("DRC: {OUT_OF_DATE}"));
    }
}
