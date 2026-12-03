//! View-local reference-copper checks. The native bounded queue owns calculation; cards never pour copper.
use crate::{
    board_drc::jobs::{Queue, Request},
    board_net_choice::ReferencePicker,
};
use egui::{Rect, Ui};
use pcbcraft_chrome::{automation, controls, properties, shell, workspace};
use pcbcraft_engine::{
    Session,
    board::{
        fill::{
            IslandComponent,
            coverage::{FillBasis, FindingKind, Method as GeometryMethod, NetBasis, State as CoverageState},
        },
        reference_check::{Evidence, Job, Method, Report, Side},
        reference_intent::{ManualReferenceNet, ReferenceNetBasis},
        view::{BoardTarget, BoardView},
        work::Source,
    },
};
use serde_json::{Value, json};
use uuid::Uuid;

/// Conservative region to reveal, never a claim about the point at its center.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Location {
    pub bounds_nm: [f64; 4],
    pub layer: Uuid,
    pub zone: Option<Uuid>,
}

/// A disposable selection is not a saved signal requirement.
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

/// Searchable presentation cached by electrical input, independent of PCB-only edits.
#[derive(Debug)]
struct NetLabels {
    basis: ReferenceNetBasis,
    labels: Vec<(Uuid, String)>,
}

/// Native Layout card: choice, running job and the authority of its last completed result.
#[derive(Debug)]
pub(super) struct State {
    pub open: bool,
    pub rect: Rect,
    collapsed: bool,
    profile: Option<Uuid>,
    manual_layer: Option<Uuid>,
    manual_net: Option<ManualReferenceNet>,
    owner: Option<(BoardTarget, u64)>,
    /// Labels are presentation only; never recalculate the net graph on every painted frame.
    nets: Option<NetLabels>,
    method: Method,
    submitted: Option<(Choice, Method)>,
    net_picker: ReferencePicker,
    queue: Queue<Job>,
    generation: u64,
    waiting: bool,
    result: Option<(Source, Report)>,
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
            manual_layer: None,
            manual_net: None,
            owner: None,
            nets: None,
            method: Method::ZoneFill,
            submitted: None,
            net_picker: ReferencePicker::default(),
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
    fn run(&mut self, session: &Session, board: BoardTarget, track: Uuid, choice: Choice) {
        self.focused = None;
        self.result = None;
        self.notice = None;
        self.submitted = Some((choice, self.method));
        match session.reference_check_job(&choice.request(session, board, track, self.method)) {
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
        self.net_picker.reset();
        self.rect = Rect::NOTHING;
        self.focused = None;
    }

    /// A range overlay is available only for the same source, track and chosen requirement.
    pub(super) fn location(&self, session: &Session, board: BoardTarget, track: Option<Uuid>) -> Option<Location> {
        let (source, report) = self.result.as_ref()?;
        (self.open
            && source.target() == board
            && source.is_current(session)
            && Some(report.track) == track
            && self.submitted.is_some_and(|(choice, method)| {
                method == self.method && choice.matches(self.profile, self.manual_layer, self.manual_net.as_ref().map(ManualReferenceNet::id))
            }))
        .then_some(self.focused)
        .flatten()
    }

    /// Temporary choices are scoped to one board/opening and cannot survive new split lineage.
    fn retain_selection(&mut self, session: &Session, board: BoardView<'_>) {
        let owner = (board.target, session.history_root_revision());
        if self.owner != Some(owner) {
            self.owner = Some(owner);
            self.profile = None;
            self.method = Method::ZoneFill;
            self.manual_layer = None;
            self.manual_net = None;
            self.net_picker.reset();
        } else if self.manual_net.as_mut().is_some_and(|net| !net.retain(board)) {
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

    /// Draw a read-only result and return the chosen extent, never a guessed point.
    pub(super) fn show(&mut self, ui: &Ui, area: Rect, session: &Session, board: BoardView<'_>, track: Option<Uuid>) -> Option<Location> {
        if !self.open {
            self.rect = Rect::NOTHING;
            return None;
        }
        let track_layer = track.and_then(|id| board.tracks().binary_search_by_key(&id, |t| t.id).ok()).map(|index| board.tracks()[index].layer);
        self.retain_selection(session, board);
        let layers: Vec<_> = board
            .setup()
            .into_iter()
            .flat_map(|setup| setup.copper_stack())
            .filter_map(|stratum| board.setup()?.layers().iter().find(|layer| layer.id == stratum.layer))
            .collect();
        let signal_index = track_layer.and_then(|id| layers.iter().position(|layer| layer.id == id));
        let selectable = board.reference_intent().profiles().iter().filter(|p| track_layer.is_some_and(|layer| p.signal(layer).is_some()));
        let selected = self.profile.and_then(|id| selectable.clone().find(|p| p.id == id));
        let mut run = None;
        let mut cancel = false;
        let mut close = false;
        let mut focus = None;
        let width = 320.;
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
                if selectable.clone().next().is_some() || self.profile.is_some() {
                    let trigger = controls::Choice::from_id_salt("reference_profile")
                        .selected_text(selected.map_or("Choose layer and net", |p| p.name.as_str()))
                        .width(ui.available_width())
                        .show_ui(ui, |ui| {
                            let option = ui.selectable_value(&mut self.profile, None, "Choose layer and net");
                            automation::publish(ui, &option, "reference_copper:profile:manual");
                            for p in selectable {
                                let option = ui.selectable_value(&mut self.profile, Some(p.id), &p.name);
                                automation::publish(ui, &option, format!("reference_copper:profile:{}", p.id));
                            }
                        })
                        .response;
                    automation::publish(ui, &trigger, "reference_copper:profile");
                }
                let choice = if track.is_none() {
                    ui.label(shell::dim("Select one straight track in Layout."));
                    None
                } else if let Some(id) = self.profile {
                    if !board.reference_intent().profile(id).is_some_and(|p| p.signals.iter().any(|row| Some(row.signal_layer) == track_layer)) {
                        ui.label(shell::dim("The chosen profile does not apply to this layer. Choose layer and net or another profile."));
                        None
                    } else {
                        Some(Choice::Profile(id))
                    }
                } else if let Some(signal) = signal_index {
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
                    layers.iter().enumerate().find(|(index, layer)| *index != signal && Some(layer.id) == self.manual_layer).and_then(
                        |(index, layer)| self.manual_net.as_ref().map(|net| Choice::Manual { layer: layer.id, net: net.id(), above: index < signal }),
                    )
                } else {
                    None
                };
                if choice.is_some() {
                    choose_method(ui, &mut self.method);
                }
                let submitted = choice.map(|choice| (choice, self.method));
                let ready = track.zip(choice);
                ui.horizontal(|ui| {
                    if controls::named_button(ui, ready.is_some() && !self.waiting, "Check reference copper", "reference_copper:check").clicked() {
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
                if track.is_some()
                    && self.result.as_ref().is_some_and(|(source, report)| {
                        source.target() == board.target && source.is_current(session) && Some(report.track) == track && self.submitted == submitted
                    })
                {
                    self.refresh_nets(board);
                }
                let Some((source, report)) = &self.result else { return };
                let current = source.target() == board.target && source.is_current(session);
                if !current {
                    ui.label(shell::dim("The board or fill changed. Check again before using the result."));
                    return;
                }
                if Some(report.track) != track || self.submitted != submitted {
                    ui.label(shell::dim("Selection changed. Check again before using the result."));
                    return;
                }
                ui.label(shell::dim(match self.method {
                    Method::ZoneFill => "Zone-fill coverage only; not an electrical return-path check.",
                    Method::FinishedMaterial => "Modeled finished copper only; not an electrical return-path check.",
                }));
                let layers = board.layers();
                let nets = self.nets.as_ref().map_or(&[][..], |nets| nets.labels.as_slice());
                let display_net = |net| net_name(nets, net).map_or_else(|| net.to_string(), str::to_owned);
                egui::ScrollArea::vertical().max_height(280.).id_salt("reference_copper_findings").show(ui, |ui| {
                    for row in &report.references {
                        let side = match row.side {
                            Side::Above => "Above",
                            Side::Below => "Below",
                        };
                        let layer =
                            layers.iter().find(|layer| layer.id == row.reference.layer).map_or("Reference layer", |layer| layer.name.as_str());
                        ui.label(format!("{side} · {layer}"));
                        ui.label(shell::dim(format!("Expected net: {}", display_net(row.reference.net))));
                        match &row.evidence {
                            Evidence::Pending { reason } | Evidence::Unavailable { reason } => {
                                ui.label(reason);
                            }
                            Evidence::Evaluated { geometry } => {
                                let finished = geometry.method == GeometryMethod::ProjectedTrackCapsuleFinishedMaterial;
                                let label = match (geometry.state, geometry.method) {
                                    (CoverageState::Covered, GeometryMethod::ProjectedTrackCapsuleFinishedMaterial) =>
                                        "Covered by the requested net's modeled finished copper",
                                    (CoverageState::Covered, _) => "Covered by the requested net's zone fill",
                                    (CoverageState::Uncovered, GeometryMethod::ProjectedTrackCapsuleNoAuthoredZones) =>
                                        "No authored zones on this reference layer. Draw a zone or review plane generation in Board Setup.",
                                    (CoverageState::Uncovered, GeometryMethod::ProjectedTrackCapsuleFinishedMaterial) =>
                                        "Expected finished copper is not proven under part of the track",
                                    (CoverageState::Uncovered, _) => "Requested net's zone fill is missing under part of the track",
                                    (CoverageState::Incomplete, _) => "Coverage work limit reached; no verdict",
                                };
                                ui.label(label);
                                if let Some(basis) = geometry.net_basis {
                                    ui.label(shell::dim(match basis {
                                        NetBasis::AcceptedBoard => "Net assignments: accepted board connectivity",
                                        NetBasis::LegacyLiveSchematic => "Net assignments: live schematic (no accepted board update)",
                                    }));
                                }
                                if let Some(basis) = geometry.fill_basis {
                                    ui.label(shell::dim(match basis {
                                        FillBasis::NotRequiredNoAuthoredZones => "No zones authored on this layer; no fill consulted",
                                        FillBasis::Ready => "Uses current retained zone fill",
                                    }));
                                }
                                if !geometry.matching.is_empty() {
                                    let floating = geometry.matching.iter().filter(|group| matches!(group.component, IslandComponent::Floating(_))).count();
                                    ui.label(shell::dim(format!(
                                        "Matching groups shown: {} touching modeled pad/track/via/arc copper, {floating} zone-only. No return anchor is proven.",
                                        geometry.matching.len() - floating
                                    )));
                                }
                                for (index, finding) in geometry.findings.iter().enumerate() {
                                    let (label, zone) = match &finding.kind {
                                        FindingKind::MissingExpected if finished => ("Show missing-copper range".into(), None),
                                        FindingKind::MissingExpected => ("Show missing-fill range".into(), None),
                                        FindingKind::WrongNet { net, zone } => (format!("Reveal {} zone", display_net(*net)), Some(*zone)),
                                        FindingKind::NoZoneFill => ("Show no-fill range".into(), None),
                                        FindingKind::OutsideStock => ("Show range outside board stock".into(), None),
                                        FindingKind::DrillOpening { object } => (format!("Show drill opening · {object}"), None),
                                        FindingKind::WrongNetCopper { net, .. } => (format!("Show {} copper", display_net(*net)), None),
                                        FindingKind::UnresolvedCopper { .. } => ("Show copper with unresolved net".into(), None),
                                    };
                                    let handle = format!("reference_copper:locate:{}:{index}", row.reference.layer);
                                    if controls::named_button(ui, true, label, handle).clicked() {
                                        focus = Some(Location { bounds_nm: finding.bounds_nm, layer: row.reference.layer, zone });
                                    }
                                }
                                if geometry.evidence_truncated {
                                    ui.label(shell::dim("Some findings or matching groups were omitted."));
                                }
                            }
                        }
                    }
                });
            },
        );
        self.rect = rect;
        if cancel {
            self.cancel();
        }
        if collapse {
            self.net_picker.reset();
            self.collapsed = !self.collapsed;
        }
        if close {
            self.close();
            return None;
        }
        if let Some((track, choice)) = run {
            self.run(session, board.target, track, choice);
        }
        if focus.is_some() {
            self.focused = focus;
        } else if self.result.as_ref().is_some_and(|(_, report)| Some(report.track) != track)
            || self.submitted.is_some_and(|(choice, method)| {
                method != self.method || !choice.matches(self.profile, self.manual_layer, self.manual_net.as_ref().map(ManualReferenceNet::id))
            })
        {
            self.focused = None;
        }
        focus
    }
}

/// One explicit method choice changes only the next check, never the board or profile.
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
