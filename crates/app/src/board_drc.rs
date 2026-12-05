//! Design rules check results for one board view: a floating card listing findings, canvas
//! markers, and a status summary. Running the check never edits the project.
use std::sync::Arc;

use egui::{Rect, Ui};
mod inspection;
pub(crate) mod jobs;
mod overlay;
pub(crate) use inspection::Counterparts;
use overlay::FindingSelection;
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
    report: Arc<Report>,
}

/// Per-view DRC state: whether the card is open, the last result and the focused finding.
#[derive(Debug)]
pub(super) struct Drc {
    pub(super) open: bool,
    collapsed: bool,
    pub(super) rect: Rect,
    result: Option<Ran>,
    focus: Option<usize>,
    selection: FindingSelection,
    inspection: jobs::Queue<inspection::Job>,
    inspecting: bool,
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
            selection: FindingSelection::default(),
            inspection: Default::default(),
            inspecting: false,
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
    /// Inspect a row in this view's current board report.
    Focus {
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
    }
}

pub(super) struct FocusedFinding {
    pub at: Point,
    pub bounds: Option<[Point; 2]>,
    pub counterparts: Counterparts,
}

impl Drc {
    #[cfg(test)]
    pub(super) fn install_test_findings(&mut self, source: CheckSource, violations: Vec<pcbcraft_engine::board::drc::Violation>) {
        let total = violations.len();
        self.result = Some(Ran {
            source,
            outdated: false,
            report: Arc::new(Report {
                rules: Default::default(),
                sources: Default::default(),
                class_rules: None,
                violations,
                counts: Default::default(),
                total,
            }),
        });
        self.open = true;
    }

    #[cfg(test)]
    pub(super) fn inspected_addresses(&self) -> Option<usize> {
        self.inspection.progress_for(self.generation).map(|progress| progress.completed)
    }

    /// Capture read-only checker work without preparing geometry on the interactive path.
    pub(super) fn run(&mut self, session: &pcbcraft_engine::Session, target: BoardTarget) -> Result<(), String> {
        let job = session.design_check_job(&serde_json::json!({"board":target.board})).map_err(|e| e.to_string())?;
        self.generation = self.generation.wrapping_add(1);
        self.cancel_inspection();
        self.queue.submit(jobs::Request { id: self.generation, job });
        self.waiting = true;
        self.notice = None;
        self.focus = None;
        self.selection = FindingSelection::default();
        self.open = true;
        self.collapsed = false;
        Ok(())
    }

