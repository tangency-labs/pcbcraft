//! Design rules check results for one board view: a floating card listing findings, canvas
//! markers, and a status summary. Running the check never edits the project.
use egui::{Rect, Ui};
pub(crate) mod jobs;
use pcbcraft_chrome::{properties, shell, units, workspace};
use pcbcraft_engine::{
    Session,
    board::{
        drc::{CheckSource, Kind, browser::Card},
        view::BoardTarget,
    },
    schematic::Point,
};

const DISCARDED: &str = "Board or copper fill changed; check discarded";

/// The last check this view ran, with the revision and board it describes.
#[derive(Debug)]
struct Ran {
    id: u64,
    source: CheckSource,
    report: Card,
}

/// Per-view DRC state: whether the card is open, the last result and the focused finding.
#[derive(Debug)]
pub(super) struct Drc {
    pub(super) open: bool,
    collapsed: bool,
    pub(super) rect: Rect,
    result: Option<Ran>,
    focus: Option<usize>,
    queue: jobs::Queue<jobs::EditorCheck>,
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
        self.queue.submit(jobs::Request { id: self.generation, job: jobs::EditorCheck(job) });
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

    /// Poll without blocking. A check can finish after an authored edit, but not after
    /// its fill authority, view target or project opening is revoked.
    pub(super) fn poll(&mut self, session: &Session, target: Option<BoardTarget>) -> bool {
        let clear_result = self.result.is_some() && self.displayed_result(session, target).is_none();
        if clear_result {
            self.result = None;
            self.focus = None;
        }
        if self.waiting && !self.queue.check_source_valid(session, target) {
            self.cancel();
            self.notice = Some(DISCARDED.into());
        }
        let completion = self.queue.poll();
        let changed = clear_result || completion.is_some();
        if let Some(completion) = completion {
            self.publish_completion(completion, session, target);
        }
        self.queue.busy() || changed
    }

    /// Revalidate the generation and authority when transferring a worker result to the card.
    fn publish_completion(&mut self, completion: jobs::Completion<Card>, session: &Session, target: Option<BoardTarget>) {
        if completion.id != self.generation {
            return;
        }
        self.waiting = false;
        if !completion.source.can_show_check_on(session, target) {
            self.notice = Some(DISCARDED.into());
            return;
        }
        match completion.report {
            Ok(Some(report)) => {
                self.result = Some(Ran { id: completion.id, source: completion.source, report });
                self.focus = None;
                self.notice = None;
            }
            Ok(None) => self.notice = Some("Check canceled".into()),
            Err(error) => self.notice = Some(error),
        }
    }

    /// Whether Escape should cancel an outstanding check in the focused view.
    pub(super) fn pending(&self) -> bool {
        self.waiting
    }

