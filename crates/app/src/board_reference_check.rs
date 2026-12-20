//! Native Layout inspection of retained reference-zone fill. Checking never pours copper.
use crate::{
    board_drc::jobs::{Queue, Request},
    board_net_choice::ReferencePicker,
};
use egui::{Rect, Ui};
use pcbcraft_chrome::{MenuItem, automation, controls, properties, shell, units, workspace};
use pcbcraft_engine::{
    Session,
    board::{
        fill::IslandComponent,
        reference_check::nets::{ManualReferenceNet, ReferenceNetBasis},
        reference_check::{Coverage, EdgeMargin, Evidence, FindingKind, Job, Method, Report, ResultRow, Side, State as CoverageState},
        view::{BoardTarget, BoardView},
        work::Source,
    },
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

#[cfg(test)]
mod tests;

/// Conservative region to reveal, never a claim about the point at its center.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Location {
    pub bounds_nm: [f64; 4],
    pub layer: Uuid,
    pub zone: Option<Uuid>,
    pub marker: Marker,
}

impl Location {
    /// Include an implicated authored zone when framing a deficit so its edge can be picked.
    /// A matching witness frames only its local overlap, even if a zone outline is also shown.
    pub(super) fn frame_bounds_nm(self, board: BoardView<'_>) -> [f64; 4] {
        let mut bounds = self.bounds_nm;
        let zones = board.zones();
        if self.marker == Marker::Finding
            && let Some(id) = self.zone
            && let Ok(index) = zones.binary_search_by_key(&id, |zone| zone.id)
            && zones[index].layers.contains(&self.layer)
        {
            for point in &zones[index].points {
                let (x, y) = (point.x_nm as f64, point.y_nm as f64);
                bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x), bounds[3].max(y)];
            }
        }
        bounds
    }
}

/// Distinguish a deficit from a representative positive overlap on the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Marker {
    Finding,
    MaterialWitness,
}

/// The host's existing single straight-track selection, not a saved signal assignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Selection {
    Track { id: Uuid, layer: Uuid },
}

/// A check uses a single disposable, exact layer/net comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Profile(Uuid),
    Manual { layer: Uuid, net: Uuid, side: Side },
}

/// Complete control input owning publication and any subsequent locator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Submission {
    selection: Selection,
    choice: Choice,
    minimum_edge_margin_nm: Option<i64>,
}

impl Submission {
    /// Submit the same revision-checked zone-only request as MCP; a manual side is never inferred by the job.
    fn request(self, session: &Session, board: BoardTarget) -> Value {
        let Selection::Track { id, .. } = self.selection;
        let mut params = json!({"board":board.board,"track":id,"expected_revision":session.revision()});
        match self.choice {
            Choice::Profile(profile) => params["profile"] = json!(profile),
            Choice::Manual { layer, net, side } => {
                params["references"] = json!({(side.as_str()): {"layer":layer,"net":net}});
            }
        }
        if let Some(margin) = self.minimum_edge_margin_nm {
            params["minimum_edge_margin_nm"] = json!(margin);
        }
        params
    }

    /// Verify the selected track and exact disposable controls, not their labels.
    /// Source currentness separately protects the physical side against stack edits.
    fn matches(self, state: &State, selection: Option<Selection>) -> bool {
        Some(self.selection) == selection
            && state.parsed_edge_margin().ok() == Some(self.minimum_edge_margin_nm)
            && match self.choice {
                Choice::Profile(profile) => state.profile == Some(profile),
                // Selecting a profile retires the manual choice, so a stale manual report or
                // locator cannot survive the switch.
                Choice::Manual { layer, net, .. } => {
                    state.profile.is_none() && state.manual_layer == Some(layer) && state.manual_net.as_ref().map(ManualReferenceNet::id) == Some(net)
                }
            }
    }
}

/// Exactly one submission owns either an outstanding request or a published report.
#[derive(Debug)]
enum Check {
    Running { submitted: Submission, generation: u64 },
    Published { submitted: Submission, source: Box<Source>, report: Report },
}

/// Searchable presentation cached by electrical input, independent of PCB-only edits.
#[derive(Debug)]
struct NetLabels {
    basis: ReferenceNetBasis,
    labels: Vec<(Uuid, String)>,
}

/// Disposable controls, worker and inspection state for one native Layout view.
#[derive(Debug)]
pub(super) struct State {
    pub open: bool,
    pub rect: Rect,
    collapsed: bool,