    /// Invalidate this view's generation before signaling cooperative worker cancellation.
    pub(super) fn cancel(&mut self) {
        self.cancel_inspection();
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
            if ran.outdated {
                self.selection.clear_cache();
            }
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
                        self.result = Some(Ran { source: completion.source, outdated: false, report: Arc::new(report) });
                        self.notice = None;
                    }
                    Ok(None) => self.notice = Some("Check canceled".into()),
                    Err(error) => self.notice = Some(error),
                }
            }
        }
        self.queue.busy() || changed
    }

    /// Whether Escape should cancel outstanding work in the focused view.
    pub(super) fn pending(&self) -> bool {
        self.waiting || self.inspecting
    }

    /// A status-bar summary: not run, clean, the finding count, or out of date after an edit.
    pub(super) fn status(&self, board: Option<BoardTarget>, revision: u64) -> String {
        if self.waiting {
            return "DRC checking…".into();
        }
        if self.inspecting {
            return "DRC preparing finding…".into();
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

    /// Accept an index only while the displayed report still describes this physical board,
    /// revision and opening. A refused request changes neither selection nor camera.
    pub(super) fn focus_finding(&mut self, session: &pcbcraft_engine::Session, board: BoardTarget, index: usize) -> bool {
        let Some(ran) = &self.result else { return false };
        if !self.open || self.waiting || ran.outdated || ran.source.target() != board || !ran.source.is_current(session) {
            return false;
        }
        let Some(job) = inspection::Job::new(ran.source.clone(), Arc::clone(&ran.report), index) else { return false };
        self.generation = self.generation.wrapping_add(1);
        self.inspection.submit(jobs::Request { id: self.generation, job });
        self.inspecting = true;
        self.notice = None;
        true
    }

    pub(super) fn cancel_inspection(&mut self) {
        if self.inspecting {
            self.generation = self.generation.wrapping_add(1);
            self.inspecting = false;
            self.inspection.cancel();
        }
    }

    /// Only the complete newest row can publish inspection, and only in its captured pane.
    pub(super) fn poll_inspection(&mut self, session: &pcbcraft_engine::Session, board: Option<BoardTarget>) -> (bool, Option<FocusedFinding>) {
        if self.inspecting && (!self.open || !self.inspection.current(session, board)) {
            self.cancel_inspection();
        }
        let completion = self.inspection.poll();
        let changed = completion.is_some();
        let mut focus = None;
        if let Some(completion) = completion
            && completion.id == self.generation
            && self.inspecting
        {
            self.inspecting = false;
            if Some(completion.source.target()) == board && completion.source.is_current(session) {
                match completion.report {
                    Ok(Some(resolved)) => {
                        focus = Some(FocusedFinding { at: resolved.at, bounds: resolved.selection.bounds(), counterparts: resolved.counterparts });
                        self.selection = resolved.selection;
                        self.focus = Some(resolved.index);
                    }
                    Ok(None) => {}
                    Err(error) => self.notice = Some(error),
                }
            }
        }
        (self.inspection.busy() || changed, focus)
    }

    pub(super) fn frame_obscured(&mut self, obscured: bool) -> bool {
        let notice = "No clear canvas to frame the finding. Resize the pane or collapse a card.";
        if obscured && self.notice.as_deref() != Some(notice) {
            self.notice = Some(notice.into());
            true
        } else if !obscured && self.notice.as_deref() == Some(notice) {
            self.notice = None;
            true
        } else {
            false
        }
    }

    pub(super) fn has_current_finding(&self, revision: u64, board: BoardTarget) -> bool {
        self.open
            && self.focus.is_some()
            && !self.waiting
            && self.result.as_ref().is_some_and(|ran| !ran.outdated && ran.source.revision() == revision && ran.source.target() == board)
    }

    /// Paint the inspection selection only for the open, current report on the owning board.
    pub(super) fn selection(&mut self, revision: u64, board: BoardTarget) -> Option<&mut FindingSelection> {
        self.has_current_finding(revision, board).then_some(&mut self.selection)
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
                if self.inspecting && pcbcraft_chrome::controls::button(ui, "Cancel finding").clicked() {
                    self.cancel_inspection();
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
                    if ui.add_enabled(current && !self.waiting, egui::Button::selectable(self.focus == Some(index), text)).clicked() {
                        action = Action::Focus { board: ran.source.target(), index };
                    }
                }
                if report.violations.len() < report.total {
                    ui.label(shell::dim(format!("{} more not listed", report.total - report.violations.len())));
                }
            });
            if !self.waiting && self.inspecting {
                ui.label("Preparing finding…");
            }
        });
        self.rect = rect;
        if collapse {
            self.collapsed = !self.collapsed;
        }
        if close {
            self.cancel();
            self.selection.clear_cache();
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

    /// Duplicates and a whole-placement address keep exactly the two addressed lands and one owner.
    #[test]
    fn finding_batches_placement_projection_for_large_rows() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session
            .apply(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()}))
            .unwrap();
        let symbol = session.project().unwrap().symbols().last().unwrap().id();
        session
            .apply(
                pcbcraft_engine::PLACE_FOOTPRINT,
                &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                pcbcraft_engine::INITIALIZE_BOARD_SETUP,
                &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}),
            )
            .unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
        let project = session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let footprint = view.footprints().next().unwrap();
        let expected = footprint.pads.iter().map(|pad| overlay::Cue::Pad(pad.copper.unwrap())).collect::<Vec<_>>();
        let pattern = [format!("{}:1", footprint.id), format!("{}:2", footprint.id), footprint.id.clone(), "footprint-999999:1".into()];
        let items: Vec<_> = pattern.into_iter().cycle().take(10_000).collect();
        let source = session.design_check_job(&json!({"board": view.target.board})).unwrap().source().clone();
        let finding = |items| pcbcraft_engine::board::drc::Violation {
            kind: Kind::Short,
            message: String::new(),
            at: footprint.position,
            items,
            nets: Vec::new(),
        };
        let mut drc = Drc::default();
        drc.install_test_findings(source, vec![finding(items), finding(vec![uuid::Uuid::nil().to_string()])]);
        assert!(drc.focus_finding(&session, view.target, 0));
        let focused = (0..100).find_map(|_| drc.poll_inspection(&session, Some(view.target)).1).unwrap();
        assert_eq!(focused.counterparts.footprints.into_iter().collect::<Vec<_>>(), [footprint.id]);
        assert!(focused.bounds.is_some());
        assert!(drc.selection.cues().eq(expected.iter()));
        assert!(drc.focus_finding(&session, view.target, 1));
        let marker = drc.poll_inspection(&session, Some(view.target)).1.unwrap();
        assert!(marker.bounds.is_none() && drc.selection.cues().next().is_none());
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

    /// Bare-footprint findings (such as courtyard overlap) step incrementally across max-size
    /// definitions without an indivisible whole-footprint resolution, cancel cleanly mid-flight,
    /// and frame the full union of both placements on completion.
    #[test]
    fn bare_footprint_inspection_batches_max_definitions_and_cancels_cleanly() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        for x_nm in [0_i64, 40_000_000] {
            session
                .apply(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()}))
                .unwrap();
            let symbol = session.project().unwrap().symbols().last().unwrap().id();
            session
                .apply(
                    pcbcraft_engine::PLACE_FOOTPRINT,
                    &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        let mut docs = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
        let fp_doc = docs.iter_mut().find(|(path, _)| path.starts_with("library/footprints/")).unwrap().1;
        let mut def: serde_json::Value = serde_json::from_slice(fp_doc).unwrap();
        let pads: Vec<_> = (0..1024)
            .map(|i| {
                json!({
                    "number": format!("{}", i + 1),
                    "center": {"x_nm": (i % 32) * 500_000, "y_nm": (i / 32) * 500_000},
                    "width_nm": 250_000,
                    "height_nm": 250_000,
                    "rotation": 0,
                    "shape": "rectangle",
                    "copper": "component_side"
                })
            })
            .collect();
        let silkscreen: Vec<_> = (0..64)
            .map(|i| {
                let pts: Vec<_> = (0..64).map(|k| json!({"x_nm": k * 300_000, "y_nm": i * 300_000})).collect();
                json!({"points": pts, "closed": true})
            })
            .collect();
        def["pads"] = json!(pads);
        def["silkscreen"] = json!(silkscreen);
        *fp_doc = serde_json::to_vec(&def).unwrap();
        let unconnected: Vec<_> = (3..=1024).map(|i| i.to_string()).collect();
        let board_doc = docs.iter_mut().find(|(path, _)| path.ends_with("board.json")).unwrap().1;
        let mut board_json: serde_json::Value = serde_json::from_slice(board_doc).unwrap();
        board_json["format"] = json!("pcbcraft-board/17");
        for fp in board_json["footprints"].as_array_mut().unwrap() {
            fp["unconnected_pads"] = json!(unconnected);
        }
        if let Some(assignments) = board_json.get_mut("assignments").and_then(serde_json::Value::as_array_mut) {
            for assignment in assignments {
                assignment["unconnected_pads"] = json!(unconnected);
            }
        }
        *board_doc = serde_json::to_vec(&board_json).unwrap();
        let project = pcbcraft_engine::persistence::decode_documents(&docs).unwrap();
        session.open_snapshot(project);
        let project = session.project().unwrap();
        let target = project.board_target().unwrap();
        let ids: Vec<_> = project.board_view(target).unwrap().footprint_ids().collect();
        assert_eq!(ids.len(), 2);
        let source = session.design_check_job(&json!({"board": target.board})).unwrap().source().clone();
        let overlap = pcbcraft_engine::board::drc::Violation {
            kind: Kind::CourtyardOverlap,
            message: "Courtyards overlap".into(),
            at: Point { x_nm: 20_000_000, y_nm: 0 },
            items: ids.clone(),
            nets: Vec::new(),
        };
        let mut drc = Drc::default();
        drc.install_test_findings(source, vec![overlap]);
        // Direct job stepping proves bounded incremental work per 256-unit slice.
        let mut job = inspection::Job::new(drc.result.as_ref().unwrap().source.clone(), Arc::clone(&drc.result.as_ref().unwrap().report), 0).unwrap();
        use jobs::Work as _;
        let t_slice = std::time::Instant::now();
        assert!(!job.step(256), "two max-definition footprints must not finish in one 256-unit slice");
        let slice_ms = t_slice.elapsed().as_secs_f64() * 1000.0;
        let t_rest = std::time::Instant::now();
        let mut slices = 1usize;
        while !job.step(256) {
            slices += 1;
            assert!(slices < 64, "bounded preparation should finish cleanly");
        }
        let total_ms = slice_ms + t_rest.elapsed().as_secs_f64() * 1000.0;
        #[cfg(not(debug_assertions))]
        eprintln!("MEASURE 2x_max_def_bare_footprints: slices={} first_slice_ms={:.3} total_ms={:.3}", slices, slice_ms, total_ms);
        #[cfg(debug_assertions)]
        let _ = (slice_ms, total_ms);
        // Focus + cancel mid-preparation must not publish stale focus.
        assert!(drc.focus_finding(&session, target, 0));
        drc.cancel_inspection();
        assert!(!drc.pending());
        for _ in 0..20 {
            let (_, focus) = drc.poll_inspection(&session, Some(target));
            assert!(focus.is_none());
        }
        // Re-focus and run to completion: union encloses both footprints' full extents.
        assert!(drc.focus_finding(&session, target, 0));
        let focused = (0..500)
            .find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(2));
                drc.poll_inspection(&session, Some(target)).1
            })
            .expect("bare-footprint inspection should complete");
        assert_eq!(focused.counterparts.footprints.into_iter().collect::<Vec<_>>(), ids);
        let [min, max] = focused.bounds.expect("bare-footprint union bounds");
        assert!(min.x_nm <= -125_000, "left footprint min x: {min:?}");
        // Right footprint at x=40mm with silkscreen extending +63*0.3mm = +18.9mm.
        assert!(max.x_nm >= 40_000_000 + 63 * 300_000, "right footprint max x: {max:?}");
        assert!(max.y_nm >= 63 * 300_000, "silkscreen max y: {max:?}");
    }
}
