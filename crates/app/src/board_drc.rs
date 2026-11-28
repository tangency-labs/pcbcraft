//! Design rules check results for one board view: a floating card listing findings, canvas
//! markers, and a status summary. Running the check never edits the project.
use egui::{Rect, Ui};
pub(crate) mod jobs;
use pcbcraft_chrome::{properties, shell, units, workspace};
use pcbcraft_engine::{
    Session,
    board::{
        drc::{CheckSource, Kind, Report},
        view::BoardTarget,
    },
    schematic::Point,
};

/// The last check this view ran, with the revision and board it describes.
#[derive(Debug)]
struct Ran {
    source: CheckSource,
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
    /// Center on a current finding and reveal its linked parts using the reported item IDs.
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
        Kind::Unconnected => "Unconnected",
        Kind::NoOutline => "No outline",
        Kind::AmbiguousOutline => "Ambiguous outline",
        Kind::OutsideBoard => "Outside board",
        Kind::EdgeClearance => "Edge clearance",
        Kind::CourtyardOverlap => "Courtyard overlap",
    }
}

impl Drc {
    /// Capture read-only checker work without preparing geometry on the interactive path.
    pub(super) fn run(&mut self, session: &Session, target: BoardTarget) -> Result<(), String> {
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

    /// Poll without blocking. The latest request can publish a historical report after an edit,
    /// but cannot publish to another board or project opening.
    pub(super) fn poll(&mut self, session: &Session, target: Option<BoardTarget>) -> bool {
        let clear_result = self.result.is_some() && self.displayed_result(session, target).is_none();
        if clear_result {
            self.result = None;
            self.focus = None;
        }
        if self.waiting && !self.queue.same_open_board(session, target) {
            self.cancel();
            self.notice = Some("Board changed; check discarded".into());
        }
        let completion = self.queue.poll();
        let changed = clear_result || completion.is_some();
        if let Some(completion) = completion
            && completion.id == self.generation
        {
            self.waiting = false;
            if !completion.source.is_same_open_board(session, target) {
                self.notice = Some("Board changed; check discarded".into());
            } else {
                match completion.report {
                    Ok(Some(report)) => {
                        self.result = Some(Ran { source: completion.source, report });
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

    /// Readable reports belong to this board and opening, even after edits to the board.
    fn displayed_result(&self, session: &Session, target: Option<BoardTarget>) -> Option<&Ran> {
        self.result.as_ref().filter(|ran| ran.source.is_same_open_board(session, target))
    }

    /// A status-bar summary: not run, clean, the finding count, or out of date after an edit.
    pub(super) fn status(&self, session: &Session, board: Option<BoardTarget>) -> String {
        if self.waiting {
            return "DRC checking…".into();
        }
        if let Some(notice) = &self.notice {
            return format!("DRC: {notice}");
        }
        match self.displayed_result(session, board) {
            Some(ran) => {
                let stale = if ran.source.is_current(session) { "" } else { " (out of date)" };
                match ran.report.total {
                    0 => format!("DRC clean{stale}"),
                    1 => format!("DRC 1 issue{stale}"),
                    total => format!("DRC {total} issues{stale}"),
                }
            }
            _ => "DRC not run".into(),
        }
    }

    /// Marker positions and focus for a current report. Test snapshot authority at draw time,
    /// including edits that happened since the last poll.
    pub(super) fn markers(&self, session: &Session, board: Option<BoardTarget>) -> Vec<(Point, bool)> {
        self.result
            .as_ref()
            .filter(|ran| self.open && Some(ran.source.target()) == board && ran.source.is_current(session))
            .map(|ran| ran.report.violations.iter().enumerate().map(|(index, violation)| (violation.at, self.focus == Some(index))).collect())
            .unwrap_or_default()
    }

    /// Borrow the current finding addresses by index, without allocating a copy on activation.
    pub(super) fn finding_items(&self, session: &Session, board: BoardTarget, index: usize) -> Option<&[String]> {
        let ran = self.result.as_ref()?;
        if ran.source.target() != board || !ran.source.is_current(session) {
            return None;
        }
        Some(&ran.report.violations.get(index)?.items)
    }

    /// Float the results card inside `area`. Current findings can be focused; stale ones remain
    /// readable without navigating to obsolete objects. Run again requests a fresh check.
    pub(super) fn show(&mut self, ui: &Ui, area: Rect, session: &Session, target: Option<BoardTarget>, unit: units::Unit) -> Action {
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
            let Some(ran) = self.displayed_result(session, target) else {
                if !self.waiting && self.notice.is_none() {
                    ui.label(shell::dim("Not run"));
                }
                return;
            };
            let current = ran.source.is_current(session);
            if !current {
                ui.label(shell::dim("The board changed since this check. Run again to refresh."));
            }
            ui.label(shell::dim(format!("Revision {}", ran.source.revision())));
            let report = &ran.report;
            if report.total == 0 {
                ui.label(if current { "No problems found with the current rules." } else { "No problems found at the checked revision." });
            } else {
                let summary: Vec<_> = report.counts.iter().map(|(kind, count)| format!("{count} {}", label(*kind).to_lowercase())).collect();
                ui.label(format!("{} issue{}: {}", report.total, if report.total == 1 { "" } else { "s" }, summary.join(", ")));
            }
            ui.label(shell::dim(format!(
                "Clearance {} · track ≥ {} · edge {} · ring ≥ {}",
                units::label(report.rules.clearance_nm, unit),
                units::label(report.rules.min_track_width_nm, unit),
                units::label(report.rules.edge_clearance_nm, unit),
                units::label(report.rules.min_annular_ring_nm, unit),
            )));
            egui::ScrollArea::vertical().id_salt("board_drc_list").max_height(320.).show(ui, |ui| {
                for (index, violation) in report.violations.iter().enumerate() {
                    let text = format!("{} · {}", label(violation.kind), violation.message);
                    if ui.add_enabled(current, egui::Button::selectable(self.focus == Some(index), text)).clicked() {
                        action = Action::Focus { at: violation.at, board: ran.source.target(), index };
                    }
                }
                if report.violations.len() < report.total {
                    ui.label(shell::dim(format!("{} more not listed", report.total - report.violations.len())));
                }
            });
        });
        self.rect = rect;
        if let Action::Focus { index, .. } = &action {
            self.focus = Some(*index);
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Create a test board through the regular editor command path.
    fn fixture() -> Result<(Session, BoardTarget), Box<dyn std::error::Error>> {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true}))?;
        let target = session.project().and_then(|p| p.board_target()).ok_or("expected a fixture board")?;
        Ok((session, target))
    }

    /// Drain the deterministic test scheduler without a thread or wall-clock wait.
    fn finish(drc: &mut Drc, session: &Session, target: BoardTarget) -> Result<(), &'static str> {
        for _ in 0..100 {
            if !drc.poll(session, Some(target)) {
                return Ok(());
            }
        }
        Err("DRC did not finish within the test budget")
    }

    /// Separate views do not share a generation; cancel and replacement cannot publish
    /// their superseded work, and reopening the same board ID cannot reveal old reports.
    #[test]
    fn independent_views_replacements_and_reopen_reject_old_completions() -> Result<(), Box<dyn std::error::Error>> {
        let (mut session, target) = fixture()?;
        let snapshot = session.snapshot().ok_or("expected a fixture snapshot")?;
        let mut first = Drc::default();
        let mut second = Drc::default();
        first.run(&session, target)?;
        second.run(&session, target)?;
        first.cancel();
        finish(&mut first, &session, target)?;
        finish(&mut second, &session, target)?;
        assert!(first.result.is_none());
        assert!(second.result.is_some());

        first.run(&session, target)?;
        first.run(&session, target)?;
        finish(&mut first, &session, target)?;
        assert!(first.displayed_result(&session, Some(target)).is_some());
        assert!(!first.pending());

        first.run(&session, target)?;
        session.open_snapshot(snapshot);
        assert!(first.displayed_result(&session, Some(target)).is_none());
        finish(&mut first, &session, target)?;
        assert!(!first.pending());
        assert!(first.result.is_none());
        assert!(first.markers(&session, Some(target)).is_empty());
        assert_eq!(first.notice.as_deref(), Some("Board changed; check discarded"));
        Ok(())
    }

    /// A real edit between submission and completion keeps the older revision readable,
    /// never actionable. A fresh check restores markers and navigation.
    #[test]
    fn edit_during_check_keeps_stale_revision_but_disables_navigation() -> Result<(), Box<dyn std::error::Error>> {
        let (mut session, target) = fixture()?;
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()}))?;
        let board = session.project().and_then(|p| p.board_view(target)).ok_or("expected a fixture board view")?;
        let layer =
            board.layers().into_iter().find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper).ok_or("expected copper")?.id;
        // An open outline is reported only when something is drawn or copper exists.
        let add_track = |session: &mut Session, y_nm: i64| {
            session.apply(
                pcbcraft_engine::ADD_TRACKS,
                &json!({"board":target.board,"layer":layer,"width_nm":250_000,
                    "points":[{"x_nm":0,"y_nm":y_nm},{"x_nm":1_000_000,"y_nm":y_nm}],"expected_revision":session.revision()}),
            )
        };
        add_track(&mut session, 0)?;
        let mut drc = Drc::default();
        let revision = session.revision();
        drc.run(&session, target)?;
        assert!(drc.pending());
        add_track(&mut session, 2_000_000)?;
        assert!(session.revision() > revision);
        finish(&mut drc, &session, target)?;

        let stale = drc.displayed_result(&session, Some(target)).ok_or("expected completed historical report")?;
        assert_eq!(stale.source.revision(), revision);
        assert!(!stale.report.violations.is_empty());
        assert!(drc.status(&session, Some(target)).ends_with(" (out of date)"));
        assert!(drc.markers(&session, Some(target)).is_empty());
        assert!(drc.finding_items(&session, target, 0).is_none());

        drc.run(&session, target)?;
        finish(&mut drc, &session, target)?;
        assert!(!drc.status(&session, Some(target)).ends_with(" (out of date)"));
        assert!(!drc.markers(&session, Some(target)).is_empty());
        assert!(drc.finding_items(&session, target, 0).is_some());
        Ok(())
    }
}
