//! Design rules check results for one board view: a floating card listing findings, canvas
//! markers, and a status summary. Running the check never edits the project.
use egui::{Rect, Ui};
pub(crate) mod jobs;
use pcbcraft_chrome::{automation, properties, shell, units, workspace};
use pcbcraft_engine::{
    board::{
        clipboard::BoardSelection,
        drc::{CheckSource, Cursor, Kind, Report},
        view::{BoardTarget, BoardView},
    },
    schematic::Point,
};
use std::collections::BTreeSet;
use uuid::Uuid;

/// The last check this view ran, with the revision and board it describes.
#[derive(Debug)]
struct Ran {
    source: CheckSource,
    outdated: bool,
    report: Report,
    /// The `next` cursors that led from the first page to this one; empty on the first page.
    trail: Vec<Cursor>,
}

/// Shown when paging or focusing is refused because the displayed result no longer describes
/// the board.
pub(super) const OUT_OF_DATE: &str = "This check is out of date. Run it again to inspect its findings.";

/// Per-view DRC state: whether the card is open, the last result and the focused finding, by
/// its global position in the canonical finding order.
#[derive(Debug)]
pub(super) struct Drc {
    pub(super) open: bool,
    collapsed: bool,
    pub(super) rect: Rect,
    result: Option<Ran>,
    focus: Option<usize>,
    queue: jobs::Queue,
    generation: u64,
    waiting: bool,
    notice: Option<String>,
    /// The cursor trail of the outstanding request, kept with its result when it completes.
    requested: Vec<Cursor>,
}

impl Default for Drc {
    /// A view starts with no result and the card closed.
    fn default() -> Self {
        Self {
            open: false,
            collapsed: false,
            rect: Rect::NOTHING,
            result: None,
            focus: None,
            queue: Default::default(),
            generation: 0,
            waiting: false,
            notice: None,
            requested: Vec::new(),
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
    Rerun,
    /// List the page of the displayed result after the last cursor of this trail, or the first
    /// page when the trail is empty.
    Page {
        trail: Vec<Cursor>,
    },
}

/// A short human label for each finding kind.
fn label(kind: Kind) -> &'static str {
    match kind {
        Kind::ZoneNetUnavailable => "Zone net unavailable",
        Kind::ZoneDisconnected => "Disconnected zone island",
        Kind::ThermalSpokes => "Too few thermal spokes",
        Kind::ZoneFillUnavailable => "Zone fill unavailable",
        Kind::ZoneFabrication => "Zone fill not writable to Gerber",
        Kind::FabricationTrimDisconnects => "Zone minimum width disconnects copper",
        Kind::NetClassConflict => "Conflicting net-class rules",
        Kind::ViaNetUnresolved => "Unresolved via net",
        Kind::UnsupportedNetClasses => "Unsupported net-class rules",
        Kind::UnsupportedGeometry => "Unsupported copper geometry",
        Kind::Short => "Short",
        Kind::Clearance => "Clearance",
        Kind::TrackWidth => "Track width",
        Kind::ViaDiameter => "Via diameter",
        Kind::ViaDrill => "Via drill",
        Kind::AnnularRing => "Annular ring",
        Kind::HoleToHole => "Hole to hole",
        Kind::HoleToCopper => "Hole to copper",
        Kind::Unconnected => "Unconnected",
        Kind::NoOutline => "No outline",
        Kind::AmbiguousOutline => "Ambiguous outline",
        Kind::OutsideBoard => "Outside board",
        Kind::EdgeClearance => "Edge clearance",
        Kind::CourtyardOverlap => "Courtyard overlap",
        Kind::SilkscreenClearance => "Silkscreen clearance",
        Kind::SilkscreenUnavailable => "Silkscreen check unavailable",
        Kind::RuleArea => "Rule area",
    }
}

impl Drc {
    /// Capture read-only checker work for the first page without preparing geometry on the
    /// interactive path.
    pub(super) fn run(&mut self, session: &pcbcraft_engine::Session, target: BoardTarget) -> Result<(), String> {
        self.request(session, target, Vec::new())
    }

