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
    draft: Filter,
    applied: Filter,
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
            draft: Filter::default(),
            applied: Filter::default(),
            queue: Default::default(),
            generation: 0,
            waiting: false,
            notice: None,
        }
    }
}

/// Per-view report criteria, independent of the board's saved rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Filter {
    kind: Option<Kind>,
    net: String,
}

impl Filter {
    fn active(&self) -> bool {
        self.kind.is_some() || !self.net.is_empty()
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

const KINDS: &[Kind] = &[
    Kind::Clearance,
    Kind::Short,
    Kind::TrackWidth,
    Kind::ViaDiameter,
    Kind::ViaDrill,
    Kind::AnnularRing,
    Kind::Unconnected,
    Kind::NoOutline,
    Kind::AmbiguousOutline,
    Kind::OutsideBoard,
    Kind::EdgeClearance,
    Kind::CourtyardOverlap,
    Kind::SilkscreenClearance,
    Kind::SilkscreenUnavailable,
    Kind::RuleArea,
    Kind::ZoneNetUnavailable,
    Kind::ZoneDisconnected,
    Kind::ZoneFillUnavailable,
    Kind::NetClassConflict,
    Kind::ViaNetUnresolved,
    Kind::UnsupportedNetClasses,
    Kind::UnsupportedGeometry,
];

/// Move one row without wrapping; starting without a selection enters at the corresponding end.
fn step_index(focus: Option<usize>, len: usize, forward: bool) -> Option<usize> {
    match (focus, forward) {
        (None, true) => (len > 0).then_some(0),
        (None, false) => len.checked_sub(1),
        (Some(index), true) => index.checked_add(1).filter(|&next| next < len),
        (Some(index), false) => index.checked_sub(1).filter(|&next| next < len),
    }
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

impl Drc {
    /// Capture read-only checker work without preparing geometry on the interactive path.
    pub(super) fn run(&mut self, session: &pcbcraft_engine::Session, target: BoardTarget) -> Result<(), String> {
        let mut params = serde_json::json!({"board":target.board});
        if let Some(kind) = self.draft.kind {
            params["kind"] = serde_json::json!(kind);
        }
        if !self.draft.net.is_empty() {
            params["net"] = serde_json::json!(&self.draft.net);
        }
        let job = session.design_check_job(&params).map_err(|e| e.to_string())?;
        if self.applied != self.draft {
            self.result = None;
            self.applied = self.draft.clone();
        }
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
                if self.applied.active() {
                    return format!("DRC {} matching (filtered){stale}", ran.report.total);
                }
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
            properties::select(ui, "Kind", ui.id().with("drc_filter_kind"), self.draft.kind.map_or("All kinds", label), |ui| {
                ui.selectable_value(&mut self.draft.kind, None, "All kinds");
                for &kind in KINDS {
                    ui.selectable_value(&mut self.draft.kind, Some(kind), label(kind));
                }
            });
            properties::text_hint(ui, "Net", &mut self.draft.net, "All nets (exact name)");
            if self.draft != self.applied {
                if pcbcraft_chrome::controls::button(ui, "Apply filters").clicked() {
                    action = Action::Rerun;
                }
                ui.label(shell::dim("Results do not reflect unapplied filters."));
            }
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
            let navigable = current && !self.waiting;
            ui.label(shell::dim(format!("Revision {}", ran.source.revision())));
            let report = &ran.report;
            if self.applied.active() {
                let kind = self.applied.kind.map_or("All kinds", label);
                let net = if self.applied.net.is_empty() { "All nets" } else { &self.applied.net };
                ui.label(format!("{} matching (filtered) · {kind} · {net}", report.total));
            } else if report.total == 0 {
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
            let mut scroll_to = None;
            let len = report.violations.len();
            ui.add_enabled_ui(navigable && len > 0, |ui| {
                ui.horizontal(|ui| {
                    let previous = pcbcraft_chrome::controls::button(ui, "Previous finding");
                    let next = pcbcraft_chrome::controls::button(ui, "Next finding");
                    let keyboard = previous.has_focus() || next.has_focus();
                    let backward =
                        previous.clicked() || (keyboard && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)));
                    let forward =
                        next.clicked() || (keyboard && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)));
                    if matches!(action, Action::None)
                        && (backward || forward)
                        && let Some(index) = step_index(self.focus, len, !backward)
                        && let Some(violation) = report.violations.get(index)
                    {
                        self.focus = Some(index);
                        scroll_to = Some(index);
                        action = Action::Focus { at: violation.at, board: ran.source.target(), index };
                    }
                });
            });
            egui::ScrollArea::vertical().id_salt("board_drc_list").max_height(320.).show(ui, |ui| {
                for (index, violation) in report.violations.iter().enumerate() {
                    let text = format!("{} · {}", label(violation.kind), violation.message);
                    let row = ui.add_enabled(navigable, egui::Button::selectable(self.focus == Some(index), text));
                    if scroll_to == Some(index) {
                        row.scroll_to_me(Some(egui::Align::Center));
                    }
                    if row.clicked() {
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
    use serde_json::{Value, json};
    /// Each traversal visits the visible rows once, in order, with no wrap or empty-list selection.
    #[test]
    fn stepping_visits_each_matching_row_once_in_both_directions() {
        for (forward, expected) in [(true, vec![0, 1, 2]), (false, vec![2, 1, 0])] {
            let mut focus = None;
            let mut seen = Vec::new();
            for _ in 0..3 {
                focus = step_index(focus, 3, forward);
                seen.extend(focus);
            }
            assert_eq!(seen, expected);
            assert_eq!(step_index(focus, 3, forward), None);
            assert_eq!(step_index(None, 0, forward), None);
        }
    }

    /// A filtered zero is never shown as a clean board, and clearing restores the full result.
    #[test]
    fn filtered_total_is_explicit_and_unfiltered_check_restores_findings() {
        let mut session = Session::default();
        assert!(session.apply("project.new", &json!({"create_board":true})).is_ok());
        let Some(target) = session.project().and_then(|project| project.board_target()) else { panic!("fixture board missing") };
        let before_drawing = session.inspect();
        let outline = session
            .project()
            .unwrap()
            .board_view(target)
            .unwrap()
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
            .unwrap()
            .id;
        session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &json!({"board":target.board,"layer":outline,"closed":false,
            "points":[{"x_nm":0,"y_nm":0},{"x_nm":10_000_000,"y_nm":0}],"expected_revision":session.revision()}),
            )
            .unwrap();
        let before = session.snapshot().unwrap();
        let state = session.inspect();
        let mut drc = Drc::default();
        for (filter, status, markers) in [
            (Filter::default(), "DRC 1 issue", 1),
            (Filter { kind: Some(Kind::NoOutline), net: String::new() }, "DRC 1 matching (filtered)", 1),
            (Filter { kind: Some(Kind::NoOutline), net: "N1".into() }, "DRC 0 matching (filtered)", 0),
            (Filter::default(), "DRC 1 issue", 1),
        ] {
            drc.draft = filter;
            assert!(drc.run(&session, target).is_ok());
            for _ in 0..100 {
                drc.poll(&session, Some(target));
            }
            assert_eq!(drc.status(Some(target), session.revision()), status);
            assert_eq!(drc.markers(Some(target)).len(), markers);
        }
        drc.draft.net = "\u{00a0}".into();
        assert!(drc.run(&session, target).is_err());
        assert_eq!(drc.markers(Some(target)).len(), 1);
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.inspect(), state);
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(session.inspect()["project"], before_drawing["project"]);
    }

    /// The card forwards the entire qualified display name; it neither truncates nor merges
    /// two independent local nets whose authored labels alone already use 200 scalars.
    #[test]
    fn card_accepts_distinct_qualified_maximum_local_names() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        session.apply("sheet.create", &json!({"name":"Auxiliary","expected_revision":session.revision()})).unwrap();
        let sheets: Vec<_> = session.project().unwrap().sheets().map(|sheet| sheet.target.id()).collect();
        let primary = "𐐀".repeat(200);
        for sheet in sheets {
            session
                .apply(
                    "schematic.place_net_label",
                    &json!({"sheet":sheet,"name":primary,"style":"local","x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        let project = session.project().unwrap();
        let target = project.board_target().unwrap();
        let layer = project
            .board_view(target)
            .unwrap()
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
            .unwrap()
            .id;
        let registry = project.inspect_net_registry().unwrap();
        let mut names = Vec::new();
        for (index, row) in registry["nets"].as_array().unwrap().iter().enumerate() {
            let name = row["name"].as_str().unwrap();
            assert!(name.chars().count() > 200);
            let x = index as i64 * 20_000_000;
            let points = [[x, 0], [x + 10_000_000, 0], [x + 10_000_000, 10_000_000], [x, 10_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
            session
                .apply(
                    "pcb.add_zone",
                    &json!({"layer":layer,"target":{"kind":"derived","anchor":row["anchor"]},"points":points,"expected_revision":session.revision()}),
                )
                .unwrap();
            let zone = session.project().unwrap().board_view(target).unwrap().zones().iter().find(|zone| zone.points == points).unwrap();
            names.push((name.to_owned(), zone.id.to_string()));
        }
        assert_eq!(names.len(), 2);
        assert_ne!(names[0].1, names[1].1);
        session.execute("pcb.unfill_zones", &json!({})).unwrap();
        let revision = session.revision();
        let mut drc = Drc::default();
        for (name, zone) in names {
            drc.draft = Filter { kind: Some(Kind::ZoneFillUnavailable), net: name };
            drc.run(&session, target).unwrap();
            assert!((0..100).any(|_| {
                drc.poll(&session, Some(target));
                !drc.pending()
            }));
            assert_eq!(drc.status(Some(target), revision), "DRC 1 matching (filtered)");
            assert_eq!(drc.finding_items(&session, target, 0).unwrap(), [zone]);
        }
        assert_eq!(session.revision(), revision);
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
