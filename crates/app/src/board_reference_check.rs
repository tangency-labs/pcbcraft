//! View-local reference-copper checks. Native and Web use the same evidence and never pour copper.
#[cfg(not(target_arch = "wasm32"))]
use crate::board_drc::jobs::{Queue, Request, Work};
use crate::board_net_choice::ReferencePicker;
#[cfg(target_arch = "wasm32")]
mod web;
use egui::{Rect, Ui};
use pcbcraft_chrome::{automation, controls, properties, shell, workspace};
#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_engine::board::{reference_check::transition, reference_intent::ReferenceTarget, work::Progress};
use pcbcraft_engine::{
    Session,
    board::{
        fill::{
            IslandComponent,
            coverage::{Coverage, FillBasis, FindingKind, Method as GeometryMethod, NetBasis, State as CoverageState},
        },
        reference_check::{self, Evidence, Method, ResultRow, Side},
        reference_intent::{ManualReferenceNet, ReferenceNetBasis, ReferenceProfile},
        view::{BoardTarget, BoardView},
        work::Source,
    },
};
use serde_json::{Value, json};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, atomic::AtomicBool};
use uuid::Uuid;

/// Conservative region to reveal, never a claim about the point at its center.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Location {
    pub bounds_nm: [f64; 4],
    pub layer: Uuid,
    pub zone: Option<Uuid>,
    pub marker: Marker,
}

impl Location {
    /// Frame an implicated authored zone as well as its local finding so its edge can be picked.
    /// Material witnesses still frame the local overlap, and a missing zone leaves only the range.
    pub(super) fn frame_bounds_nm(self, board: BoardView<'_>) -> [f64; 4] {
        let mut bounds = self.bounds_nm;
        if self.marker == Marker::Finding
            && let Some(id) = self.zone
            && let Some(zone) = board.zones().iter().find(|zone| zone.id == id && zone.layer == self.layer)
        {
            for point in &zone.points {
                let (x, y) = (point.x_nm as f64, point.y_nm as f64);
                bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x), bounds[3].max(y)];
            }
        }
        bounds
    }
}

/// Separate positive material witnesses from deficit or diagnostic markers on the same canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Marker {
    Finding,
    MaterialWitness,
}

/// Existing Layout copper selection, not a separate picker or saved signal assignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Selection {
    Track { id: Uuid, layer: Uuid },
    Via(Uuid),
}

/// A disposable track comparison is not a saved signal requirement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Profile(Uuid),
    Manual { layer: Uuid, net: Uuid, above: bool },
}

impl Choice {
    /// Both entries submit the same engine command, requiring exactly one source.
    fn request(self, session: &Session, board: BoardTarget, track: Uuid, method: Method) -> Value {
        let mut params = json!({"board":board.board,"track":track,"expected_revision":session.revision()});
        if method != Method::ZoneFill {
            params["method"] = json!(method);
        }
        match self {
            Self::Profile(profile) => params["profile"] = json!(profile),
            Self::Manual { layer, net, above } => {
                params["references"] = json!({});
                params["references"][if above { "above" } else { "below" }] = json!({"layer":layer,"net":net});
            }
        }
        params
    }

    /// Compare the actual disposable controls before drawing a retained finding.
    fn matches(self, profile: Option<Uuid>, layer: Option<Uuid>, net: Option<Uuid>) -> bool {
        match self {
            Self::Profile(id) => profile == Some(id),
            Self::Manual { layer: id, net: expected, .. } => profile.is_none() && layer == Some(id) && net == Some(expected),
        }
    }
}

/// The exact input that owns a completion and its location, including all disposable controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Submission {
    Track {
        track: Uuid,
        choice: Choice,
        method: Method,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Transition {
        signal_via: Uuid,
        profile: Uuid,
        return_via: Option<Uuid>,
    },
}

impl Submission {
    /// Use the same revision-checked engine capture as native MCP. Neither check starts a pour.
    #[cfg(not(target_arch = "wasm32"))]
    fn job(self, session: &Session, board: BoardTarget) -> Result<CardJob, pcbcraft_engine::CommandError> {
        match self {
            Self::Track { track, choice, method } => {
                session.reference_check_job(&choice.request(session, board, track, method)).map(|job| CardJob::Track(Box::new(job)))
            }
            Self::Transition { signal_via, profile, return_via } => {
                let mut params = json!({"board":board.board,"signal_via":signal_via,"profile":profile,"expected_revision":session.revision()});
                if let Some(via) = return_via {
                    params["return_via"] = json!(via);
                }
                session.reference_transition_job(&params).map(|job| CardJob::Transition(Box::new(job)))
            }
        }
    }

    /// Browser exposures are limited to zone-only track checks. No fallback computes on the UI thread.
    #[cfg(target_arch = "wasm32")]
    fn job(self, session: &Session, board: BoardTarget) -> Result<reference_check::Job, pcbcraft_engine::CommandError> {
        let Self::Track { track, choice, method } = self;
        session.reference_check_job(&choice.request(session, board, track, method))
    }

    /// Match both the canvas selection and every relevant card control before reusing evidence.
    fn matches(self, state: &State, selection: Option<Selection>) -> bool {
        match self {
            Self::Track { track, choice, method } => {
                matches!(selection, Some(Selection::Track { id, .. }) if id == track)
                    && method == state.method
                    && choice.matches(state.profile, state.manual_layer, state.manual_net.as_ref().map(ManualReferenceNet::id))
            }
            #[cfg(not(target_arch = "wasm32"))]
            Self::Transition { signal_via, profile, return_via } => {
                selection == Some(Selection::Via(signal_via)) && state.transition_profile == Some(profile) && state.return_via == return_via
            }
        }
    }
}

/// Both typed engine jobs occupy the same bounded per-view worker slot.
#[cfg(not(target_arch = "wasm32"))]
enum CardJob {
    Track(Box<reference_check::Job>),
    Transition(Box<transition::Job>),
}

/// The card consumes native typed evidence, not its wire representation.
#[derive(Debug)]
enum CardReport {
    Track(reference_check::Report),
    #[cfg(not(target_arch = "wasm32"))]
    Transition {
        report: Box<transition::Report>,
        names: std::collections::BTreeMap<Uuid, String>,
    },
}