    /// Readable reports belong to this board, opening and fill epoch, even after authored edits.
    fn displayed_result(&self, session: &Session, target: Option<BoardTarget>) -> Option<&Ran> {
        self.result.as_ref().filter(|ran| ran.source.can_show_check_on(session, target))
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

    /// Borrow the finding addresses and the exact result that authorizes their use.
    pub(super) fn finding(&self, session: &Session, board: BoardTarget, index: usize) -> Option<(u64, &[String])> {
        let ran = self.result.as_ref()?;
        self.owns_probe(session, board, ran.id).then_some(())?;
        Some((ran.id, &ran.report.violations.get(index)?.items))
    }

    /// Paint only while the clicked result is still open, installed and current, including its
    /// fill epoch. This checks authority independently of whether the editor has polled DRC.
    pub(super) fn owns_probe(&self, session: &Session, board: BoardTarget, id: u64) -> bool {
        self.open && self.result.as_ref().is_some_and(|ran| ran.id == id && ran.source.target() == board && ran.source.is_current(session))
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
        assert_eq!(first.notice.as_deref(), Some(DISCARDED));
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
        assert!(drc.finding(&session, target, 0).is_none());

        drc.run(&session, target)?;
        finish(&mut drc, &session, target)?;
        assert!(!drc.status(&session, Some(target)).ends_with(" (out of date)"));
        assert!(!drc.markers(&session, Some(target)).is_empty());
        assert!(drc.finding(&session, target, 0).is_some());
        Ok(())
    }

    /// A large zoned snapshot uses the production browser transfer in both edit races.
    /// The test controls worker delivery so it can distinguish a partial reply from publication.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn browser_zoned_edits_before_start_and_before_completion_keep_history() -> Result<(), Box<dyn std::error::Error>> {
        use jobs::test_wire;
        let mut editor = crate::tests::fill_harness();
        let session = &mut editor.state_mut().session;
        let target = session.project().and_then(|p| p.board_target()).ok_or("missing zoned board")?;
        let view = session.project().and_then(|p| p.board_view(target)).ok_or("missing board view")?;
        let layer = view.zones().first().ok_or("missing copper zone")?.layer;
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        for row in 0..40 {
            let points: Vec<_> = (0..=250).map(|i| p(i * 500_000, 20_000_000 + row * 1_000_000)).collect();
            session.apply(
                pcbcraft_engine::ADD_TRACKS,
                &json!({"board":target.board,"layer":layer,"width_nm":250_000,
                "points":points,"expected_revision":session.revision()}),
            )?;
        }
        let tracks = session.project().and_then(|p| p.board_view(target)).ok_or("missing board view")?.tracks().len();
        assert_eq!(tracks, 10_000);
        let edit = |session: &mut Session, y_nm| {
            session.apply(
                pcbcraft_engine::ADD_TRACKS,
                &json!({"board":target.board,"layer":layer,"width_nm":100_000,
                "points":[p(0,y_nm), p(1_000_000,y_nm)],"expected_revision":session.revision()}),
            )
        };
        let start_worker = |drc: &mut Drc, session: &Session| -> Result<(), &'static str> {
            for _ in 0..30 {
                assert!(drc.poll(session, Some(target)));
                assert!(drc.pending());
                assert!(!test_wire::running(), "capture must yield across polls on 10,000 records");
            }
            for _ in 0..400 {
                if test_wire::running() {
                    return Ok(());
                }
                assert!(drc.poll(session, Some(target)));
            }
            Err("browser capture did not start the worker")
        };
        let finish_reply = |drc: &mut Drc, session: &Session| -> Result<(), &'static str> {
            for _ in 0..500 {
                if !drc.poll(session, Some(target)) {
                    return Ok(());
                }
            }
            Err("browser reply did not finish")
        };
        let mut drc = Drc::default();
        drc.queue.enable_browser_transport();
        let old_revision = session.revision();
        drc.run(session, target)?;
        drc.run(session, target)?; // queued behind its canceled predecessor
        edit(session, 61_000_000)?;
        start_worker(&mut drc, session)?;
        test_wire::complete()?;
        assert!(drc.poll(session, Some(target)));
        assert!(drc.result.is_none(), "a partial report is never published");
        finish_reply(&mut drc, session)?;
        let prior = drc.displayed_result(session, Some(target)).ok_or("missing report from queued snapshot")?;
        assert_eq!(prior.source.revision(), old_revision);
        assert!(!prior.report.counts.contains_key(&Kind::ZoneFillUnavailable));
        assert!(!prior.report.counts.contains_key(&Kind::TrackWidth));

        let middle_revision = session.revision();
        drc.run(session, target)?;
        start_worker(&mut drc, session)?;
        test_wire::complete()?;
        edit(session, 62_000_000)?;
        assert!(drc.poll(session, Some(target)));
        assert_eq!(drc.result.as_ref().ok_or("missing prior report during partial delivery")?.source.revision(), old_revision);
        finish_reply(&mut drc, session)?;
        let history = drc.displayed_result(session, Some(target)).ok_or("missing report from running snapshot")?;
        assert_eq!(history.source.revision(), middle_revision);
        assert_eq!(history.report.counts.get(&Kind::TrackWidth), Some(&1));
        assert_eq!(history.report.violations.len(), 1_000);
        assert!(drc.status(session, Some(target)).ends_with(" (out of date)"));
        assert!(drc.markers(session, Some(target)).is_empty());
        assert!(drc.finding(session, target, 0).is_none());

        drc.run(session, target)?;
        start_worker(&mut drc, session)?;
        let revision = session.revision();
        let undo = session.inspect();
        session.execute(pcbcraft_engine::UNFILL_ZONES, &json!({"board":target.board}))?;
        finish_reply(&mut drc, session)?;
        assert!(!test_wire::running(), "fill epoch revocation retires the worker");
        assert!(drc.result.is_none());
        assert_eq!(drc.notice.as_deref(), Some(DISCARDED));
        assert_eq!(session.revision(), revision);
        assert_eq!(session.inspect(), undo);
        Ok(())
    }

    /// Stop a real queued check immediately before its native fill/diagnostics phase.
    fn advance_to_fill(drc: &mut Drc, session: &Session, target: BoardTarget) -> Result<(), &'static str> {
        for _ in 0..16 {
            if drc.queue.progress_for(drc.generation).is_some_and(|p| p.stage == "Dimensions and shorts") {
                return Ok(());
            }
            if !drc.poll(session, Some(target)) {
                break;
            }
        }
        Err("DRC did not reach the fill phase")
    }

    /// An old check computes in its captured slot even when a committed edit has
    /// already installed and completed a newer slot used for painting copper.
    #[test]
    fn historical_zoned_check_keeps_the_new_live_fill() -> Result<(), Box<dyn std::error::Error>> {
        let mut editor = crate::tests::fill_harness();
        let session = &mut editor.state_mut().session;
        let target = session.project().and_then(|p| p.board_target()).ok_or("missing zoned board")?;
        let args = json!({"board":target.board});
        let view = session.project().and_then(|p| p.board_view(target)).ok_or("missing board view")?;
        let layer = view.zones().first().ok_or("missing copper zone")?.layer;
        // Start in an enabled, empty slot so old fill has to compute after the edit.
        drop(session.prepare_zone_refill(&args)?);
        assert!(view.filled_zones().is_none());
        let revision = session.revision();
        let mut drc = Drc::default();
        drc.run(session, target)?;
        advance_to_fill(&mut drc, session, target)?;
        session.apply(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"board":target.board,"layer":layer,"width_nm":250_000,
                "points":[{"x_nm":0,"y_nm":4_000_000},{"x_nm":1_000_000,"y_nm":4_000_000}],"expected_revision":revision}),
        )?;
        assert!(session.revision() > revision);
        // Automatic fill is not a repour command and does not replace fill authority.
        let mut live = session.prepare_zone_fill(target, false)?;
        assert!(live.step(1));
        let new_fill = live.take_result()?.ok_or("new fill canceled")?;
        assert!(!new_fill.zones.is_empty());
        finish(&mut drc, session, target)?;
        let historical = drc.displayed_result(session, Some(target)).ok_or("expected historical report")?;
        assert_eq!(historical.source.revision(), revision);
        assert!(!historical.report.counts.contains_key(&Kind::ZoneFillUnavailable));
        assert!(drc.status(session, Some(target)).ends_with(" (out of date)"));
        assert!(drc.markers(session, Some(target)).is_empty());
        let current = session.project().and_then(|p| p.board_view(target)).and_then(|v| v.filled_zones()).ok_or("current fill was displaced")??;
        assert!(std::sync::Arc::ptr_eq(&new_fill, &current));
        Ok(())
    }

    /// Unfill cancels running work and explicit repour rejects a result completed but not yet
    /// published, although neither command creates an authored snapshot or Undo entry.
    #[test]
    fn explicit_fill_changes_revoke_queued_and_completed_zoned_checks() -> Result<(), Box<dyn std::error::Error>> {
        let mut editor = crate::tests::fill_harness();
        let session = &mut editor.state_mut().session;
        let snapshot = session.snapshot().ok_or("missing zoned snapshot")?;
        let target = snapshot.board_target().ok_or("missing zoned board")?;
        let args = json!({"board":target.board});
        let revision = session.revision();
        let history = session.inspect();
        let mut drc = Drc::default();
        drc.run(session, target)?;
        advance_to_fill(&mut drc, session, target)?;
        let state = session.execute(pcbcraft_engine::UNFILL_ZONES, &args)?;
        assert_eq!(state["zone_fill"]["result"]["state"], "unfilled");
        let old_generation = drc.generation;
        finish(&mut drc, session, target)?;
        assert_ne!(drc.generation, old_generation, "queue must cancel the revoked check before advancing it");
        assert_eq!(drc.notice.as_deref(), Some(DISCARDED));
        assert!(drc.result.is_none());

        // A new check while unfilled can legitimately report unavailable zone fill.
        drc.run(session, target)?;
        let completion = (0..100).find_map(|_| drc.queue.poll()).ok_or("missing completed DRC")?;
        assert!(matches!(&completion.report, Ok(Some(report)) if report.counts.contains_key(&Kind::ZoneFillUnavailable)));
        let state = session.execute(pcbcraft_engine::REFILL_ZONES, &args)?;
        assert_eq!(state["zone_fill"]["result"]["state"], "ready");
        drc.publish_completion(completion, session, Some(target));
        assert_eq!(drc.notice.as_deref(), Some(DISCARDED));
        assert!(drc.result.is_none());
        assert!(!drc.pending());
        assert!(drc.markers(session, Some(target)).is_empty());
        assert_eq!(session.revision(), revision);
        assert_eq!(session.inspect(), history);
        assert!(std::sync::Arc::ptr_eq(&snapshot, &session.snapshot().ok_or("missing zoned snapshot")?));
        // The first Undo still reverts the last authored edit (adding the zone).
        session.apply("edit.undo", &serde_json::Value::Null)?;
        let view = session.project().and_then(|p| p.board_view(target)).ok_or("missing board after Undo")?;
        assert!(view.zones().is_empty());
        Ok(())
    }
}