    profile: Option<Uuid>,
    manual_layer: Option<Uuid>,
    manual_net: Option<ManualReferenceNet>,
    edge_margin_text: String,
    edge_margin_unit: units::Unit,
    owner: Option<(BoardTarget, u64)>,
    nets: Option<NetLabels>,
    net_picker: ReferencePicker,
    queue: Queue<Job>,
    generation: u64,
    check: Option<Check>,
    notice: Option<String>,
    focused: Option<Location>,
}

impl Default for State {
    /// An unopened card does not capture board data or start a worker.
    fn default() -> Self {
        Self {
            open: false,
            rect: Rect::NOTHING,
            collapsed: false,

            profile: None,
            manual_layer: None,
            manual_net: None,
            edge_margin_text: String::new(),
            edge_margin_unit: units::Unit::Mm,
            owner: None,
            nets: None,
            net_picker: ReferencePicker::default(),
            queue: Queue::default(),
            generation: 0,
            check: None,
            notice: None,
            focused: None,
        }
    }
}

impl State {
    /// Whether this view has an outstanding check that Escape can cancel.
    pub(super) fn pending(&self) -> bool {
        matches!(self.check, Some(Check::Running { .. }))
    }

    /// Revoke publication before signaling cancellation; the bounded queue drains without blocking.
    pub(super) fn cancel(&mut self) {
        if self.pending() {
            self.check = None;
            self.notice = Some("Reference check canceled.".into());
            self.queue.cancel();
        }
    }

    /// Poll after the host has applied selection changes. A new generation, board or fill cannot
    /// receive a predecessor's result, even when an obsolete worker is still draining.
    pub(super) fn poll(&mut self, session: &Session, board: Option<BoardTarget>) -> bool {
        if self.pending() && !self.queue.current(session, board) {
            self.cancel();
            self.notice = Some("Board or copper fill changed; check again.".into());
        }
        let Some(completion) = self.queue.poll() else { return self.queue.busy() };
        if let Some(Check::Running { submitted, generation }) = self.check
            && completion.id == generation
        {
            self.check = None;
            if Some(completion.source.target()) == board && completion.source.is_current(session) {
                match completion.report {
                    Ok(Some(report)) => self.check = Some(Check::Published { submitted, source: Box::new(completion.source), report }),
                    Ok(None) => self.notice = Some("Reference check canceled.".into()),
                    Err(error) => self.notice = Some(error),
                }
            } else {
                self.notice = Some("Board or copper fill changed; check again.".into());
            }
        }
        true
    }

    /// Capture and schedule from the current immutable board; no fill or document edit is started.
    fn run(&mut self, session: &Session, board: BoardTarget, submitted: Submission) {
        self.focused = None;
        self.check = None;
        self.notice = None;
        match session.reference_check_job(&submitted.request(session, board)) {
            Ok(job) => {
                self.generation = self.generation.wrapping_add(1);
                self.queue.submit(Request { id: self.generation, job });
                self.check = Some(Check::Running { submitted, generation: self.generation });
            }
            Err(error) => self.notice = Some(error.to_string()),
        }
    }

    /// Close and retire this inspection without changing the document.
    pub(super) fn close(&mut self) {
        self.cancel();
        self.open = false;
        self.rect = Rect::NOTHING;
        self.net_picker.reset();
        self.check = None;
        self.notice = None;
        self.focused = None;
    }

    /// Use the same selection/source guard for the card and the canvas, including when a
    /// same-revision repour invalidates a previously displayed overlay.
    pub(super) fn location(&self, session: &Session, board: BoardTarget, selection: Option<Selection>) -> Option<Location> {
        let location = self.focused?;
        let Some(Check::Published { submitted, source, .. }) = &self.check else { return None };
        (self.open && submitted.matches(self, selection) && source.target() == board && source.is_current(session)).then_some(location)
    }

    /// Only cards with publication authority or a retained manual choice need board/selection
    /// resolution between frames. A closed or unopened idle card never discovers net choices.
    pub(super) fn needs_sync(&self) -> bool {
        self.pending() || self.focused.is_some() || self.manual_net.is_some()
    }