#[cfg(not(target_arch = "wasm32"))]
impl Work for CardJob {
    type Output = CardReport;

    /// Target, opening, revision and any observed fill determine publication authority.
    fn source(&self) -> &Source {
        match self {
            Self::Track(job) => job.source(),
            Self::Transition(job) => job.source(),
        }
    }

    /// The queue reports progress from the active engine variant only.
    fn progress(&self) -> Progress {
        match self {
            Self::Track(job) => job.progress(),
            Self::Transition(job) => job.progress(),
        }
    }

    /// Geometry work and its bounds live in the engine, never in a painted frame.
    fn step(&mut self, _budget: usize) -> bool {
        match self {
            Self::Track(job) => job.step(),
            Self::Transition(job) => job.step(),
        }
    }

    /// Forward a completed typed report (or cancellation) for source-checked publication.
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(match self {
            Self::Track(job) => job.take_report().map(CardReport::Track),
            Self::Transition(job) => job.take_report_with_names().map(|(report, names)| CardReport::Transition { report: Box::new(report), names }),
        })
    }

    /// Give the worker cancellation to sample between geometry operations.
    fn cancellation(&self) -> Option<Arc<AtomicBool>> {
        Some(match self {
            Self::Track(job) => job.cancellation(),
            Self::Transition(job) => job.cancellation(),
        })
    }
}

/// Searchable presentation cached by electrical input, independent of PCB-only edits.
#[derive(Debug)]
struct NetLabels {
    basis: ReferenceNetBasis,
    labels: Vec<(Uuid, String)>,
}

/// Layout card: choice, running job and the authority of its last completed result.
#[derive(Debug)]
pub(super) struct State {
    pub open: bool,
    pub rect: Rect,
    collapsed: bool,
    profile: Option<Uuid>,
    #[cfg(not(target_arch = "wasm32"))]
    transition_profile: Option<Uuid>,
    #[cfg(not(target_arch = "wasm32"))]
    return_via: Option<Uuid>,
    manual_layer: Option<Uuid>,
    manual_net: Option<ManualReferenceNet>,
    owner: Option<(BoardTarget, u64)>,
    /// Labels are presentation only; never recalculate the net graph on every painted frame.
    nets: Option<NetLabels>,
    method: Method,
    submitted: Option<Submission>,
    net_picker: ReferencePicker,
    #[cfg(not(target_arch = "wasm32"))]
    queue: Queue<CardJob>,
    #[cfg(not(target_arch = "wasm32"))]
    generation: u64,
    #[cfg(target_arch = "wasm32")]
    task: Option<Box<web::Task>>,
    waiting: bool,
    result: Option<(Source, CardReport)>,
    notice: Option<String>,
    focused: Option<Location>,
}

