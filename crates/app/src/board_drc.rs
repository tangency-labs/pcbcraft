//! Design rules check results for one board view: a floating card listing findings, canvas
//! markers, and a status summary. Running the check never edits the project.
use egui::{Rect, Ui};
pub(crate) mod jobs;
use pcbcraft_chrome::{automation, properties, shell, units, workspace};
use pcbcraft_engine::{
    board::{
        clipboard::BoardSelection,
        drc::{CheckSource, Kind, Report},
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
}

/// Per-view DRC state: whether the card is open, the last result and the focused finding.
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
}

/// A short human label for each finding kind.
fn label(kind: Kind) -> &'static str {
    match kind {
        Kind::ZoneNetUnavailable => "Zone net unavailable",
        Kind::ZoneDisconnected => "Disconnected zone island",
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
    /// Capture read-only checker work without preparing geometry on the interactive path.
    pub(super) fn run(&mut self, session: &pcbcraft_engine::Session, target: BoardTarget) -> Result<(), String> {
        let job = session.design_check_job(&serde_json::json!({"board":target.board})).map_err(|e| e.to_string())?;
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
                        self.result = Some(Ran { source: completion.source, outdated: false, report });
                        self.notice = None;
                    }
                    Ok(None) => self.notice = Some("Check canceled".into()),
                    Err(error) => self.notice = Some(error),
                }
            }
        }
        self.queue.busy() || changed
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

    /// Marker positions for this board while the card is open, with the focused finding
    /// flagged. A closed card draws no markers.
    pub(super) fn markers(&self, board: Option<BoardTarget>) -> Vec<(Point, bool)> {
        self.result
            .as_ref()
            .filter(|ran| self.open && !ran.outdated && Some(ran.source.target()) == board)
            .map(|ran| ran.report.violations.iter().enumerate().map(|(index, violation)| (violation.at, self.focus == Some(index))).collect())
            .unwrap_or_default()
    }

    /// Borrow the current finding addresses by index, without allocating a copy on activation.
    pub(super) fn finding_items(&self, session: &pcbcraft_engine::Session, board: BoardTarget, index: usize) -> Option<&[String]> {
        let ran = self.result.as_ref()?;
        if ran.outdated || ran.source.target() != board || !ran.source.is_current(session) {
            return None;
        }
        Some(&ran.report.violations.get(index)?.items)
    }

    /// Float the results card inside `area`. Current findings can be focused; stale ones remain
    /// readable without navigating to obsolete objects. Run again requests a fresh check. Each
    /// listed finding publishes the live target `board_drc:{view}:finding:{index}`, where `view`
    /// is the owning view and `index` the row's position in the displayed report; a stale row's
    /// target is disabled.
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
            egui::ScrollArea::vertical().id_salt("board_drc_list").max_height(320.).show(ui, |ui| {
                for (index, violation) in report.violations.iter().enumerate() {
                    let text = format!("{} · {}", label(violation.kind), violation.message);
                    let row = ui.add_enabled(current, egui::Button::selectable(self.focus == Some(index), text));
                    automation::publish(ui, &row, format!("board_drc:{}:finding:{index}", view.0));
                    if row.clicked() {
                        self.focus = Some(index);
                        action = Action::Focus { at: violation.at, board: ran.source.target(), index };
                    }
                }
                if report.next_offset.is_some() {
                    ui.label(shell::dim(format!("Showing the first {} of {} findings", report.violations.len(), report.total)));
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
    /// The project, its revision and history never change.
    pub(super) fn focus_drc_finding(&mut self, at: Point, board: BoardTarget, index: usize) {
        let source = self.views.active.id();
        let resolved = match (
            self.views.active.board.target == Some(board),
            self.session.project().and_then(|project| project.board_view(board)),
            self.views.active.board.drc.finding_items(&self.session, board, index),
        ) {
            (true, Some(view), Some(items)) => finding_selection(items, view),
            _ => {
                self.message = Some("This check is out of date. Run it again to inspect the finding.".into());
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