    /// Refresh identity and revoke stale locators even when the card body is collapsed, a different
    /// view is active, or the latest canvas selection arrived after drawing. Call before polling.
    pub(super) fn sync(&mut self, session: &Session, board: Option<BoardView<'_>>, selection: Option<Selection>) -> bool {
        let changed = self.retain_choices(session, board);
        let selection_changed = self.cancel_changed_selection(selection);
        let stale_location = self.focused.is_some() && board.and_then(|board| self.location(session, board.target, selection)).is_none();
        if stale_location {
            self.focused = None;
        }
        changed || selection_changed || stale_location
    }

    /// Retire an unpublished request before polling even if the canvas selected a new track
    /// after the card was drawn. A published current report can be revisited, but not its locator.
    fn cancel_changed_selection(&mut self, selection: Option<Selection>) -> bool {
        match self.check.as_ref() {
            Some(Check::Running { submitted, .. }) if !submitted.matches(self, selection) => {
                self.cancel();
                self.notice = Some("Selection or reference choice changed; check again.".into());
                true
            }
            Some(Check::Published { submitted, .. }) if !submitted.matches(self, selection) => self.focused.take().is_some(),
            _ => false,
        }
    }

    /// Scope temporary choices to one board opening. An exact manual choice cannot silently
    /// survive a net change that requires fresh branch evidence.
    fn retain_choices(&mut self, session: &Session, board: Option<BoardView<'_>>) -> bool {
        let owner = board.map(|board| (board.target, session.history_root_revision()));
        if self.owner != owner {
            self.owner = owner;
            self.manual_layer = None;
            self.manual_net = None;
            self.nets = None;
            self.net_picker.reset();
            return true;
        }
        // Retain on Undo even without a selected track; dropping removed branches now makes
        // their return on Redo a new electrical choice, not a reusable old attestation.
        if let Some(board) = board
            && self.manual_net.as_mut().is_some_and(|net| !net.retain(board))
        {
            self.manual_net = None;
            self.net_picker.reset();
            self.notice = Some("The expected net changed electrically. Choose it again before checking.".into());
            return true;
        }
        false
    }

    /// Only manual controls enumerate names. Cache their exact, searchable choices until the
    /// electrical inputs change, and disambiguate duplicate names even when a label is clipped.
    fn refresh_nets(&mut self, board: BoardView<'_>) {
        if let Some(previous) = self.nets.as_mut().filter(|previous| previous.basis.is_current(board)) {
            previous.basis = board.reference_net_basis();
            return;
        }
        let mut labels: Vec<_> = board.reference_net_names().map(|net| (net.id, net.name.to_owned())).collect();
        let mut counts = BTreeMap::new();
        for (_, label) in &labels {
            *counts.entry(label.clone()).or_insert(0usize) += 1;
        }
        for (id, label) in &mut labels {
            if counts[label] > 1 {
                *label = format!("{id} · {label}");
            }
        }
        self.nets = Some(NetLabels { basis: board.reference_net_basis(), labels });
        self.net_picker.reset();
    }

    /// Parse the optional request-local minimum edge margin text. Empty leaves it omitted.
    fn parsed_edge_margin(&self) -> Result<Option<i64>, String> {
        let text = self.edge_margin_text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let value = units::parse_length(text, self.edge_margin_unit).map_err(|error| error.to_string())?;
        if !(0..=pcbcraft_engine::schematic::MAX_CENTER_NM).contains(&value) {
            return Err("Edge margin must be from 0 to the board coordinate range.".into());
        }
        Ok(Some(value))
    }

    /// Reformat a valid minimum edge-margin draft when display units change, preserving its
    /// physical value while leaving blank and invalid drafts unchanged.
    fn set_edge_margin_unit(&mut self, unit: units::Unit) {
        if self.edge_margin_unit != unit {
            match self.parsed_edge_margin() {
                Ok(Some(nm)) => self.edge_margin_text = units::edit_label(nm, unit),
                Ok(None) => {}
                // An out-of-range bare number must not become valid until the user edits it.
                Err(_) => return,
            }
            self.edge_margin_unit = unit;
        }
    }