impl Default for State {
    /// New board views carry no reference selection, job or marker.
    fn default() -> Self {
        Self {
            open: false,
            rect: Rect::NOTHING,
            collapsed: false,
            profile: None,
            #[cfg(not(target_arch = "wasm32"))]
            transition_profile: None,
            #[cfg(not(target_arch = "wasm32"))]
            return_via: None,
            manual_layer: None,
            manual_net: None,
            owner: None,
            nets: None,
            method: Method::ZoneFill,
            submitted: None,
            net_picker: ReferencePicker::default(),
            #[cfg(not(target_arch = "wasm32"))]
            queue: Queue::default(),
            #[cfg(not(target_arch = "wasm32"))]
            generation: 0,
            #[cfg(target_arch = "wasm32")]
            task: None,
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
            self.waiting = false;
            self.notice = Some("Reference check canceled.".into());
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.generation = self.generation.wrapping_add(1);
                self.queue.cancel();
            }
            #[cfg(target_arch = "wasm32")]
            if let Some(mut task) = self.task.take() {
                task.cancel();
            }
        }
    }

    /// Poll one bounded queue. Same-revision fill replacement also discards its completion.
    #[cfg(not(target_arch = "wasm32"))]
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

    /// Browser ownership is one non-replaceable reservation per card, enrolled only on click.
    /// There is no foreground fallback or automatically queued retry at page capacity.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn poll(&mut self, session: &Session, board: Option<BoardTarget>) -> bool {
        let Some(mut task) = self.task.take() else { return false };
        if Some(task.source().target()) != board || !task.source().is_current(session) {
            task.cancel();
            self.waiting = false;
            self.notice = Some("Board or copper fill changed; check again.".into());
            return true;
        }
        match task.poll(session) {
            web::Poll::Pending(task) => self.task = Some(task),
            web::Poll::Ready(ready) => {
                let (source, report) = *ready;
                self.waiting = false;
                self.result = Some((source, CardReport::Track(report)));
            }
            web::Poll::Failed(error) => {
                self.waiting = false;
                self.notice = Some(error);
            }
        }
        true
    }

    /// Capture one request from the current board/view instead of retaining a mutable draft.
    fn run(&mut self, session: &Session, board: BoardTarget, submitted: Submission) {
        self.focused = None;
        self.result = None;
        self.notice = None;
        self.submitted = Some(submitted);
        #[cfg(not(target_arch = "wasm32"))]
        match submitted.job(session, board) {
            Ok(job) => {
                self.generation = self.generation.wrapping_add(1);
                self.queue.submit(Request { id: self.generation, job });
                self.waiting = true;
            }
            Err(error) => self.notice = Some(error.to_string()),
        }
        #[cfg(target_arch = "wasm32")]
        match submitted.job(session, board).map_err(|e| e.to_string()).and_then(web::Task::start) {
            Ok(task) => {
                self.task = Some(task);
                self.waiting = true;
            }
            Err(error) => self.notice = Some(error),
        }
    }

    /// Close this card and cancel outstanding work, without changing the document or saved profile.
    pub(super) fn close(&mut self) {
        self.cancel();
        self.open = false;
        self.net_picker.reset();
        self.rect = Rect::NOTHING;
        self.focused = None;
    }

    /// Reveal only the location owned by this selection, this exact check and its current source.
    pub(super) fn location(&self, session: &Session, board: BoardTarget, selection: Option<Selection>) -> Option<Location> {
        let (source, _) = self.result.as_ref()?;
        (self.open && source.target() == board && source.is_current(session) && self.matches_submission(selection)).then_some(self.focused).flatten()
    }

    /// Revoke an unpublished check before polling, even if the canvas changed selection
    /// after drawing the card on this pass. A previously published report remains source-gated.
    pub(super) fn cancel_changed_selection(&mut self, selection: Option<Selection>) -> bool {
        if self.waiting && !self.matches_submission(selection) {
            self.cancel();
            self.notice = Some("Selection or reference choice changed; check again.".into());
            return true;
        }
        false
    }

    /// Share input validity between result visibility and the canvas location.
    fn matches_submission(&self, selection: Option<Selection>) -> bool {
        self.submitted.is_some_and(|submitted| submitted.matches(self, selection))
    }

    /// Temporary choices are scoped to one board/opening and cannot survive new split lineage.
    fn retain_selection(&mut self, session: &Session, board: BoardView<'_>, selection: Option<Selection>) {
        let owner = (board.target, session.history_root_revision());
        if self.owner != Some(owner) {
            self.owner = Some(owner);
            self.profile = None;
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.transition_profile = None;
                self.return_via = None;
            }
            self.method = Method::ZoneFill;
            self.manual_layer = None;
            self.manual_net = None;
            self.net_picker.reset();
        } else if matches!(selection, Some(Selection::Track { .. })) && self.manual_net.as_mut().is_some_and(|net| !net.retain(board)) {
            self.manual_net = None;
            self.net_picker.reset();
            self.notice = Some("The expected net changed electrically. Choose it again before checking.".into());
        }
    }

    /// Refresh readable, exact choices when electrical inputs change; duplicate names get an
    /// identity prefix so even a clipped long name remains distinguishable in the menu.
    fn refresh_nets(&mut self, board: BoardView<'_>) {
        let basis = board.reference_net_basis();
        if let Some(previous) = self.nets.as_mut().filter(|previous| previous.basis.is_current(board)) {
            previous.basis = basis;
            return;
        }
        let mut labels: Vec<_> = board.reference_net_names().map(|net| (net.id, net.name.to_owned())).collect();
        let mut counts = std::collections::BTreeMap::new();
        for (_, label) in &labels {
            *counts.entry(label.clone()).or_insert(0usize) += 1;
        }
        for (id, label) in &mut labels {
            if counts[label] > 1 {
                *label = format!("{id} · {label}");
            }
        }
        self.nets = Some(NetLabels { basis, labels });
        self.net_picker.reset();
    }

    /// Collect track controls only for a straight track. Preserve the existing profile/manual and
    /// method choices without constructing any via availability graph.
    fn track_controls(&mut self, ui: &mut Ui, board: BoardView<'_>, track: Uuid, track_layer: Uuid) -> Option<Submission> {
        let selectable = board.reference_intent().profiles().iter().filter(|p| p.signal(track_layer).is_some());
        if selectable.clone().next().is_some() || self.profile.is_some() {
            choose_profile(ui, "reference_copper:profile", Some("Choose layer and net"), selectable, &mut self.profile);
        }
        let choice = if let Some(id) = self.profile {
            if !board.reference_intent().profile(id).is_some_and(|p| p.signal(track_layer).is_some()) {
                ui.label(shell::dim("The chosen profile does not apply to this layer. Choose layer and net or another profile."));
                return None;
            }
            Choice::Profile(id)
        } else {
            let setup = board.setup()?;
            let layers: Vec<_> = setup.copper_stack().filter_map(|stratum| setup.layers().iter().find(|layer| layer.id == stratum.layer)).collect();
            let signal = layers.iter().position(|layer| layer.id == track_layer)?;
            ui.label(shell::dim("Manual comparison, not an assigned signal requirement."));
            let layer_choice = layers.iter().enumerate().find(|(index, layer)| *index != signal && Some(layer.id) == self.manual_layer);
            pick(
                ui,
                "reference_copper:layer",
                layer_choice.map_or("Choose reference layer…", |(_, layer)| layer.name.as_str()),
                layers.iter().enumerate().filter(|(index, _)| *index != signal).map(|(_, layer)| (layer.id, layer.name.as_str())),
                &mut self.manual_layer,
            );
            self.refresh_nets(board);
            let nets = self.nets.as_ref().map_or(&[][..], |nets| nets.labels.as_slice());
            let selected = self.manual_net.as_ref().map(ManualReferenceNet::id);
            let net_label = if nets.is_empty() { "No registered nets on this board" } else { "Choose expected net…" };
            let label = selected.and_then(|id| net_name(nets, id)).unwrap_or(net_label);
            if let Some(net) = self.net_picker.show(ui, nets, selected, label) {
                self.manual_net = ManualReferenceNet::choose(board, net);
                self.notice = None;
            }
            let (index, layer) = layers.iter().enumerate().find(|(index, layer)| *index != signal && Some(layer.id) == self.manual_layer)?;
            Choice::Manual { layer: layer.id, net: self.manual_net.as_ref()?.id(), above: index < signal }
        };
        #[cfg(not(target_arch = "wasm32"))]
        choose_method(ui, &mut self.method);
        #[cfg(target_arch = "wasm32")]
        ui.label(shell::dim("Zone fill only in the browser. Use the desktop app for finished copper or via transitions."));
        Some(Submission::Track { track, choice, method: self.method })
    }

    /// The current Layout selection is the only nomination source. Checking never searches for a
    /// nearby via or infers a profile from routing; eligibility and physical proof belong to the job.
    #[cfg(not(target_arch = "wasm32"))]
    fn transition_controls(&mut self, ui: &mut Ui, board: BoardView<'_>, signal_via: Uuid) -> Option<Submission> {
        ui.label("Via transition");
        let profiles = board.reference_intent().profiles();
        if profiles.is_empty() {
            ui.label(shell::dim("Save a reference profile in Board Setup before checking a via transition."));
        } else {
            choose_profile(ui, "reference_copper:transition:profile", None, profiles.iter(), &mut self.transition_profile);
        }
        if let Some(via) = self.return_via {
            ui.label(shell::dim(format!("Nominated return via: {via}")));
            if controls::named_button(ui, true, "Clear return via", "reference_copper:transition:return:clear").clicked() {
                self.return_via = None;
                self.notice = None;
            }
        } else {
            ui.label(shell::dim("Optional: select and nominate a return via, then select the signal via."));
        }
        if controls::named_button(
            ui,
            self.return_via != Some(signal_via),
            "Nominate selected via as return",
            format!("reference_copper:transition:return:nominate:{signal_via}"),
        )
        .clicked()
        {
            self.return_via = Some(signal_via);
            self.notice = None;
        }
        if let Some(via) = self.return_via {
            if via == signal_via {
                ui.label(shell::dim("Select a different via for the signal transition."));
                return None;
            }
            if board.vias().binary_search_by_key(&via, |v| v.id).is_err() {
                ui.label(shell::dim("The nominated via is gone. Clear it or nominate an existing via."));
                return None;
            }
        }
        let profile = self.transition_profile.filter(|id| board.reference_intent().profile(*id).is_some())?;
        Some(Submission::Transition { signal_via, profile, return_via: self.return_via })
    }

    /// Draw both checks in the same card/queue and return only a current, chosen witness range.
    pub(super) fn show(&mut self, ui: &Ui, area: Rect, session: &Session, board: BoardView<'_>, selection: Option<Selection>) -> Option<Location> {
        if !self.open {
            self.rect = Rect::NOTHING;
            return None;
        }
        self.retain_selection(session, board, selection);
        let mut run = None;
        let mut cancel = false;
        let mut close = false;
        let mut focus = None;
        let (rect, collapse) =
            workspace::floating_card_width(ui, ui.scope_id().with("reference_copper"), "Reference copper", area, self.collapsed, true, 320., |ui| {
                properties::inspector_body(ui);
                let (ready, check_label) = match selection {
                    Some(Selection::Track { id, layer }) => (self.track_controls(ui, board, id, layer), "Check reference copper"),
                    #[cfg(not(target_arch = "wasm32"))]
                    Some(Selection::Via(via)) => (self.transition_controls(ui, board, via), "Check via transition"),
                    #[cfg(target_arch = "wasm32")]
                    Some(Selection::Via(_)) => {
                        ui.label(shell::dim("Via transitions require the desktop app. Select a straight track to check zone fill."));
                        (None, "Check reference copper")
                    }
                    None => {
                        ui.label(shell::dim(if cfg!(target_arch = "wasm32") {
                            "Select one straight track in Layout."
                        } else {
                            "Select one straight track or via in Layout."
                        }));
                        (None, "Check reference copper")
                    }
                };
                ui.horizontal(|ui| {
                    if controls::named_button(ui, ready.is_some() && !self.waiting, check_label, "reference_copper:check").clicked() {
                        run = ready;
                    }
                    if self.waiting && controls::named_button(ui, true, "Cancel", "reference_copper:cancel").clicked() {
                        cancel = true;
                    }
                    if controls::named_button(ui, true, "Close", "reference_copper:close").clicked() {
                        close = true;
                    }
                });
                if self.waiting {
                    ui.label(shell::dim("Checking reference copper…"));
                } else if let Some(notice) = &self.notice {
                    ui.label(shell::dim(notice));
                }
                let Some((source, _)) = &self.result else { return };
                if source.target() != board.target || !source.is_current(session) {
                    ui.label(shell::dim("The board or fill changed. Check again before using the result."));
                    return;
                }
                if !self.matches_submission(selection) {
                    ui.label(shell::dim("Selection changed. Check again before using the result."));
                    return;
                }
                if matches!(selection, Some(Selection::Track { .. })) {
                    self.refresh_nets(board);
                }
                let Some((_, report)) = self.result.as_ref() else { return };
                let display_net = |net| {
                    self.nets
                        .as_ref()
                        .filter(|nets| nets.basis.is_current(board))
                        .and_then(|nets| net_name(&nets.labels, net))
                        .map_or_else(|| net.to_string(), str::to_owned)
                };
                match report {
                    CardReport::Track(report) => {
                        ui.label(if report.profile.is_some() {
                            "Selected board profile — no schematic rule checked."
                        } else {
                            "Manual comparison — no schematic rule checked."
                        });
                        ui.label(match self.method {
                            Method::ZoneFill => "Zone fill only. Finished openings and return connections are not checked.",
                            Method::FinishedMaterial => "Modeled finished copper only. Return connections are not checked.",
                        });
                        if let Some(shared) = shared_zone_component(&report.references) {
                            ui.label(if shared {
                                "Same modeled fill group on both sides. Finished connectivity is not verified."
                            } else {
                                "Different modeled fill groups. Finished connectivity is not verified."
                            });
                        }
                        findings_scroll(ui, |ui| {
                            for row in &report.references {
                                show_reference(ui, board, row, "reference_copper", &display_net, &mut focus);
                            }
                        });
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    CardReport::Transition { report, names } => {
                        ui.label(shell::dim("Local copper evidence only; not an electrical return-path or signal-integrity check."));
                        let display_net = |net: Uuid| names.get(&net).cloned().unwrap_or_else(|| net.to_string());
                        findings_scroll(ui, |ui| show_transition(ui, board, report, &display_net, &mut focus));
                    }
                }
            });
        self.rect = rect;
        if cancel {
            self.cancel();
        }
        #[cfg(target_arch = "wasm32")]
        self.cancel_changed_selection(selection);
        if collapse {
            self.net_picker.reset();
            self.collapsed = !self.collapsed;
        }
        if close {
            self.close();
            return None;
        }
        if let Some(submitted) = run {
            self.run(session, board.target, submitted);
            return None;
        }
        if focus.is_some() {
            self.focused = focus;
        } else if !self.matches_submission(selection) {
            self.focused = None;
        }
        focus
    }
}

