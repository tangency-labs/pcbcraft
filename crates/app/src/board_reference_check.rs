//! View-local reference-copper checks. The native bounded queue owns calculation; cards never pour copper.
use crate::board_drc::jobs::{Queue, Request};
use egui::{Rect, Ui};
use pcbcraft_chrome::{automation, controls, properties, shell, workspace};
use pcbcraft_engine::{
    Session,
    board::{
        fill::{
            IslandComponent,
            coverage::{FindingKind, State as CoverageState},
        },
        reference_check::{Evidence, Job, Report, Side},
        view::{BoardTarget, BoardView},
        work::Source,
    },
    schematic::Point,
};
use uuid::Uuid;

/// Native Layout card: choice, running job and the authority of its last completed result.
#[derive(Debug)]
pub(super) struct State {
    pub open: bool,
    pub rect: Rect,
    collapsed: bool,
    profile: Option<Uuid>,
    queue: Queue<Job>,
    generation: u64,
    waiting: bool,
    result: Option<(Source, Report)>,
    notice: Option<String>,
    focused: Option<Point>,
}

impl Default for State {
    /// New board views carry no reference selection, job or marker.
    fn default() -> Self {
        Self {
            open: false,
            rect: Rect::NOTHING,
            collapsed: false,
            profile: None,
            queue: Queue::default(),
            generation: 0,
            waiting: false,
            result: None,
            notice: None,
            focused: None,
        }
    }
}

impl State {
    /// Whether this view has an outstanding check that Escape can cancel.
    pub(super) fn pending(&self) -> bool {
        self.waiting
    }

    /// Drop publication for a canceled request before notifying the worker.
    pub(super) fn cancel(&mut self) {
        if self.waiting {
            self.generation = self.generation.wrapping_add(1);
            self.waiting = false;
            self.notice = Some("Reference check canceled.".into());
            self.queue.cancel();
        }
    }

    /// Poll one bounded queue. Same-revision fill replacement also discards its completion.
    pub(super) fn poll(&mut self, session: &Session, board: Option<BoardTarget>) -> bool {
        if self.waiting && !self.queue.current(session, board) {
            self.cancel();
            self.notice = Some("Board or copper fill changed; check again.".into());
        }
        let completion = self.queue.poll();
        let changed = completion.is_some();
        if let Some(completion) = completion.filter(|completion| completion.id == self.generation) {
            self.waiting = false;
            if Some(completion.source.target()) == board && completion.source.is_current(session) {
                match completion.report {
                    Ok(Some(report)) => self.result = Some((completion.source, report)),
                    Ok(None) => self.notice = Some("Reference check canceled.".into()),
                    Err(error) => self.notice = Some(error),
                }
            } else {
                self.notice = Some("Board or copper fill changed; check again.".into());
            }
        }
        changed || self.queue.busy()
    }

    /// Capture one request from the current board/view instead of retaining a mutable draft.
    fn run(&mut self, session: &Session, board: BoardTarget, track: Uuid, profile: Uuid) {
        self.focused = None;
        self.result = None;
        self.notice = None;
        match session
            .reference_check_job(&serde_json::json!({"board":board.board,"track":track,"profile":profile,"expected_revision":session.revision()}))
        {
            Ok(job) => {
                self.generation = self.generation.wrapping_add(1);
                self.queue.submit(Request { id: self.generation, job });
                self.waiting = true;
            }
            Err(error) => self.notice = Some(error.to_string()),
        }
    }

    /// Close this card and cancel outstanding work, without changing the document or saved profile.
    pub(super) fn close(&mut self) {
        self.cancel();
        self.open = false;
        self.rect = Rect::NOTHING;
        self.focused = None;
    }

    /// Active view markers are derived from a current result, never from old geometry or a label.
    pub(super) fn marker(&self, session: &Session, board: BoardTarget) -> Option<Point> {
        let (source, _) = self.result.as_ref()?;
        (self.open && source.target() == board && source.is_current(session)).then_some(self.focused).flatten()
    }