    /// Present only saved profiles that address the selected signal layer, or explicit manual controls.
    fn track_controls(&mut self, ui: &mut Ui, board: BoardView<'_>, selection: Selection, unit: units::Unit) -> Option<Submission> {
        self.set_edge_margin_unit(unit);
        let Selection::Track { layer, .. } = selection;
        let applicable = board.reference_intent().profiles().iter().filter(|profile| profile.signal(layer).is_some());
        if applicable.clone().next().is_some() || self.profile.is_some() {
            let options = applicable.map(|profile| (Some(profile.id), profile.name.as_str()));
            let label =
                self.profile.and_then(|id| options.clone().find(|(key, _)| *key == Some(id))).map_or("Choose layer and net", |(_, name)| name);
            pick(ui, "reference_copper:profile", label, std::iter::once((None, "Choose layer and net")).chain(options), &mut self.profile);
        }
        let choice = if let Some(id) = self.profile {
            if !board.reference_intent().profile(id).is_some_and(|profile| profile.signal(layer).is_some()) {
                ui.label(shell::dim("The chosen profile does not apply to this layer. Choose layer and net or another profile."));
                return None;
            }
            Choice::Profile(id)
        } else {
            self.manual_controls(ui, board, layer)?
        };
        if properties::named_text(ui, "Min edge margin", &mut self.edge_margin_text, "reference_copper:minimum_edge_margin").changed() {
            self.edge_margin_unit = unit;
        }
        let minimum_edge_margin_nm = match self.parsed_edge_margin() {
            Ok(value) => value,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                return None;
            }
        };
        Some(Submission { selection, choice, minimum_edge_margin_nm })
    }

    /// Derive the chosen layer's physical side from the copper stack, never from role or name.
    fn manual_controls(&mut self, ui: &mut Ui, board: BoardView<'_>, signal_layer: Uuid) -> Option<Choice> {
        let setup = board.setup()?;
        let signal = setup.copper_stack().position(|copper| copper.layer == signal_layer)?;
        let layers = || setup.copper_stack().enumerate().filter(|(index, _)| *index != signal);
        ui.label(shell::dim("Manual comparison, not an assigned signal requirement."));
        let selected = layers().find(|(_, copper)| Some(copper.layer) == self.manual_layer);
        let layer_label = selected.map_or("Choose reference layer…", |(_, copper)| layer_name(board, copper.layer));
        // The shared menu invokes this iterator only while open.
        let options = layers().map(|(_, copper)| (Some(copper.layer), layer_name(board, copper.layer)));
        pick(ui, "reference_copper:layer", layer_label, options, &mut self.manual_layer);
        self.refresh_nets(board);
        let nets = self.nets.as_ref().map_or(&[][..], |nets| nets.labels.as_slice());
        let selected = self.manual_net.as_ref().map(ManualReferenceNet::id);
        let placeholder = if nets.is_empty() { "No registered nets on this board" } else { "Choose expected net…" };
        let label = selected.and_then(|id| net_name(nets, id)).unwrap_or(placeholder);
        if let Some(net) = self.net_picker.show(ui, nets, selected, label) {
            self.manual_net = ManualReferenceNet::choose(board, net);
            self.notice = None;
        }
        let (index, copper) = layers().find(|(_, copper)| Some(copper.layer) == self.manual_layer)?;
        let side = if index < signal { Side::Above } else { Side::Below };
        Some(Choice::Manual { layer: copper.layer, net: self.manual_net.as_ref()?.id(), side })
    }

    /// Draw disposable controls and return only a clicked location from a current typed report.
    pub(super) fn show(
        &mut self,
        ui: &Ui,
        area: Rect,
        session: &Session,
        board: BoardView<'_>,
        selection: Option<Selection>,
        unit: units::Unit,
    ) -> Option<Location> {
        if !self.open {
            self.rect = Rect::NOTHING;
            return None;
        }
        self.sync(session, Some(board), selection);
        let mut run = None;
        let mut cancel = false;
        let mut close = false;
        let mut focus = None;
        let (rect, collapse, header_close) = workspace::named_floating_card_width(
            ui,
            ui.scope_id().with("reference_copper"),
            "Reference copper",
            area,
            self.collapsed,
            true,
            320.,
            "reference_copper:collapse",
            |ui| {
                properties::inspector_body(ui);
                let ready = if let Some(selection) = selection {
                    self.track_controls(ui, board, selection, unit)
                } else {
                    ui.label(shell::dim("Select one straight track in Layout."));
                    None
                };
                self.cancel_changed_selection(selection);
                ui.horizontal_wrapped(|ui| {
                    if controls::named_button(ui, ready.is_some() && !self.pending(), "Check reference copper", "reference_copper:check").clicked() {
                        run = ready;
                    }
                    if self.pending() && controls::named_button(ui, true, "Cancel", "reference_copper:cancel").clicked() {
                        cancel = true;
                    }
                    if controls::named_button(ui, true, "Close", "reference_copper:close").clicked() {
                        close = true;
                    }
                });
                if self.pending() {
                    ui.label(shell::dim("Checking reference copper…"));
                } else if let Some(notice) = &self.notice {
                    ui.label(shell::dim(notice));
                }
                let Some(Check::Published { submitted, source, report }) = &self.check else { return };
                if source.target() != board.target || !source.is_current(session) {
                    ui.label(shell::dim("The board or fill changed. Check again before using the result."));
                    return;
                }
                if Some(*submitted) != ready {
                    ui.label(shell::dim("Selection or reference choice changed. Check again before using the result."));
                    return;
                }
                let nets = self.nets.as_ref().filter(|nets| nets.basis.is_current(board));
                let display_net = |net| nets.and_then(|nets| net_name(&nets.labels, net)).map_or_else(|| net.to_string(), str::to_owned);
                ui.label("Manual comparison — no schematic rule checked.");
                ui.label("Zone fill only. Finished openings and return connections are not checked.");
                if let Some(shared) = shared_zone_component(&report.references) {
                    ui.label(if shared {
                        "Same modeled fill group on both sides. Finished connectivity is not verified."
                    } else {
                        "Different modeled fill groups. Finished connectivity is not verified."
                    });
                }
                egui::ScrollArea::vertical().max_height(280.).id_salt("reference_copper_findings").show(ui, |ui| {
                    for row in &report.references {
                        show_reference(ui, board, row, unit, &display_net, &mut focus);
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
        if close || header_close {
            self.close();
            return None;
        }
        if let Some(submitted) = run {
            self.run(session, board.target, submitted);
            return None;
        }
        if focus.is_some() {
            self.focused = focus;
        }
        focus
    }
}

/// Resolve only the addressed layer, never an inferred neighbor.
fn layer_name(board: BoardView<'_>, id: Uuid) -> &str {
    board.setup().and_then(|setup| setup.layers().iter().find(|layer| layer.id == id)).map_or("Reference layer", |layer| layer.name.as_str())
}

/// Format a below-minimum (measured, minimum) pair so display rounding never renders
/// distinct nanometre values identically in either summary or locator text.
fn below_minimum_labels(measured_nm: i64, minimum_nm: i64, unit: units::Unit) -> (String, String) {
    let measured = units::label(measured_nm, unit);
    let minimum = units::label(minimum_nm, unit);
    if measured == minimum { (units::edit_label(measured_nm, unit), units::edit_label(minimum_nm, unit)) } else { (measured, minimum) }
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
        (geometry.method == Method::ProjectedTrackCapsuleZoneFill && geometry.state == CoverageState::Covered && !geometry.evidence_truncated)
            .then_some(group.component)
    };
    Some(component(first)? == component(second)?)
}

/// Render one typed evidence row. A locator reveals only the range reported by the engine;
/// multiple ranges for one foreign net keep separate labels and actionable handles.
fn show_reference(
    ui: &mut Ui,
    board: BoardView<'_>,
    row: &ResultRow,
    unit: units::Unit,
    display_net: &impl Fn(Uuid) -> String,
    focus: &mut Option<Location>,
) {
    let layer = row.reference.layer;
    ui.label(format!(
        "{} · {}",
        match row.side {
            Side::Above => "Above",
            Side::Below => "Below",
        },
        layer_name(board, layer)
    ));
    ui.label(shell::dim(format!("Expected net: {}", display_net(row.reference.net))));
    let geometry = match &row.evidence {
        Evidence::Evaluated { geometry } => geometry,
        Evidence::Pending { reason } | Evidence::Unavailable { reason } => {
            ui.label(reason);
            return;
        }
    };
    let label = match (geometry.state, geometry.method) {
        (CoverageState::Covered, _) => "Retained zone fill spans the whole projection.",
        (CoverageState::Uncovered, Method::ProjectedTrackCapsuleNoAuthoredZones) => {
            "No authored zones on this reference layer. Draw a zone or review plane generation in Board Setup."
        }
        (CoverageState::Uncovered, _) => "Requested net's zone fill is missing under part of the track",
        (CoverageState::Incomplete, _) => "Coverage work limit reached; no verdict",
    };
    ui.label(label);
    if let Some(edge_margin) = &geometry.edge_margin {
        let summary = match edge_margin {
            EdgeMargin::Pass { minimum_nm } => format!("Edge margin meets {} minimum.", units::label(*minimum_nm, unit)),
            EdgeMargin::BelowMinimum { minimum_nm, measured_nm, .. } => {
                let (measured, minimum) = below_minimum_labels(*measured_nm, *minimum_nm, unit);
                format!("Edge margin {measured} is below {minimum} minimum.")
            }
            EdgeMargin::CoverageGap { minimum_nm } => {
                format!("Edge margin ({}) not checked because coverage has a gap.", units::label(*minimum_nm, unit))
            }
            EdgeMargin::Incomplete { reason, .. } | EdgeMargin::Unavailable { reason, .. } => reason.clone(),
        };
        ui.label(summary);
    }
    ui.label(shell::dim(match geometry.method {
        Method::ProjectedTrackCapsuleNoAuthoredZones => "No zones authored on this layer; no fill consulted",
        Method::ProjectedTrackCapsuleZoneFill => "Uses current retained zone fill",
    }));
    let mut foreign_ranges = BTreeMap::<Uuid, (usize, usize)>::new();
    let mut edge_margin_total = 0usize;
    for finding in &geometry.findings {
        match finding.kind {
            FindingKind::WrongNet { net, .. } => foreign_ranges.entry(net).or_default().1 += 1,
            FindingKind::InsufficientEdgeMargin { .. } => edge_margin_total += 1,
            _ => {}
        }
    }
    let mut edge_margin_index = 0usize;
    for (index, finding) in geometry.findings.iter().enumerate() {
        let (label, zone) = match &finding.kind {
            FindingKind::MissingExpected => ("Show missing-fill range".into(), None),
            FindingKind::NoZoneFill => ("Show no-fill range".into(), None),
            FindingKind::WrongNet { net, zone } => {
                let (position, total) = foreign_ranges.entry(*net).or_default();
                *position += 1;
                let name = display_net(*net);
                let label = if *total == 1 { format!("Reveal {name} zone") } else { format!("Reveal {name} zone · range {position} of {total}") };
                (label, Some(*zone))
            }
            FindingKind::InsufficientEdgeMargin { measured_nm, minimum_nm, .. } => {
                edge_margin_index += 1;
                let (measured, minimum) = below_minimum_labels(*measured_nm, *minimum_nm, unit);
                let detail = format!("{measured} < {minimum}");
                let label = if edge_margin_total == 1 {
                    format!("Show edge-margin site ({detail})")
                } else {
                    format!("Show edge-margin site {edge_margin_index} of {edge_margin_total} ({detail})")
                };
                (label, None)
            }
        };
        let handle = format!("reference_copper:locate:{layer}:{index}");
        if controls::named_button(ui, true, label, handle).clicked() {
            *focus = Some(Location { bounds_nm: finding.bounds_nm, layer, zone, marker: Marker::Finding });
        }
    }
    show_matching_groups(ui, layer, geometry, focus);
    if geometry.evidence_truncated {
        ui.label(shell::dim("Some findings or matching groups were omitted."));
    }
}

/// Explain fill-model groups and reveal a representative overlap and its authored zone,
/// without selecting the zone or claiming finished electrical connectivity.
fn show_matching_groups(ui: &mut Ui, layer: Uuid, geometry: &Coverage, focus: &mut Option<Location>) {
    if geometry.matching.is_empty() {
        return;
    }
    let handle = format!("reference_copper:matching:{layer}");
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

/// Reuse the dropdown and shared full-width rows, publishing exact UUID choices even when
/// the display labels are duplicated. The manual sentinel is the only UUID-free entry.
fn pick<'a>(ui: &mut Ui, handle: &str, label: &str, options: impl IntoIterator<Item = (Option<Uuid>, &'a str)>, current: &mut Option<Uuid>) {
    let response = controls::Choice::from_id_salt(handle)
        .selected_text(label)
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            for (id, name) in options {
                let key = id.map_or_else(|| format!("{handle}:manual"), |id| format!("{handle}:{id}"));
                if MenuItem::new(name).named(&key).choice(id == *current).show(ui) {
                    *current = id;
                }
            }
        })
        .response;
    automation::publish(ui, &response, handle);
}

/// Resolve the exact UUID in the sorted presentation cache; text never identifies the target.
fn net_name(nets: &[(Uuid, String)], net: Uuid) -> Option<&str> {
    nets.binary_search_by_key(&net, |(id, _)| *id).ok().map(|index| nets[index].1.as_str())
}