/// Both report kinds share the same bounded findings surface.
fn findings_scroll(ui: &mut Ui, rows: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical().max_height(280.).id_salt("reference_copper_findings").show(ui, rows);
}

/// Resolve only the addressed reference layer, never an inferred neighbor.
fn layer_name(board: BoardView<'_>, id: Uuid) -> &str {
    board.setup().and_then(|setup| setup.layers().iter().find(|layer| layer.id == id)).map_or("Reference layer", |layer| layer.name.as_str())
}

/// Compare only complete, single-group zone coverage on both sides of this one track.
/// Group IDs are meaningful only within this report's shared retained fill, and never name anchors.
fn shared_zone_component(rows: &[ResultRow]) -> Option<bool> {
    let [first, second] = rows else { return None };
    if first.side == second.side || first.reference.layer == second.reference.layer || first.reference.net != second.reference.net {
        return None;
    }
    let component = |row: &ResultRow| {
        let Evidence::Evaluated { geometry } = &row.evidence else { return None };
        let [group] = geometry.matching.as_slice() else { return None };
        (geometry.method == GeometryMethod::ProjectedTrackCapsuleZoneFill && geometry.state == CoverageState::Covered && !geometry.evidence_truncated)
            .then_some(group.component)
    };
    Some(component(first)? == component(second)?)
}

