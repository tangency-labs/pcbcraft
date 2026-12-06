//! Design rules check results for one board view: a floating card listing findings, canvas
//! markers, and a status summary. Running the check never edits the project.
use egui::{Rect, Ui};
pub(crate) mod jobs;
use pcbcraft_chrome::{properties, shell, units, workspace};
use pcbcraft_engine::{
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
        Kind::SilkscreenClearance => "Silkscreen clearance",
        Kind::SilkscreenUnavailable => "Silkscreen check unavailable",
        Kind::RuleArea => "Rule area",
        Kind::JumperNets => "Jumper joins nets",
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
    /// readable without navigating to obsolete objects. Run again requests a fresh check.
    pub(super) fn show(&mut self, ui: &Ui, area: Rect, revision: u64, unit: units::Unit) -> Action {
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
                        self.focus = Some(index);
                        action = Action::Focus { at: violation.at, board: ran.source.target(), index };
                    }
                }
                if report.violations.len() < report.total {
                    ui.label(shell::dim(format!("{} more not listed", report.total - report.violations.len())));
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

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::Session;
    use serde_json::json;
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
                session
                    .apply(pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision": session.revision()}))
                    .unwrap();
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
            assert!(drc.markers(Some(target)).iter().any(|&(at, focused)| at == finding.at && !focused));
        }
    }
}