    /// Draw an ordinary results card and return a current location to center on, without editing.
    pub(super) fn show(&mut self, ui: &Ui, area: Rect, session: &Session, board: BoardView<'_>, track: Option<Uuid>) -> Option<Point> {
        if !self.open {
            self.rect = Rect::NOTHING;
            return None;
        }
        let track_layer = track.and_then(|id| board.tracks().binary_search_by_key(&id, |t| t.id).ok()).map(|index| board.tracks()[index].layer);
        let profiles = board.reference_intent().profiles();
        let selected = self.profile.and_then(|id| profiles.iter().find(|p| p.id == id));
        let mut run = None;
        let mut close = false;
        let mut focus = None;
        let width = if area.width() < 600. { area.width() } else { 320. };
        let (rect, collapse) = workspace::floating_card_width(
            ui,
            ui.scope_id().with("reference_copper"),
            "Reference copper",
            area,
            self.collapsed,
            true,
            width,
            |ui| {
                properties::inspector_body(ui);
                if profiles.is_empty() {
                    ui.label("Add a reference profile in Board Setup → Reference planes.");
                } else {
                    let trigger = controls::Choice::from_id_salt("reference_profile")
                        .selected_text(selected.map_or("Choose a reference profile", |p| p.name.as_str()))
                        .width(ui.available_width())
                        .show_ui(ui, |ui| {
                            for p in profiles {
                                let option = ui.selectable_value(&mut self.profile, Some(p.id), &p.name);
                                automation::publish(ui, &option, format!("reference_copper:profile:{}", p.id));
                            }
                        })
                        .response;
                    automation::publish(ui, &trigger, "reference_copper:profile");
                }
                let mapping = self.profile.and_then(|id| profiles.iter().find(|p| p.id == id));
                let ready = mapping.zip(track).filter(|(p, _)| track_layer.is_some_and(|layer| p.signal(layer).is_some()));
                if track.is_none() {
                    ui.label(shell::dim("Select one straight track in Layout."));
                } else if mapping.is_some() && ready.is_none() {
                    ui.label(shell::dim("The profile has no references for this signal layer."));
                }
                ui.horizontal(|ui| {
                    if controls::named_button(ui, ready.is_some() && !self.waiting, "Check reference copper", "reference_copper:check").clicked() {
                        run = ready.map(|(profile, track)| (track, profile.id));
                    }
                    if self.waiting && controls::named_button(ui, true, "Cancel", "reference_copper:cancel").clicked() {
                        self.cancel();
                    }
                    if controls::named_button(ui, true, "Close", "reference_copper:close").clicked() {
                        close = true;
                    }
                });
                if self.waiting {
                    ui.label(shell::dim("Checking the current copper fill…"));
                } else if let Some(notice) = &self.notice {
                    ui.label(shell::dim(notice));
                }
                let Some((source, report)) = &self.result else { return };
                let current = source.target() == board.target && source.is_current(session);
                if !current {
                    ui.label(shell::dim("The board or fill changed. Check again before using the result."));
                    return;
                }
                if Some(report.track) != track || Some(report.profile) != self.profile {
                    ui.label(shell::dim("Selection changed. Check this track and profile to show its result."));
                    return;
                }
                ui.label(shell::dim("Zone-fill coverage only; not a high-frequency return-path check."));
                let layers = board.layers();
                egui::ScrollArea::vertical().max_height(280.).id_salt("reference_copper_findings").show(ui, |ui| {
                    for row in &report.references {
                        let side = match row.side {
                            Side::Above => "Above",
                            Side::Below => "Below",
                        };
                        let layer =
                            layers.iter().find(|layer| layer.id == row.reference.layer).map_or("Reference layer", |layer| layer.name.as_str());
                        ui.label(format!("{side} · {layer}"));
                        ui.label(shell::dim(format!("Expected net: {}", row.reference.net)));
                        match &row.evidence {
                            Evidence::Unavailable { reason } => {
                                ui.label(reason);
                            }
                            Evidence::Evaluated { geometry } => {
                                let label = match geometry.state {
                                    CoverageState::Covered => "Covered by the requested net's zone fill",
                                    CoverageState::Uncovered => "Requested net's zone fill is missing under part of the track",
                                    CoverageState::Incomplete => "Coverage work limit reached; no verdict",
                                };
                                ui.label(label);
                                if !geometry.matching.is_empty() {
                                    let floating = geometry.matching.iter().filter(|group| matches!(group.component, IslandComponent::Floating(_))).count();
                                    ui.label(shell::dim(format!(
                                        "Matching groups shown: {} touching modeled pad/track/via/arc copper, {floating} zone-only. No return anchor is proven.",
                                        geometry.matching.len() - floating
                                    )));
                                }
                                for (index, finding) in geometry.findings.iter().enumerate() {
                                    let (label, detail) = match &finding.kind {
                                        FindingKind::MissingExpected => ("Locate missing reference fill", None),
                                        FindingKind::WrongNet { net, zone } => ("Locate other-net zone fill", Some(format!("Actual net: {net}\nZone: {zone}"))),
                                        FindingKind::NoZoneFill => ("Locate absence of zone fill", None),
                                    };
                                    let handle = format!("reference_copper:locate:{}:{index}", row.reference.layer);
                                    let response = controls::named_button(ui, true, label, handle);
                                    let response = if let Some(detail) = detail { response.on_hover_text(detail) } else { response };
                                    if response.clicked() {
                                        let [x0, y0, x1, y1] = finding.bounds_nm;
                                        focus = Some(Point { x_nm: ((x0 + x1) * 0.5).round() as i64, y_nm: ((y0 + y1) * 0.5).round() as i64 });
                                    }
                                }
                                if geometry.evidence_truncated {
                                    ui.label(shell::dim("Only the first findings are listed."));
                                }
                            }
                        }
                    }
                });
            },
        );
        self.rect = rect;
        if collapse {
            self.collapsed = !self.collapsed;
        }
        if close {
            self.close();
            return None;
        }
        if let Some((track, profile)) = run {
            self.run(session, board.target, track, profile);
        }
        if focus.is_some() {
            self.focused = focus;
        } else if self.result.as_ref().is_some_and(|(_, report)| Some(report.track) != track || Some(report.profile) != self.profile) {
            self.focused = None;
        }
        focus
    }
}