/// Render one projected track comparison and its exact engine findings, independent of whether
/// the track was selected directly or is a transition leg. Number multiple reported ranges for
/// one foreign net without conflating the ranges or changing their locator handles.
fn show_reference(
    ui: &mut Ui,
    board: BoardView<'_>,
    row: &ResultRow,
    prefix: &str,
    display_net: &impl Fn(Uuid) -> String,
    focus: &mut Option<Location>,
) {
    let side = match row.side {
        Side::Above => "Above",
        Side::Below => "Below",
    };
    ui.label(format!("{side} · {}", layer_name(board, row.reference.layer)));
    ui.label(shell::dim(format!("Expected net: {}", display_net(row.reference.net))));
    match &row.evidence {
        Evidence::Pending { reason } | Evidence::Unavailable { reason } => {
            ui.label(reason);
        }
        Evidence::Evaluated { geometry } => {
            let finished = geometry.method == GeometryMethod::ProjectedTrackCapsuleFinishedMaterial;
            let label = match (geometry.state, geometry.method) {
                (CoverageState::Covered, GeometryMethod::ProjectedTrackCapsuleFinishedMaterial) => {
                    "Modeled finished copper spans the whole projection."
                }
                (CoverageState::Covered, _) => "Retained zone fill spans the whole projection.",
                (CoverageState::Uncovered, GeometryMethod::ProjectedTrackCapsuleNoAuthoredZones) => {
                    "No authored zones on this reference layer. Draw a zone or review plane generation in Board Setup."
                }
                (CoverageState::Uncovered, GeometryMethod::ProjectedTrackCapsuleFinishedMaterial) => {
                    "Expected finished copper is not proven under part of the track"
                }
                (CoverageState::Uncovered, _) => "Requested net's zone fill is missing under part of the track",
                (CoverageState::Incomplete, GeometryMethod::ProjectedTrackCapsuleFinishedMaterial) if !geometry.findings.is_empty() => {
                    "Coverage work limit reached; only confirmed physical gaps are shown."
                }
                (CoverageState::Incomplete, _) => "Coverage work limit reached; no verdict",
            };
            ui.label(label);
            if let Some(basis) = geometry.net_basis {
                ui.label(shell::dim(match basis {
                    NetBasis::AcceptedBoard => "Net-assignment source: accepted board",
                    NetBasis::LegacyLiveSchematic => "Net-assignment source: live schematic (no accepted board update)",
                }));
            }
            if let Some(basis) = geometry.fill_basis {
                ui.label(shell::dim(match basis {
                    FillBasis::NotRequiredNoAuthoredZones => "No zones authored on this layer; no fill consulted",
                    FillBasis::Ready => "Uses current retained zone fill",
                }));
            }
            let mut foreign_ranges = std::collections::BTreeMap::<Uuid, (usize, usize)>::new();
            for finding in &geometry.findings {
                if let FindingKind::WrongNet { net, .. } = finding.kind {
                    foreign_ranges.entry(net).or_default().1 += 1;
                }
            }
            for (index, finding) in geometry.findings.iter().enumerate() {
                let (label, zone) = match &finding.kind {
                    FindingKind::MissingExpected if finished => ("Show expected-copper deficit".into(), None),
                    FindingKind::MissingExpected => ("Show missing-fill range".into(), None),
                    FindingKind::WrongNet { net, zone } => {
                        let (position, total) = foreign_ranges.entry(*net).or_default();
                        *position += 1;
                        let name = display_net(*net);
                        let label =
                            if *total == 1 { format!("Reveal {name} zone") } else { format!("Reveal {name} zone · range {position} of {total}") };
                        (label, Some(*zone))
                    }
                    FindingKind::NoZoneFill => ("Show no-fill range".into(), None),
                    FindingKind::OutsideStock => ("Show range outside board stock".into(), None),
                    FindingKind::DrillOpening { object } => (format!("Show drill opening · {object}"), None),
                    FindingKind::WrongNetCopper { net, .. } => (format!("Show {} copper", display_net(*net)), None),
                    FindingKind::UnresolvedCopper { .. } => ("Show copper with unresolved net".into(), None),
                };
                let handle = format!("{prefix}:locate:{}:{index}", row.reference.layer);
                if controls::named_button(ui, true, label, handle).clicked() {
                    *focus = Some(Location { bounds_nm: finding.bounds_nm, layer: row.reference.layer, zone, marker: Marker::Finding });
                }
            }
            show_matching_groups(ui, row.reference.layer, prefix, geometry, focus);
            if geometry.evidence_truncated {
                ui.label(shell::dim("Some findings or matching groups were omitted."));
            }
        }
    }
}

/// Explain the reported fill-model group kinds in the open disclosure and reveal only a
/// representative overlap and its authored zone, without selecting or editing the zone.
fn show_matching_groups(ui: &mut Ui, layer: Uuid, prefix: &str, geometry: &Coverage, focus: &mut Option<Location>) {
    if geometry.matching.is_empty() {
        return;
    }
    let handle = format!("{prefix}:matching:{layer}");
    let title = format!("Matching fill groups ({})", geometry.matching.len());
    controls::named_collapsing(ui, &handle, &title, false, None, handle.clone(), |ui| {
        if geometry.matching.iter().any(|group| matches!(group.component, IslandComponent::Copper(_))) {
            ui.add(egui::Label::new(shell::dim("Copper groups include modeled pad, track, via or arc copper.")).wrap());
        }
        if geometry.matching.iter().any(|group| matches!(group.component, IslandComponent::Floating(_))) {
            ui.add(egui::Label::new(shell::dim("Zone-only groups have no modeled pad, track, via or arc copper.")).wrap());
        }
        ui.add(egui::Label::new(shell::dim("Finished connectivity is not verified.")).wrap());
        for group in &geometry.matching {
            let (kind, id) = match group.component {
                IslandComponent::Copper(id) => ("copper", id),
                IslandComponent::Floating(id) => ("zone-only", id),
            };
            let button = format!("Show {kind} group {id} overlap");
            if controls::named_button(ui, true, button, format!("{handle}:{kind}:{id}")).clicked() {
                *focus = Some(Location { bounds_nm: group.bounds_nm, layer, zone: Some(group.zone), marker: Marker::MaterialWitness });
            }
        }
    });
}