    /// List another page of the displayed result by running the same check job after the last
    /// cursor of `trail` (the first page when it is empty). A cursor page retains at most one
    /// page of findings, so late pages cost no more memory than early ones. The result must still
    /// describe `target` at the session's current revision, so the new page comes from the same
    /// board and rules and keeps the same totals; an out-of-date or missing result is refused
    /// with [`OUT_OF_DATE`] and nothing is queued. A board edit while the page is checked
    /// discards it like any other check.
    pub(super) fn turn_page(&mut self, session: &pcbcraft_engine::Session, target: BoardTarget, trail: Vec<Cursor>) -> Result<(), String> {
        let current = self.result.as_ref().is_some_and(|ran| !ran.outdated && ran.source.target() == target && ran.source.is_current(session));
        if !current {
            return Err(OUT_OF_DATE.into());
        }
        self.request(session, target, trail)
    }

    /// Queue a check of `target` listing the page after the last cursor of `trail`, replacing
    /// any outstanding request for this view. The displayed result stays until the new one
    /// completes.
    fn request(&mut self, session: &pcbcraft_engine::Session, target: BoardTarget, trail: Vec<Cursor>) -> Result<(), String> {
        let mut params = serde_json::json!({"board":target.board});
        if let Some(after) = trail.last() {
            params["after"] = serde_json::to_value(after).map_err(|e| e.to_string())?;
        }
        let job = session.design_check_job(&params).map_err(|e| e.to_string())?;
        self.requested = trail;
        self.generation = self.generation.wrapping_add(1);
        self.queue.submit(jobs::Request { id: self.generation, job });
        self.waiting = true;
        self.notice = None;
        self.focus = None;
        self.open = true;
        self.collapsed = false;
        Ok(())
    }

    /// Invalidate this view's generation before signaling cooperative worker cancellation.
    pub(super) fn cancel(&mut self) {
        if self.waiting {
            self.generation = self.generation.wrapping_add(1);
            self.waiting = false;
            self.notice = Some("Check canceled".into());
            self.queue.cancel();
        }
    }

    /// Poll without blocking; only a current request for this view/board can publish a report.
    pub(super) fn poll(&mut self, session: &pcbcraft_engine::Session, target: Option<BoardTarget>) -> bool {
        if let Some(ran) = &mut self.result {
            ran.outdated = !ran.source.is_current(session);
        }
        if self.waiting && !self.queue.current(session, target) {
            self.cancel();
            self.notice = Some("Board changed; check discarded".into());
        }
        let completion = self.queue.poll();
        let changed = completion.is_some();
        if let Some(completion) = completion
            && completion.id == self.generation
        {
            self.waiting = false;
            if Some(completion.source.target()) != target || !completion.source.is_current(session) {
                self.notice = Some("Board changed; check discarded".into());
            } else {
                match completion.report {
                    Ok(Some(report)) => {
                        let trail = std::mem::take(&mut self.requested);
                        self.result = Some(Ran { source: completion.source, outdated: false, report, trail });
                        self.notice = None;
                    }
                    Ok(None) => self.notice = Some("Check canceled".into()),
                    Err(error) => self.notice = Some(error),
                }
            }
        }
        self.queue.busy() || changed
    }

    /// The displayed report, for tests that compare the card with the engine's pages.
    #[cfg(test)]
    pub(super) fn report(&self) -> Option<&Report> {
        self.result.as_ref().map(|ran| &ran.report)
    }

    /// Whether Escape should cancel an outstanding check in the focused view.
    pub(super) fn pending(&self) -> bool {
        self.waiting
    }

    /// A status-bar summary: not run, clean, the finding count, or out of date after an edit.
    pub(super) fn status(&self, board: Option<BoardTarget>, revision: u64) -> String {
        if self.waiting {
            return "DRC checking…".into();
        }
        if let Some(notice) = &self.notice {
            return format!("DRC: {notice}");
        }
        match &self.result {
            Some(ran) if Some(ran.source.target()) == board => {
                let stale = if ran.source.revision() == revision && !ran.outdated { "" } else { " (out of date)" };
                match ran.report.total {
                    0 => format!("DRC clean{stale}"),
                    1 => format!("DRC 1 issue{stale}"),
                    total => format!("DRC {total} issues{stale}"),
                }
            }
            _ => "DRC not run".into(),
        }
    }

    /// Marker positions of the listed page for this board while the card is open, with the
    /// focused finding flagged. A closed card draws no markers.
    pub(super) fn markers(&self, board: Option<BoardTarget>) -> Vec<(Point, bool)> {
        self.result
            .as_ref()
            .filter(|ran| self.open && !ran.outdated && Some(ran.source.target()) == board)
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
        if ran.outdated || ran.source.target() != board || !ran.source.is_current(session) {
            return None;
        }
        Some(&ran.report.violations.get(index.checked_sub(ran.report.offset)?)?.items)
    }

    /// Float the results card inside `area`. Current findings can be focused; stale ones remain
    /// readable without navigating to obsolete objects. Run again requests a fresh check from the
    /// first page. Each listed finding publishes the live target
    /// `board_drc:{view}:finding:{index}`, where `view` is the owning view and `index` the
    /// finding's global position in the canonical order (page offset plus row), so a target
    /// names the same finding on every page; a stale row's target is disabled. When the findings
    /// span more than one page, a wrapping row shows the listed range and total with Previous
    /// and Next page buttons, published as `board_drc:{view}:page:previous` and `:next`; they are
    /// disabled at the ends, while a check is running and when the result is out of date.
    pub(super) fn show(&mut self, ui: &Ui, area: Rect, revision: u64, unit: units::Unit, view: crate::ViewId) -> Action {
        if !self.open {
            self.rect = Rect::NOTHING;
            return Action::None;
        }
        let mut action = Action::None;
        let mut close = false;
        let width = if area.width() < 600. { area.width() } else { 300. };
        let (rect, collapse) = workspace::floating_card_width(ui, ui.scope_id().with("board_drc"), "DRC", area, self.collapsed, true, width, |ui| {
            properties::inspector_body(ui);
            ui.horizontal(|ui| {
                if self.waiting && pcbcraft_chrome::controls::button(ui, "Cancel check").clicked() {
                    self.cancel();
                }
                if pcbcraft_chrome::controls::button(ui, "Run again").clicked() {
                    action = Action::Rerun;
                }
                if pcbcraft_chrome::controls::button(ui, "Close").clicked() {
                    close = true;
                }
            });
            if self.waiting {
                if let Some(progress) = self.queue.progress() {
                    ui.label(progress.stage);
                    let fraction = progress.completed as f32 / progress.total.max(1) as f32;
                    pcbcraft_chrome::controls::progress(ui, "drc", fraction);
                }
            } else if let Some(notice) = &self.notice {
                ui.label(shell::dim(notice));
            }
            let Some(ran) = &self.result else {
                if !self.waiting && self.notice.is_none() {
                    ui.label(shell::dim("Not run"));
                }
                return;
            };
            let current = ran.source.revision() == revision && !ran.outdated;
            if !current {
                ui.label(shell::dim("The board changed since this check. Run again to refresh."));
            }
            ui.label(shell::dim(format!("Revision {}", ran.source.revision())));
            let report = &ran.report;
            if report.total == 0 {
                ui.label("No problems found with the current rules.");
            } else {
                let summary: Vec<_> = report.counts.iter().map(|(kind, count)| format!("{count} {}", label(*kind).to_lowercase())).collect();
                ui.label(format!("{} issue{}: {}", report.total, if report.total == 1 { "" } else { "s" }, summary.join(", ")));
            }
            let mut rules = format!(
                "Clearance {} · track ≥ {} · edge {} · ring ≥ {}",
                units::label(report.rules.clearance_nm, unit),
                units::label(report.rules.min_track_width_nm, unit),
                units::label(report.rules.edge_clearance_nm, unit),
                units::label(report.rules.min_annular_ring_nm, unit),
            );
            for (name, value) in [("hole to hole", report.hole_spacing.hole_to_hole_nm), ("hole to copper", report.hole_spacing.hole_to_copper_nm)] {
                if let Some(value) = value {
                    rules.push_str(&format!(" · {name} ≥ {}", units::label(value, unit)));
                }
            }
            ui.label(shell::dim(rules));
            if report.offset > 0 || report.next_offset.is_some() {
                let pageable = current && !self.waiting;
                ui.horizontal_wrapped(|ui| {
                    ui.label(page_range(report));
                    let previous = pcbcraft_chrome::controls::named_button(
                        ui,
                        pageable && !ran.trail.is_empty(),
                        "Previous page",
                        format!("board_drc:{}:page:previous", view.0),
                    );
                    if previous.clicked() {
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
                        action = Action::Page { trail: ran.trail.iter().cloned().chain([cursor.clone()]).collect() };
                    }
                });
            }
            // Each page keeps its own scroll position, so a new page starts at its first row.
            egui::ScrollArea::vertical().id_salt(("board_drc_list", report.offset)).max_height(320.).show(ui, |ui| {
                for (position, violation) in report.violations.iter().enumerate() {
                    let index = report.offset + position;
                    let text = format!("{} · {}", label(violation.kind), violation.message);
                    let row = ui.add_enabled(current, egui::Button::selectable(self.focus == Some(index), text));
                    automation::publish(ui, &row, format!("board_drc:{}:finding:{index}", view.0));
                    if row.clicked() {
                        self.focus = Some(index);
                        action = Action::Focus { at: violation.at, board: ran.source.target(), index };
                    }
                }
            });
        });
        self.rect = rect;
        if collapse {
            self.collapsed = !self.collapsed;
        }
        if close {
            self.cancel();
            self.open = false;
            self.rect = Rect::NOTHING;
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
/// pads and mechanical openings select their owning footprint; track, via, zone and board
/// graphic UUIDs select those objects. Unknown or malformed addresses, and arc tracks, which are
/// not individually selectable, are skipped, so a finding never selects unrelated objects.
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
    selection.vias = board.vias().iter().map(|via| via.id).filter(|id| ids.contains(id)).collect();
    selection.zones = board.zones().iter().map(|zone| zone.id).filter(|id| ids.contains(id)).collect();
    selection.drawings = board.drawings_for_ids(&ids).into_iter().map(|drawing| drawing.id).collect();
    selection
}

impl crate::PcbApp {
    /// Select a finding's objects in the active board view, which owns the results card, and
    /// frame them with Zoom to selection's margin and zoom limits. The editable selection keeps
    /// only what the view's selection filters allow, with the click path's status hint naming any
    /// excluded categories; framing and the report highlight still cover every object. When none of them has bounded
    /// geometry on the board, center on the finding's representative point instead. While a
    /// canvas tool owns the view the selection is left to that tool and only the camera moves.
    /// Peer views keep their cameras. A result that is out of date, addresses another board or
    /// was replaced is refused with a status message, leaving the camera and selection alone.
    /// `index` is the finding's global position in the canonical order; a position outside the
    /// listed page is refused the same way. The project, its revision and history never change.
    pub(super) fn focus_drc_finding(&mut self, at: Point, board: BoardTarget, index: usize) {
        let source = self.views.active.id();
        let resolved = match (
            self.views.active.board.target == Some(board),
            self.session.project().and_then(|project| project.board_view(board)),
            self.views.active.board.drc.finding_items(&self.session, board, index),
        ) {
            (true, Some(view), Some(items)) => finding_selection(items, view),
            _ => {
                self.message = Some(OUT_OF_DATE.into());
                return;
            }
        };
        if !crate::board_clipboard::busy(&self.views.active.board)
            && let Some(view) = self.session.project().and_then(|project| project.board_view(board))
        {
            // Framing and the highlight cover the whole finding; editing honours the filters.
            let mut editable = resolved.clone();
            let filters = self.views.active.filters;
            let excluded = filters.retain_board(view, &mut editable);
            self.select_board_items(editable);
            self.views.active.board.filter_hint = filters.excluded_hint(crate::editor_view::Workspace::Board, excluded);
        }
        // The report highlight replaces the selection broadcast, so peers do not follow it.
        self.views.probe_drc_finding(source, board, index, &self.session);
        let camera = &mut self.views.active.camera;
        let framed =
            self.session.project().and_then(|project| project.board_view(board)).is_some_and(|view| camera.zoom_to_board_selection(view, &resolved));
        if !framed {
            camera.center_on(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::Session;
    use serde_json::json;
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
        assert!(first.result.as_ref().unwrap().outdated);
        assert!(first.markers(Some(target)).is_empty());
        assert_eq!(first.notice.as_deref(), Some("Board changed; check discarded"));
    }
}