/// Present topology, local contact and each leg separately: none proves a complete return path.
#[cfg(not(target_arch = "wasm32"))]
fn show_transition(
    ui: &mut Ui,
    board: BoardView<'_>,
    report: &transition::Report,
    display_net: &impl Fn(Uuid) -> String,
    focus: &mut Option<Location>,
) {
    match &report.topology {
        transition::Topology::Identified {
            signal_net,
            net_basis: transition::SignalNetBasis::AcceptedBoardModeledGroup,
            scope: transition::TopologyScope::OrdinaryRoutedCopperOnly,
        } => {
            ui.label("Two straight end contacts found in ordinary routed copper.");
            ui.label("Filled-zone branches and full signal topology were not checked.");
            ui.label(shell::dim(format!("Signal net (schematic name or UUID): {}", display_net(*signal_net))));
            ui.label(shell::dim("Net-assignment source: accepted board. Terminal continuity was not checked."));
        }
        transition::Topology::Unsupported { reason } | transition::Topology::Unavailable { reason } => {
            ui.label(reason);
        }
    }
    use transition::ReturnContact;
    let sides = match &report.return_contact {
        ReturnContact::NotChecked => {
            ui.label(shell::dim("Return-via contact not checked."));
            None
        }
        ReturnContact::Unsupported { reason, .. } | ReturnContact::Unavailable { reason } => {
            ui.label(reason);
            None
        }
        ReturnContact::DirectBoth { sides } => {
            ui.label("Nominated via directly contacts both local reference pieces.");
            Some(sides)
        }
        ReturnContact::NotBridged { sides } => {
            ui.label("Nominated via is separated from at least one local reference piece.");
            Some(sides)
        }
        ReturnContact::Unproven { sides } => {
            ui.label("Direct contact with both local reference pieces was not proven.");
            Some(sides)
        }
    };
    if let Some(sides) = sides {
        for side in sides {
            show_contact(ui, board, side, focus);
        }
    }
    for leg in &report.legs {
        ui.separator();
        ui.label(format!("Signal leg · {}", layer_name(board, leg.signal_layer)));
        if let Some(reason) = &leg.reason {
            ui.label(reason);
        }
        let prefix = format!("reference_copper:transition:leg:{}", leg.track);
        for row in &leg.references {
            show_reference(ui, board, row, &prefix, display_net, focus);
        }
    }
}

/// The positive-area marker uses the actual contact bounds. Without contact, locate only the
/// selected piece's local projection witness, not a hypothesized gap, point or current path.
#[cfg(not(target_arch = "wasm32"))]
fn show_contact(ui: &mut Ui, board: BoardView<'_>, side: &transition::ContactSide, focus: &mut Option<Location>) {
    let ReferenceTarget { layer, .. } = side.reference;
    let (status, label, bounds_nm) = match &side.contact {
        transition::Contact::PositiveArea { bounds_nm, .. } => ("Positive-area contact", "Show direct contact", *bounds_nm),
        transition::Contact::Separated { .. } => ("Separated", "Show local reference copper", side.piece.projection_bounds_nm),
        transition::Contact::Unproven => ("Contact unproven", "Show local reference copper", side.piece.projection_bounds_nm),
    };
    ui.label(shell::dim(format!("{} · {status}", layer_name(board, layer))));
    let handle = format!("reference_copper:transition:return:locate:{}:{}:{layer}", side.track, side.side.as_str());
    if controls::named_button(ui, true, label, handle).clicked() {
        *focus = Some(Location { bounds_nm, layer, zone: Some(side.piece.zone), marker: Marker::MaterialWitness });
    }
}

/// Reuse the bounded, board-local profile menu. Transitions require a saved profile, whereas
/// straight tracks may explicitly switch back to a manual layer/net comparison.
fn choose_profile<'a>(
    ui: &mut Ui,
    handle: &str,
    manual: Option<&str>,
    options: impl Iterator<Item = &'a ReferenceProfile> + Clone,
    current: &mut Option<Uuid>,
) {
    let label =
        current.and_then(|id| options.clone().find(|p| p.id == id)).map_or_else(|| manual.unwrap_or("Choose saved profile…"), |p| p.name.as_str());
    let trigger = controls::Choice::from_id_salt(handle)
        .selected_text(label)
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            if let Some(label) = manual {
                let option = ui.selectable_value(current, None, label);
                automation::publish(ui, &option, format!("{handle}:manual"));
            }
            for p in options {
                let option = ui.selectable_value(current, Some(p.id), &p.name);
                automation::publish(ui, &option, format!("{handle}:{}", p.id));
            }
        })
        .response;
    automation::publish(ui, &trigger, handle);
}

/// One explicit method choice changes only the next check, never the board or profile.
#[cfg(not(target_arch = "wasm32"))]
fn choose_method(ui: &mut Ui, current: &mut Method) {
    let options = [(Method::ZoneFill, "Zone fill only", "zone_fill"), (Method::FinishedMaterial, "Modeled finished copper", "finished_material")];
    let selected = options.iter().find(|(kind, _, _)| *kind == *current).map_or("Zone fill only", |(_, label, _)| *label);
    let response = controls::Choice::from_id_salt("reference_copper:method")
        .selected_text(selected)
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            for (kind, label, name) in options {
                let option = ui.selectable_value(current, kind, label);
                automation::publish(ui, &option, format!("reference_copper:method:{name}"));
            }
        })
        .response;
    automation::publish(ui, &response, "reference_copper:method");
}

/// Reuse the native picker row and publish the exact UUID choice, independent of its visible label.
fn pick<'a>(ui: &mut Ui, handle: &str, label: &str, options: impl IntoIterator<Item = (Uuid, &'a str)>, current: &mut Option<Uuid>) {
    let response = controls::Choice::from_id_salt(handle)
        .selected_text(label)
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            for (id, name) in options {
                let option = ui.selectable_value(current, Some(id), name);
                automation::publish(ui, &option, format!("{handle}:{id}"));
            }
        })
        .response;
    automation::publish(ui, &response, handle);
}

/// Resolve the current label without searching or coercing any other identity.
fn net_name(nets: &[(Uuid, String)], net: Uuid) -> Option<&str> {
    nets.binary_search_by_key(&net, |(id, _)| *id).ok().map(|index| nets[index].1.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::board::{fill::coverage::MatchingComponent, reference_intent::ReferenceTarget};

    /// A real canvas pick in the publication pass must retire an unfinished check, even when
    /// the document and Ready fill stay fixed. Completed current reports are a separate case.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_reference_check_retires_pending_submission_on_canvas_pick() {
        use egui_kittest::kittest::Queryable;
        use pcbcraft_engine::{ADD_TRACKS, REFILL_ZONES, persistence::encode_documents, schematic::Point};

        let mut h = crate::tests::fill_harness();
        h.set_size(egui::vec2(1600., 1050.));
        let target = h.state().views.active.board.target.unwrap();
        let view = h.state().session.project().unwrap().board_view(target).unwrap();
        let zone = &view.zones()[0];
        let (reference, net) = (zone.layer, zone.net);
        let signal = view.setup().unwrap().copper_stack().last().unwrap().layer;
        let points = |y_nm| [Point { x_nm: 2_000_000, y_nm }, Point { x_nm: 5_000_000, y_nm }];
        for y in [-2_000_000, 2_000_000] {
            let session = &mut h.state_mut().session;
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":target.board,"layer":signal,"width_nm":250_000,"points":points(y),"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        h.state_mut().session.execute(REFILL_ZONES, &json!({"board":target.board})).unwrap();
        let view = h.state().session.project().unwrap().board_view(target).unwrap();
        let [a, b] = [-2_000_000, 2_000_000].map(|y| view.tracks().iter().find(|track| track.start.y_nm == y).unwrap().id);
        {
            let board = &mut h.state_mut().views.active.board;
            board.reference_check.open = true;
            board.set_layer(&signal.to_string(), true, Some(true));
            board.tracks.selected = [a].into();
        }
        h.run();
        let app = h.state_mut();
        let card = &mut app.views.active.board.reference_check;
        card.manual_layer = Some(reference);
        card.manual_net = ManualReferenceNet::choose(app.session.project().unwrap().board_view(target).unwrap(), net);
        assert!(card.manual_net.is_some());
        h.run();

        let revision = h.state().session.revision();
        let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let (generation, fill) = h.state().session.project().unwrap().board_view(target).unwrap().completed_zone_fill().unwrap();
        let position = |h: &egui_kittest::Harness<'_, crate::PcbApp>, y_nm| {
            let canvas = h.get_by_label("PCB canvas").rect();
            h.state().views.active.camera.screen(Point { x_nm: 3_500_000, y_nm }, canvas)
        };
        let submission = Submission::Track { track: a, choice: Choice::Manual { layer: reference, net, above: true }, method: Method::ZoneFill };
        let pos = position(&h, 2_000_000);
        h.hover_at(pos);
        h.run();
        let app = h.state_mut();
        app.views.active.board.reference_check.run(&app.session, target, submission);
        assert!(app.views.active.board.reference_check.pending());
        // Feed the click in one application pass. Harness::event steps each queued event
        // separately, which would allow a poll before the canvas commits the pick.
        h.input_mut().events.extend([true, false].map(|pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }));
        h.step();
        let app = h.state();
        assert_eq!(app.views.active.board.tracks.selected, [b].into(), "test must select B on the real canvas");
        assert_eq!(app.session.revision(), revision);
        let (after, after_fill) = app.session.project().unwrap().board_view(target).unwrap().completed_zone_fill().unwrap();
        assert_eq!(after, generation);
        assert!(std::sync::Arc::ptr_eq(&fill, &after_fill));
        let card = &app.views.active.board.reference_check;
        assert!(!card.pending());
        assert!(card.result.is_none(), "the unpublished A report must be retired on the B pick");

        let pos = position(&h, -2_000_000);
        crate::tests::click_canvas_at(&mut h, pos);
        let app = h.state_mut();
        assert_eq!(app.views.active.board.tracks.selected, [a].into());
        assert!(app.views.active.board.reference_check.result.is_none());
        app.views.active.board.reference_check.run(&app.session, target, submission);
        h.run();
        let app = h.state();
        let (_, CardReport::Track(report)) = app.views.active.board.reference_check.result.as_ref().unwrap() else { panic!("real track report") };
        assert_eq!(report.track, a);
        assert_eq!(report.fill_generation, Some(generation));
        let pos = position(&h, 2_000_000);
        crate::tests::click_canvas_at(&mut h, pos);
        assert_eq!(h.state().views.active.board.tracks.selected, [b].into());
        let pos = position(&h, -2_000_000);
        crate::tests::click_canvas_at(&mut h, pos);
        let app = h.state();
        assert_eq!(app.views.active.board.tracks.selected, [a].into());
        assert!(app.views.active.board.reference_check.result.is_some(), "a report published before switching is still current");
        assert_eq!(encode_documents(app.session.snapshot().unwrap()).unwrap(), bytes);
    }

    /// An auxiliary presentation can hide the board canvas without hiding its layout leaf.
    /// The post-paint host must retire pending work before polling, even though its source and selection still match.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn reference_check_cancels_when_parts_library_replaces_board_canvas() {
        use crate::{PcbApp, Workspace, editor_layout::HostId};
        use egui_kittest::kittest::Queryable;
        use pcbcraft_engine::{ADD_TRACKS, REFILL_ZONES, schematic::Point};

        let mut h = crate::tests::fill_harness();
        let app = h.state_mut();
        let target = app.views.active.board.target.unwrap();
        let view = app.session.project().unwrap().board_view(target).unwrap();
        let (reference, net) = (view.zones()[0].layer, view.zones()[0].net);
        let signal = view.setup().unwrap().copper_stack().last().unwrap().layer;
        let points = [Point { x_nm: 2_000_000, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }];
        app.session
            .apply(
                ADD_TRACKS,
                &json!({"board":target.board,"layer":signal,"width_nm":250_000,"points":points,"expected_revision":app.session.revision()}),
            )
            .unwrap();
        app.session.execute(REFILL_ZONES, &json!({"board":target.board})).unwrap();
        let track = app.session.project().unwrap().board_view(target).unwrap().tracks()[0].id;
        let board = &mut app.views.active.board;
        board.set_layer(&signal.to_string(), true, Some(true));
        board.tracks.selected = [track].into();
        board.reference_check.open = true;
        h.run();

        let app = h.state_mut();
        let id = app.views.active.id();
        let view = app.session.project().unwrap().board_view(target).unwrap();
        let card = &mut app.views.active.board.reference_check;
        card.manual_layer = Some(reference);
        card.manual_net = ManualReferenceNet::choose(view, net);
        let submission = Submission::Track { track, choice: Choice::Manual { layer: reference, net, above: true }, method: Method::ZoneFill };
        card.run(&app.session, target, submission);
        assert!(card.pending() && card.queue.current(&app.session, Some(target)));
        // Enter the auxiliary presentation without native release_input cancelling first;
        // Web release_input intentionally does not retire a check when focus alone moves.
        app.views.active.library = Some(Default::default());
        h.step();

        let app = h.state();
        let pane = &app.views.active;
        assert_eq!(pane.id(), id);
        assert_eq!(pane.workspace, Workspace::Board);
        assert!(pane.library.is_some() && app.views.hosts[&HostId::ROOT].layout.visible_views().contains(&id));
        assert!(h.query_by_label("PCB canvas").is_none());
        let view = app.session.project().unwrap().board_view(target).unwrap();
        let card = &pane.board.reference_check;
        assert!(card.matches_submission(PcbApp::reference_check_selection(&pane.board, view)));
        assert!(!card.pending());
        assert_eq!(card.notice.as_deref(), Some("Reference check canceled."));
        assert!(card.result.is_none());
    }

    /// The real row renderer presents an incomplete finished-material proof and still
    /// offers a locator for a confirmed bore, without presenting any uncertain range.
    #[test]
    fn incomplete_finished_row_keeps_only_the_reported_physical_locator() {
        use egui_kittest::{Harness, kittest::Queryable};

        let app = crate::tests::fill_harness();
        let session = &app.state().session;
        let board = session.project().unwrap().boards().next().unwrap();
        let zone = &board.zones()[0];
        let bounds = [9_910_000., 9_910_000., 10_090_000., 10_090_000.];
        let row = ResultRow {
            side: Side::Above,
            reference: ReferenceTarget { layer: zone.layer, net: zone.net },
            evidence: Evidence::Evaluated {
                geometry: Coverage {
                    method: GeometryMethod::ProjectedTrackCapsuleFinishedMaterial,
                    state: CoverageState::Incomplete,
                    projected_bounds_nm: [1_875_000., 1_875_000., 18_125_000., 18_125_000.],
                    findings: vec![pcbcraft_engine::board::fill::coverage::Finding {
                        kind: FindingKind::DrillOpening { object: "fixture bore".into() },
                        bounds_nm: bounds,
                        area_nm2: Some(std::f64::consts::PI * 90_000_f64.powi(2)),
                    }],
                    matching: vec![],
                    evidence_truncated: false,
                    fill_basis: Some(FillBasis::Ready),
                    net_basis: Some(NetBasis::LegacyLiveSchematic),
                },
            },
        };
        let mut h = Harness::new_ui_state(|ui, focus| show_reference(ui, board, &row, "reference_copper", &|_| "GND".into(), focus), None);
        h.run();
        h.get_by_label("Coverage work limit reached; only confirmed physical gaps are shown.");
        assert!(h.query_by_label("Show expected-copper deficit").is_none());
        h.get_by_label("Show drill opening · fixture bore").click();
        h.run();
        assert_eq!(*h.state(), Some(Location { bounds_nm: bounds, layer: zone.layer, zone: None, marker: Marker::Finding }));
    }

    /// Equal counts (or equal numeric IDs from different namespaces) cannot stand in for a group.
    #[test]
    fn reference_component_summary_requires_complete_comparable_witnesses() {
        let row = |side, layer, component| ResultRow {
            side,
            reference: ReferenceTarget { layer: Uuid::from_u128(layer), net: Uuid::from_u128(3) },
            evidence: Evidence::Evaluated {
                geometry: Coverage {
                    method: GeometryMethod::ProjectedTrackCapsuleZoneFill,
                    state: CoverageState::Covered,
                    projected_bounds_nm: [0., 0., 1., 1.],
                    findings: vec![],
                    matching: vec![MatchingComponent { zone: Uuid::from_u128(layer + 3), component, bounds_nm: [0., 0., 1., 1.] }],
                    evidence_truncated: false,
                    fill_basis: None,
                    net_basis: None,
                },
            },
        };
        let above = |component| row(Side::Above, 1, component);
        let below = |component| row(Side::Below, 2, component);
        assert_eq!(shared_zone_component(&[above(IslandComponent::Copper(1)), below(IslandComponent::Copper(2))]), Some(false));
        assert_eq!(shared_zone_component(&[above(IslandComponent::Copper(1)), below(IslandComponent::Copper(1))]), Some(true));
        assert_eq!(shared_zone_component(&[above(IslandComponent::Copper(1)), below(IslandComponent::Floating(1))]), Some(false));
        let mut rows = [above(IslandComponent::Copper(1)), below(IslandComponent::Copper(1))];
        let Evidence::Evaluated { geometry } = &mut rows[1].evidence else { unreachable!() };
        geometry.evidence_truncated = true;
        assert_eq!(shared_zone_component(&rows), None);
        rows[1] = below(IslandComponent::Copper(1));
        rows[1].reference.net = Uuid::nil();
        assert_eq!(shared_zone_component(&rows), None);
        rows[1] = below(IslandComponent::Copper(1));
        rows[1].evidence = Evidence::Pending { reason: "fill pending".into() };
        assert_eq!(shared_zone_component(&rows), None);
    }
}
