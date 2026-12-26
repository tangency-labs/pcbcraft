//! Pin- and wire-attached original schematic marks and the read-only ERC report dialog.
use crate::board_drc::jobs;
use crate::{Dialog, PcbApp, Selection, Tool, ViewInput, Workspace, editor_view::DocumentTarget, erc_waivers, schematic_canvas::Camera};
use egui::{Painter, Pos2, Rect, Stroke, StrokeKind, Ui, vec2};
use pcbcraft_chrome::{Tokens, automation, controls, shell, units};
use pcbcraft_engine::{
    CommandError, Project, Session, SheetTarget,
    erc::{
        self, label_names, net_names,
        pin_conflict::Endpoint,
        waivers::{Finding, FindingId, REMOVE, Stale, StaleWaiver, Waived},
    },
    no_connect::{self, Appearance, Attachment, WireAppearance, WireTarget},
    schematic::{PartInstance, Point, Shape, SymbolPlacement, Terminal},
};
use serde_json::json;
use std::{collections::HashMap, sync::Arc};

/// Outcome of one non-blocking editor poll of the in-flight ERC runner.
pub(super) enum ErcPoll {
    Idle,
    Running,
    Finished,
    Error(String),
}

/// Cancellable ERC execution off the interactive editor frame: desktop builds run a cooperative
/// background worker thread, while tests and WebAssembly step bounded batches deterministically.
#[derive(Default)]
pub(super) struct ErcRunner {
    queue: jobs::Queue<ErcWork<DialogReport>>,
    generation: u64,
    pending: Option<u64>,
    notice: Option<String>,
    #[cfg(test)]
    last_name_details_built: Option<usize>,
}

impl std::fmt::Debug for ErcRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ErcRunner").field("busy", &self.pending.is_some()).field("notice", &self.notice).finish()
    }
}

impl ErcRunner {
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) fn enable_native_worker(&mut self) {
        self.queue.enable_native_worker();
    }

    /// Whether an ERC run is currently in flight.
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Current stage progress while an ERC run is in flight, without blocking.
    pub(super) fn progress(&self) -> Option<erc::ErcProgress> {
        let progress = self.queue.progress_for(self.pending?)?;
        Some(erc::ErcProgress {
            revision: self.queue.source()?.revision(),
            stage: progress.stage,
            completed: progress.completed,
            total: progress.total,
        })
    }

    /// Notice left by the last cancellation or invalidation, if any.
    pub(super) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Clear any status notice (for example when closing the dialog or starting a fresh run).
    pub(super) fn clear_notice(&mut self) {
        self.notice = None;
    }

    /// Detach the active run from publication. A desktop worker owns its indexes; the browser
    /// keeps at most one started job for cleanup. Pending replacements are not polled until it drains.
    fn discard(&mut self) -> bool {
        if self.pending.take().is_none() {
            return false;
        }
        self.queue.cancel();
        true
    }

    /// Replace any in-flight check (cancelling the older one) with `job`.
    pub(super) fn start(&mut self, job: erc::ErcJob) {
        self.notice = None;
        #[cfg(test)]
        {
            self.last_name_details_built = None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending = Some(self.generation);
        self.queue.submit(jobs::Request { id: self.generation, job: ErcWork::new(job, DialogReport::take) });
    }

    /// Cooperatively cancel any in-flight check without waiting for its worker or publishing.
    pub(super) fn cancel(&mut self, notice: impl Into<String>) {
        if self.discard() {
            self.notice = Some(notice.into());
        }
    }

    /// Advance or collect the active check. Stale or canceled runs are discarded without mutating
    /// the session's kept report; only a still-current opening and revision may publish.
    pub(super) fn poll(&mut self, session: &mut Session) -> ErcPoll {
        if self.busy() && self.queue.source().is_some_and(|source| !source.is_current(session)) {
            self.cancel("Schematic changed; check canceled.");
            return ErcPoll::Finished;
        }
        let Some(done) = self.queue.poll() else {
            return if self.queue.busy() { ErcPoll::Running } else { ErcPoll::Idle };
        };
        // A canceled predecessor may already have sent a successful report.
        if self.pending != Some(done.id) {
            return ErcPoll::Running;
        }
        self.pending = None;
        match done.report {
            Ok(Some(output)) => match session.publish_erc(&done.source, Arc::new(output.report)) {
                Ok(_) => {
                    self.notice = None;
                    #[cfg(test)]
                    {
                        self.last_name_details_built = Some(output.name_details_built);
                    }
                    ErcPoll::Finished
                }
                Err(CommandError::StaleRevision { .. }) => {
                    self.notice = Some("Schematic changed; check canceled.".into());
                    ErcPoll::Finished
                }
                Err(error) => {
                    let message = error.to_string();
                    self.notice = Some(message.clone());
                    ErcPoll::Error(message)
                }
            },
            Ok(None) => ErcPoll::Finished,
            Err(error) => {
                self.notice = Some(error.clone());
                ErcPoll::Error(error)
            }
        }
    }
}

struct DialogReport {
    report: erc::Report,
    #[cfg(test)]
    name_details_built: usize,
}

impl DialogReport {
    fn take(job: &mut erc::ErcJob) -> Option<Self> {
        Some(Self {
            #[cfg(test)]
            name_details_built: job.name_details_built(),
            report: job.take_report()?,
        })
    }
}

/// Both editor and live jobs share snapshot capacity. Finish on the worker so live
/// serialization never moves back onto the interactive frame.
pub(super) struct ErcWork<T> {
    job: erc::ErcJob,
    finish: fn(&mut erc::ErcJob) -> Option<T>,
}

impl<T> ErcWork<T> {
    pub(super) fn new(job: erc::ErcJob, finish: fn(&mut erc::ErcJob) -> Option<T>) -> Self {
        Self { job, finish }
    }
}

impl<T: Send + 'static> jobs::Work for ErcWork<T> {
    type Output = T;
    type Source = erc::ErcSource;
    #[cfg(target_arch = "wasm32")]
    const SINGLE_BATCH: bool = true;

    fn source(&self) -> &Self::Source {
        self.job.source()
    }

    fn progress(&self) -> pcbcraft_engine::board::drc::CheckProgress {
        let erc::ErcProgress { stage, completed, total, .. } = self.job.progress();
        pcbcraft_engine::board::drc::CheckProgress { stage, completed, total }
    }

    fn step(&mut self, budget: usize) -> bool {
        self.job.step(budget)
    }

    #[cfg(any(target_arch = "wasm32", test))]
    fn retire_batch(&mut self, budget: usize) -> bool {
        self.job.discard();
        self.job.step(budget)
    }

    fn take_output(&mut self) -> Result<Option<T>, String> {
        Ok((self.finish)(&mut self.job))
    }
}

/// Cached labels and row offsets for one immutable ERC report so consecutive frames of the same
/// report reuse the prepared rows and sheet-name map without re-querying components or sheets.
#[derive(Debug)]
struct Rows {
    pins: Vec<Row>,
    names: Option<NetNameIndex>,
    sheets: HashMap<SheetTarget, String>,
}

impl Rows {
    /// Scan sheet names once; a visible placement cannot re-enumerate the project.
    fn new(report: &erc::Report, project: &Project) -> Self {
        let sheets: HashMap<_, _> = project.sheets().map(|sheet| (sheet.target, sheet.name.to_owned())).collect();
        #[cfg(test)]
        SHEET_WORK.set((SHEET_WORK.get().0 + sheets.len(), SHEET_WORK.get().1));
        let pins = RowBuilder { project }.of(report);
        Self { pins, names: report.net_names().map(NetNameIndex::new), sheets }
    }

    /// Resolve a visible placement with one lookup in the report's sheet-name map.
    fn sheet_name(&self, sheet: SheetTarget) -> &str {
        #[cfg(test)]
        SHEET_WORK.set((SHEET_WORK.get().0, SHEET_WORK.get().1 + 1));
        self.sheets.get(&sheet).map_or("Unknown sheet", String::as_str)
    }
}

/// The ERC dialog remembers the view that asked for it and the row cache for the current
/// report. Its findings are always the session's one ERC report, the same results MCP reads,
/// so the two cannot disagree.
#[derive(Debug)]
pub(super) struct Inspection {
    pub(super) source: ViewInput,
    next_lone_label: Option<erc::Severity>,
    rows: Option<(Arc<erc::Report>, Arc<Project>, Rows)>,
    #[cfg(test)]
    pub(super) row_builds: usize,
}

/// Select the severity for the next run without changing the document or the kept report.
fn lone_label_severity_choice(ui: &mut Ui, severity: &mut erc::Severity) {
    use erc::Severity;
    let text = match *severity {
        Severity::Ignore => "Ignore",
        Severity::Warning => "Warning",
        Severity::Error => "Error",
    };
    let response = controls::Choice::from_label("Lone global label").selected_text(text).show_ui(ui, |ui| {
        for (value, label) in [(Severity::Ignore, "Ignore"), (Severity::Warning, "Warning"), (Severity::Error, "Error")] {
            if pcbcraft_chrome::MenuItem::new(label)
                .named(&format!("erc_report:lone_global_label:{}", value.label().unwrap_or("ignore")))
                .choice(*severity == value)
                .show(ui)
            {
                *severity = value;
            }
        }
    });
    automation::publish(ui, &response.response, "erc_report:lone_global_label");
}

impl Inspection {
    pub(super) fn new(source: ViewInput) -> Self {
        Self {
            source,
            rows: None,
            next_lone_label: None,
            #[cfg(test)]
            row_builds: 0,
        }
    }

    #[cfg(test)]
    pub(super) fn has_cached_rows(&self) -> bool {
        self.rows.is_some()
    }

    /// Keep a report-specific projection of the visible lists; reruns at the same revision
    /// still get a fresh cache, keyed by report and project snapshot identity.
    fn rows(&mut self, report: Option<&Arc<erc::Report>>, project: Option<Arc<Project>>) -> Option<&Rows> {
        let Some((report, project)) = report.zip(project) else {
            self.rows = None;
            return None;
        };
        if !self.rows.as_ref().is_some_and(|(previous, prev_project, _)| Arc::ptr_eq(previous, report) && Arc::ptr_eq(prev_project, &project)) {
            let built = Rows::new(report, &project);
            self.rows = Some((Arc::clone(report), project, built));
            #[cfg(test)]
            {
                self.row_builds += 1;
            }
        }
        self.rows.as_ref().map(|(_, _, rows)| rows)
    }
}

/// Report navigation carries a sheet-local selection, independently of which marker kind owns it.
#[derive(Clone, Debug)]
struct Navigation {
    sheet: SheetTarget,
    selection: Selection,
    at: Point,
}

impl From<&Appearance> for Navigation {
    fn from(at: &Appearance) -> Self {
        Self { sheet: at.sheet, selection: Selection::one_symbol(at.symbol.clone()), at: at.at }
    }
}

impl From<&WireAppearance> for Navigation {
    fn from(at: &WireAppearance) -> Self {
        Self { sheet: at.sheet, selection: Selection::one_wire(at.wire.clone()), at: at.at }
    }
}

impl From<&erc::hierarchy_pairing::Appearance> for Navigation {
    fn from(at: &erc::hierarchy_pairing::Appearance) -> Self {
        Self { sheet: at.sheet, selection: Selection::default(), at: at.at }
    }
}

impl From<&net_names::Placement> for Navigation {
    /// Select the label, or the power symbol, that carries the name.
    fn from(at: &net_names::Placement) -> Self {
        let selection = match at.source {
            net_names::Source::Power => Selection::one_symbol(at.object.clone()),
            net_names::Source::Local | net_names::Source::Global => Selection { net_labels: [at.object.clone()].into(), ..Selection::default() },
        };
        Self { sheet: at.sheet, selection, at: at.at }
    }
}

/// What a row offers for the project's waivers.
#[derive(Debug)]
enum Waiver {
    /// Accept this finding with a reason.
    Add(FindingId),
    /// Drop the waiver of this finding, which has this reason.
    Remove(FindingId, String),
}

/// One bounded display row uses an optional marker target for removal and sheet positions for navigation.
#[derive(Debug)]
struct Row {
    target: Option<Attachment>,
    label: String,
    summary: String,
    positions: Vec<Navigation>,
    issue: Option<&'static str>,
    waiver: Option<Waiver>,
}

/// Net-name findings have a heading and one read-only navigation row per retained placement.
enum NetNameRow<'a> {
    Finding(&'a net_names::Finding),
    Placement { usage: &'a net_names::NameUse, index: usize, at: &'a net_names::Placement },
}

/// One span per heading or nonempty name, not one entry per placement. Visible rows
/// can jump to any offset without visiting the preceding findings or placements.
#[derive(Debug)]
struct NetNameIndex {
    spans: Vec<NetNameSpan>,
    len: usize,
}

#[derive(Debug)]
struct NetNameSpan {
    start: usize,
    finding: usize,
    name: Option<usize>,
}

impl NetNameIndex {
    /// Index only retained details; omitted placements have no navigation row.
    fn new(report: &net_names::Report) -> Self {
        let mut spans = Vec::new();
        let mut len = 0;
        for (finding, details) in report.findings.iter().enumerate() {
            spans.push(NetNameSpan { start: len, finding, name: None });
            len += 1;
            for (name, usage) in details.names.iter().enumerate().filter(|(_, usage)| !usage.placements.is_empty()) {
                spans.push(NetNameSpan { start: len, finding, name: Some(name) });
                len += usage.placements.len();
            }
        }
        Self { spans, len }
    }

    /// Find the last span starting at or before the requested row; count probes in scale tests.
    fn span(&self, row: usize, mut probe: impl FnMut()) -> Option<&NetNameSpan> {
        if row >= self.len {
            return None;
        }
        let after = self.spans.partition_point(|span| {
            probe();
            span.start <= row
        });
        self.spans.get(after.checked_sub(1)?)
    }

    /// Binary-search the span and address its placement directly.
    fn row<'a>(&self, report: &'a net_names::Report, row: usize) -> Option<NetNameRow<'a>> {
        let span = self.span(row, || {})?;
        let finding = &report.findings[span.finding];
        Some(match span.name {
            None => NetNameRow::Finding(finding),
            Some(name) => {
                let usage = &finding.names[name];
                let index = row - span.start;
                NetNameRow::Placement { usage, index, at: &usage.placements[index] }
            }
        })
    }
}

/// A geometric hit carries a stable authored address and the exact snapped placement point.
pub(super) struct Pick {
    pub(super) target: Attachment,
    pub(super) at: Point,
}

/// Find a pin by its endpoint or actual drawn lead. Nearby endpoints win over lead hits;
/// selection breaks coincident-symbol ties without treating a body or label as a terminal.
pub(super) fn pin_at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, selected: &Selection) -> Option<Terminal> {
    project
        .symbols()
        .iter()
        .flat_map(|symbol| {
            let unselected = !selected.symbols.contains(&symbol.id());
            symbol.terminals().into_iter().zip(symbol.pins()).enumerate().filter_map(move |(index, (terminal, at))| {
                let distance = camera.screen(at, rect).distance(pointer);
                let pin = &symbol.unit_definition().pins()[index];
                let screen = |point: Point| {
                    let (x, y) = pcbcraft_engine::schematic::place(point.x_nm, point.y_nm, symbol.turns(), symbol.is_mirrored());
                    camera.screen(Point { x_nm: symbol.position.x_nm + x, y_nm: symbol.position.y_nm + y }, rect)
                };
                let lead_hit = |a: Point, b: Point| {
                    if a != pin.offset && b != pin.offset {
                        return false;
                    }
                    let a = screen(a);
                    let b = screen(b);
                    let delta = b - a;
                    let t = ((pointer - a).dot(delta) / delta.length_sq().max(0.001)).clamp(0., 1.);
                    (a + delta * t).distance(pointer) <= 7.
                };
                let lead = pin.appearance.as_ref().is_some_and(|appearance| lead_hit(pin.offset, appearance.end(pin.offset)))
                    || symbol.unit_definition().drawing.iter().any(|shape| match shape {
                        Shape::Line(a, b) => lead_hit(*a, *b),
                        Shape::Polyline(points) => points.windows(2).any(|p| lead_hit(p[0], p[1])),
                        Shape::Graphic(graphic) => graphic.paths().iter().any(|path| path.windows(2).any(|p| lead_hit(p[0], p[1]))),
                        _ => false,
                    });
                (distance <= 12. || lead).then_some((distance > 12., unselected, distance, terminal))
            })
        })
        .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.total_cmp(&b.2)).then_with(|| a.3.cmp(&b.3)))
        .map(|(_, _, _, terminal)| terminal)
}

/// Snap to a pin lead or a dangling wire end, preferring the closest endpoint when both are
/// nearby. The preview and click share this result; wire interiors cannot author a free flag.
pub(super) fn target_at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, selected: &Selection) -> Option<Pick> {
    let pin = pin_at(project, camera, rect, pointer, selected)
        .and_then(|pin| Some(Pick { target: Attachment::Pin(project.no_connect_target(pin)?), at: project.terminal_position(pin)? }));
    let wire = project
        .wire_end_targets()
        .chain(project.wire_end_marks().map(|(target, at, _)| (target, at)))
        .filter_map(|(target, at)| {
            let distance = camera.screen(at, rect).distance(pointer);
            (distance <= 12.).then_some((distance, Pick { target: Attachment::WireEnd(target), at }))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));
    match (pin, wire) {
        (Some(pin), Some((distance, wire))) if distance < camera.screen(pin.at, rect).distance(pointer) => Some(wire),
        (Some(pin), _) => Some(pin),
        (_, Some((_, wire))) => Some(wire),
        _ => None,
    }
}

/// Draw the original attachment-centered cross independently of symbol body geometry and fields.
fn cross(painter: &Painter, center: Pos2, step: f32, color: egui::Color32, hatched: bool) {
    let radius = radius(step);
    for direction in [-1., 1.] {
        let offset = vec2(radius, direction * radius);
        let ends = [center - offset, center + offset];
        if hatched {
            pcbcraft_chrome::preview_style::hatched_segment(painter, ends, 2., color);
        } else {
            painter.line_segment(ends, Stroke::new(2., color));
        }
    }
}

/// The same extent drives painting, picking and window selection at every zoom.
pub(super) fn radius(step: f32) -> f32 {
    (step * 0.5).clamp(5., 12.)
}

/// Select only an authored X, leaving empty pin tips and unmarked ends to the wire tool.
pub(super) fn marker_at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2) -> Option<Attachment> {
    project
        .no_connect_appearances()
        .filter_map(|(target, at)| {
            let delta = pointer - camera.screen(at, rect);
            let extent = radius(camera.unit_step());
            let on_stroke = delta.x.abs().max(delta.y.abs()) <= extent + 3. && (delta.x.abs() - delta.y.abs()).abs() <= 4.;
            on_stroke.then_some((delta.length_sq(), target))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
        .map(|(_, target)| target)
}

/// Outline selected X geometry without selecting or recoloring its electrical owner.
fn selection_outline(painter: &Painter, center: Pos2, step: f32, ink: egui::Color32) {
    painter.rect_stroke(
        Rect::from_center_size(center, vec2(2. * radius(step) + 6., 2. * radius(step) + 6.)),
        0,
        Stroke::new(1.5, ink),
        StrokeKind::Outside,
    );
}

/// A painted no-connect mark and its screen position.
#[derive(Clone, Copy)]
pub(super) enum Mark<'a> {
    Pin { symbol: &'a SymbolPlacement, terminal: &'a str, project: &'a Project, center: Pos2 },
    WireEnd { target: &'a WireTarget, center: Pos2 },
}

impl Mark<'_> {
    /// Add a hoverable label to the mark for assistive technology and live MCP.
    pub(super) fn announce(self, ui: &Ui) {
        let (center, size, id) = match self {
            Self::Pin { symbol, terminal, center, .. } => (center, 12., ui.scope_id().with(("no_connect", symbol.id(), terminal))),
            Self::WireEnd { target, center } => (center, 20., ui.scope_id().with(("no_connect_end", &target.junction))),
        };
        ui.interact(Rect::from_center_size(center, vec2(size, size)), id, egui::Sense::hover()).widget_info(|| match self {
            Self::Pin { symbol, terminal, project, .. } => {
                egui::WidgetInfo::labeled(egui::Role::Label, true, format!("No connect {} pin {terminal}", project.reference(symbol)))
            }
            Self::WireEnd { .. } => egui::WidgetInfo::labeled(egui::Role::Label, true, "No connect wire end"),
        });
    }
}

/// Paint only authored markers on this projection, resolving coordinates from current
/// terminal and endpoint geometry. Connected flags stay visible in error ink instead of hiding the wire.
/// The connectivity projection retains logical aliases wired on another sheet, so repeated
/// appearances of the same pin share their conflict color.
/// `painted` receives each mark as it is drawn, so the editor can name it for accessibility.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    painter: &Painter,
    project: &Project,
    camera: &Camera,
    rect: Rect,
    selected: &Selection,
    highlighted: &Selection,
    hatch_unconfirmed_previews: bool,
    preview_symbols: &std::collections::BTreeSet<String>,
    preview_attachments: &std::collections::BTreeSet<(Attachment, i64, i64)>,
    mut painted: impl FnMut(Mark<'_>),
) {
    for symbol in project.symbols() {
        let Some(part) = project.component(symbol).filter(|part| !part.no_connects.is_empty()) else { continue };
        for (index, (terminal, at)) in symbol.terminals().into_iter().zip(symbol.pins()).enumerate() {
            let Some(expected) = part.no_connects.get(terminal.number()) else { continue };
            let center = camera.screen(at, rect);
            if !rect.contains(center) {
                continue;
            }
            let connected = project.connectivity().net_index_for(terminal).is_some();
            let incompatible = symbol.unit_definition().pins().get(index).is_some_and(|pin| project.effective_pin(part, pin).1 != *expected);
            let target = Attachment::Pin(pcbcraft_engine::no_connect::Target { part: symbol.component_id(), terminal: terminal.number().into() });
            let hatched = hatch_unconfirmed_previews
                && (preview_symbols.contains(&symbol.id()) || preview_attachments.contains(&(target.clone(), at.x_nm, at.y_nm)));
            cross(
                painter,
                center,
                camera.unit_step(),
                if connected || incompatible { Tokens::drawing().error } else { Tokens::drawing().schematic_no_connect },
                hatched,
            );
            if selected.no_connects.contains(&target) {
                selection_outline(painter, center, camera.unit_step(), Tokens::drawing().accent);
            } else if highlighted.no_connects.contains(&target) {
                selection_outline(painter, center, camera.unit_step(), Tokens::drawing().schematic_highlight);
            }
            painted(Mark::Pin { symbol, terminal: terminal.number(), project, center });
        }
    }
    for (target, at, conflict) in project.wire_end_marks() {
        let center = camera.screen(at, rect);
        if !rect.contains(center) {
            continue;
        }
        let attachment = Attachment::WireEnd(target.clone());
        let hatched = hatch_unconfirmed_previews && preview_attachments.contains(&(attachment.clone(), at.x_nm, at.y_nm));
        cross(painter, center, camera.unit_step(), if conflict { Tokens::drawing().error } else { Tokens::drawing().schematic_no_connect }, hatched);
        if selected.no_connects.contains(&attachment) {
            selection_outline(painter, center, camera.unit_step(), Tokens::drawing().accent);
        } else if highlighted.no_connects.contains(&attachment) {
            selection_outline(painter, center, camera.unit_step(), Tokens::drawing().schematic_highlight);
        }
        painted(Mark::WireEnd { target: &target, center });
    }
}

/// Replace the system arrow with the no-connect cursor at the pointer or its exact attachment target.
/// The cross center is the click point; moving the cursor never authors a detached marker.
pub(super) fn preview(
    painter: &Painter,
    project: &Project,
    camera: &Camera,
    rect: Rect,
    pointer: Pos2,
    selected: &Selection,
    hatch_unconfirmed_previews: bool,
) -> Option<Attachment> {
    let target = target_at(project, camera, rect, pointer, selected);
    let center = target.as_ref().map_or(pointer, |pick| camera.screen(pick.at, rect));
    painter.ctx().set_cursor_icon(egui::CursorIcon::None);
    if hatch_unconfirmed_previews && target.is_some() {
        let r = radius(camera.unit_step());
        pcbcraft_chrome::preview_style::hatched_circle(painter, center, r.max(4.0), 0.0, Tokens::get().schematic_no_connect, None);
    }
    pcbcraft_chrome::cursor::no_connect(painter, center);
    target.map(|pick| pick.target)
}

/// Stable rule IDs are machine contracts; the report presents ordinary labels.
fn rule_label(rule: &str) -> &'static str {
    match rule {
        "no_connect_connected" => "Marked pin is connected",
        "no_connect_missing_target" => "No-connect target is missing",
        "no_connect_incompatible_terminal" => "Terminal type changed",
        "no_connect_pin_connected" => "No-connect pin is connected",
        "dangling_wire" => "Unterminated wire end",
        "no_connect_not_dangling" => "Marked wire end is connected",
        erc::hierarchy_pairing::UNMATCHED_HIERARCHICAL_LABEL => "Hierarchical label has no parent sheet placement",
        net_names::MULTIPLE_NAMES => "Net has more than one name",
        label_names::LONE_GLOBAL => "Global label used only once",
        label_names::CASE_ONLY => "Names differ only in case",
        label_names::LOCAL_GLOBAL => "Same name used by local and global labels",
        erc::undriven_input::RULE_ID => "Net with inputs has no driver",
        erc::multiply_driven::RULE_ID => "Net has conflicting drivers",
        erc::pin_conflict::RULE_ID => "Connection types conflict",
        erc::voltage_rating::VOLTAGE_RATING_EXCEEDED => "Voltage rating exceeded",
        erc::capacitor_polarity::RULE_ID => "Reversed capacitor",
        "bus_unnamed" => "Bus has no label",
        "bus_label_conflict" => "Bus labels name different members",
        "bus_entry_unlabeled" => "Wire at the bus entry has no name",
        "bus_entry_not_member" => "Wire name is not a member of the bus",
        "bus_entry_ambiguous" => "Net carries several members of the bus",
        "bus_entry_unconnected" => "Nothing touches the wire end of the bus entry",
        "bus_entry_off_bus" => "Bus entry is not on a bus",
        "bus_entry_several_buses" => "Bus entry touches buses that are not joined",
        "bus_entry_several_nets" => "Bus entry touches several nets",
        _ => "Unconnected pin",
    }
}

#[cfg(test)]
thread_local! {
    // (indexed sheet entries, visible-row lookups)
    static SHEET_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    /// Count component lookups performed while preparing ERC dialog rows.
    pub(super) static ERC_ROW_COMPONENT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Read the sheet-index work counts from the actual dialog render path.
#[cfg(test)]
pub(super) fn sheet_work() -> (usize, usize) {
    SHEET_WORK.get()
}

/// Resolve a pin target's component reference through the snapshot's keyed component map
/// rather than linearly scanning all project components.
fn component_reference<'a>(project: &'a Project, part_id: &str) -> Option<&'a str> {
    #[cfg(test)]
    ERC_ROW_COMPONENT_LOOKUPS.set(ERC_ROW_COMPONENT_LOOKUPS.get() + 1);
    project.component_by_id(part_id).map(PartInstance::reference)
}

struct RowBuilder<'a> {
    project: &'a Project,
}
impl RowBuilder<'_> {
    /// A pin finding, or a marker that agrees with the circuit when there is no `issue`.
    fn pin(&self, target: &no_connect::Target, appearances: &[Appearance], issue: Option<&'static str>) -> Row {
        let label = format!("{} pin {}", component_reference(self.project, &target.part).unwrap_or(&target.part), target.terminal);
        Row {
            target: Some(Attachment::Pin(target.clone())),
            summary: format!("{label} · {}", issue.map_or("Intentionally unconnected", rule_label)),
            label,
            positions: appearances.iter().map(Navigation::from).collect(),
            issue,
            waiver: None,
        }
    }

    /// The same for a wire end.
    fn wire_end(target: &WireTarget, appearance: &WireAppearance, issue: Option<&'static str>) -> Row {
        Row {
            target: Some(Attachment::WireEnd(target.clone())),
            label: "wire end".into(),
            summary: format!("wire end · {}", issue.map_or("Intentionally unconnected", rule_label)),
            positions: vec![Navigation::from(appearance)],
            issue,
            waiver: None,
        }
    }

    /// Describe one finding of any rule, without an action for waivers.
    fn finding(&self, finding: &Finding) -> Row {
        let row = |label: String, summary: String, positions, rule| Row { target: None, label, summary, positions, issue: Some(rule), waiver: None };
        match finding {
            Finding::Pin(finding) => self.pin(&finding.target, &finding.appearances, Some(finding.rule)),
            Finding::WireEnd(finding) => Self::wire_end(&finding.target, &finding.appearance, Some(finding.rule)),
            Finding::Bus(finding) => {
                let label = if finding.rule.starts_with("bus_entry") { "bus entry" } else { "bus" };
                // A label conflict lists the labels by identity, which says nothing here.
                let named = !finding.names.is_empty() && finding.rule != "bus_label_conflict";
                let names = if named { format!(" ({})", finding.names.join(", ")) } else { String::new() };
                let detail = finding.message.as_deref().unwrap_or_else(|| rule_label(finding.rule));
                let position = Navigation { sheet: finding.sheet, selection: Selection::default(), at: finding.at };
                row(label.into(), format!("{label} · {detail}{names}"), vec![position], finding.rule)
            }
            Finding::HierarchyPairing(finding) => {
                let label = format!("{} ({})", finding.name, finding.child.sheet.path);
                let summary = format!("{label} · {}", rule_label(finding.rule));
                row(label, summary, vec![Navigation::from(&finding.appearance)], finding.rule)
            }
            Finding::UndrivenInput(finding) => {
                let label = finding.net_name.clone();
                let summary = format!("{label} · No driver for {} input pin(s) (warning)", finding.total_receivers);
                let positions = finding.receivers.iter().flat_map(|pin| &pin.appearances).map(Navigation::from).collect();
                row(label, summary, positions, finding.rule)
            }
            Finding::MultiplyDriven(finding) => {
                let label = finding.net_name.clone();
                let summary = format!("{label} · {} conflicting drivers ({})", finding.total_drivers, finding.severity.as_str());
                let positions = finding.drivers.iter().flat_map(|pin| &pin.appearances).map(Navigation::from).collect();
                row(label, summary, positions, finding.rule)
            }
            Finding::PinConflict(finding) => {
                // Show jumps to the first located member, without copying a multi-unit pin's whole list of places.
                let position = finding.members.iter().find_map(|member| match &member.endpoint {
                    Endpoint::Pin { appearances, .. } => appearances.first().map(Navigation::from),
                    Endpoint::SheetPin { sheet, at, .. } | Endpoint::HierarchicalLabel { sheet, at, .. } => {
                        Some(Navigation { sheet: *sheet, selection: Selection::default(), at: *at })
                    }
                });
                let reason = finding.reason.unwrap_or("Conflicting connection types");
                let severity = finding.severity.as_str();
                let summary = format!("{severity} · {} · {} · {} endpoints · {reason}", finding.cell, finding.net, finding.total_members);
                row("pin conflict".into(), summary, position.into_iter().collect(), finding.rule)
            }
            Finding::CapacitorPolarity(finding) => {
                let positions = finding.appearances.iter().map(Navigation::from).collect();
                row(finding.reference.clone(), finding.message.clone(), positions, finding.rule)
            }
            Finding::VoltageRating(finding) => {
                let positions = finding.appearances.iter().map(Navigation::from).collect();
                row(finding.reference.clone(), finding.message.clone(), positions, finding.rule)
            }
        }
    }

    /// A finding that counts, which can be waived.
    fn open(&self, key: &str, sheet: Option<uuid::Uuid>, finding: &Finding) -> Row {
        Row { waiver: Some(Waiver::Add(FindingId { key: key.into(), sheet })), ..self.finding(finding) }
    }

    /// An accepted finding with its reason.
    fn waived(&self, Waived { id, reason, finding }: &Waived) -> Row {
        let row = self.finding(finding);
        Row { target: None, summary: format!("Waived · {}", row.summary), waiver: Some(Waiver::Remove(id.clone(), reason.clone())), ..row }
    }

    /// A waiver that does not apply. Its finding may be gone, so the key alone says what it was.
    fn stale(&self, StaleWaiver { status, waiver }: &StaleWaiver) -> Row {
        let status = match status {
            Stale::Changed => "Circuit changed since the waiver",
            Stale::NotFound => "Waived finding no longer found",
        };
        let mut key = waiver.finding.key.splitn(3, '/');
        let rule = rule_label(key.next().unwrap_or_default());
        let part = key.next().and_then(|part| component_reference(self.project, part));
        let subject = match (part, key.next()) {
            (Some(part), Some(pin)) => format!("{part} pin {pin} · "),
            (Some(part), None) => format!("{part} · "),
            (None, _) => String::new(),
        };
        let summary = format!("{status} · {subject}{rule}");
        let waiver = Some(Waiver::Remove(waiver.finding.clone(), waiver.reason.clone()));
        Row { target: None, label: String::new(), summary, positions: Vec::new(), issue: None, waiver }
    }

    /// Every row of a report: the findings and markers of each rule, parts whose rating could not
    /// be compared, then the waived findings and the waivers that do not apply.
    fn of(&self, report: &erc::Report) -> Vec<Row> {
        let mut rows = Vec::new();
        if let Some(conflicts) = report.pin_conflict() {
            rows.extend(conflicts.findings.iter().enumerate().map(|(index, found)| Row {
                label: format!("pin conflict {}", index + 1),
                ..self.open(&found.key, None, &Finding::PinConflict(found.clone()))
            }));
        }
        if let Some(buses) = report.bus() {
            rows.extend(buses.findings.iter().map(|found| self.open(&found.key, Some(found.sheet.id()), &Finding::Bus(found.clone()))));
        }
        if let Some(check) = report.no_connect() {
            let confirmed = check.markers.iter().filter(|marker| marker.issues.is_empty());
            let confirmed_ends = check.wire_markers.iter().filter(|marker| marker.issues.is_empty());
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::Pin(found.clone()))));
            rows.extend(confirmed.map(|marker| self.pin(&marker.target, &marker.appearances, None)));
            rows.extend(check.wire_findings.iter().map(|found| self.open(&found.key, None, &Finding::WireEnd(found.clone()))));
            rows.extend(confirmed_ends.map(|marker| Self::wire_end(&marker.target, &marker.appearance, None)));
        }
        rows.extend(report.pin_findings().map(|found| Row { target: None, ..self.pin(&found.target, &found.appearances, Some(found.rule)) }));
        if let Some(pairing) = report.hierarchy_pairing() {
            rows.extend(pairing.findings.iter().map(|found| self.open(&found.key, None, &Finding::HierarchyPairing(found.clone()))));
        }
        if let Some(check) = report.undriven_input() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::UndrivenInput(found.clone()))));
        }
        if let Some(check) = report.multiply_driven() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::MultiplyDriven(found.clone()))));
        }
        if let Some(ratings) = report.voltage_rating() {
            rows.extend(ratings.findings.iter().map(|found| self.open(&found.key, None, &Finding::VoltageRating(found.clone()))));
            rows.extend(ratings.not_checked.iter().map(|part| Row {
                target: None,
                label: part.reference.clone(),
                summary: part.message.clone(),
                positions: part.appearances.iter().map(Navigation::from).collect(),
                issue: None,
                waiver: None,
            }));
        }
        if let Some(polarity) = report.capacitor_polarity() {
            rows.extend(polarity.findings.iter().map(|found| self.open(&found.key, None, &Finding::CapacitorPolarity(found.clone()))));
            rows.extend(polarity.not_checked.iter().map(|part| Row {
                target: None,
                label: part.reference.clone(),
                summary: part.message.clone(),
                positions: part.appearances.iter().map(Navigation::from).collect(),
                issue: None,
                waiver: None,
            }));
        }
        rows.extend(report.waived.iter().map(|waived| self.waived(waived)));
        rows.extend(report.stale_waivers.iter().map(|stale| self.stale(stale)));
        rows
    }
}

/// The live target of a row's waiver button. A bus finding needs its sheet to be unique.
fn waiver_target(action: &str, FindingId { key, sheet }: &FindingId) -> String {
    let sheet = sheet.map(|sheet| format!("@{sheet}")).unwrap_or_default();
    format!("{}:{action}:{key}{sheet}", crate::dialog_target!("no_connect_check"))
}

impl PcbApp {
    /// Draw the resolved name and rule, or a location with its own Show action. Neither edits the project.
    fn show_net_name_row(
        &self,
        ui: &mut Ui,
        rows: &Rows,
        row: NetNameRow<'_>,
        can_navigate: bool,
        revision: u64,
        row_index: usize,
    ) -> Option<Navigation> {
        match row {
            NetNameRow::Finding(finding) => {
                let label = format!("{} · net {}", rule_label(finding.rule), finding.net);
                let rule = match finding.resolution {
                    net_names::RESOLUTION => "UTF-8 bytewise smallest name",
                    rule => rule,
                };
                let resolution = format!("Resolved name: {} · Rule: {rule}", finding.resolved_name);
                ui.add(egui::Label::new(&label).truncate().show_tooltip_when_elided(false)).on_hover_text(label);
                ui.add(egui::Label::new(&resolution).truncate().show_tooltip_when_elided(false)).on_hover_text(resolution);
                None
            }
            NetNameRow::Placement { usage, index, at } => {
                let sheet = rows.sheet_name(at.sheet);
                let unit = self.preferences.units;
                let x = units::readout(at.at.x_nm, unit);
                let y = units::readout(at.at.y_nm, unit);
                let location = format!("{} · {sheet} · ({x}, {y}) {}", usage.name, unit.symbol());
                ui.add(egui::Label::new(&location).truncate().show_tooltip_when_elided(false)).on_hover_text(location);
                let label = if usage.placements.len() == 1 { format!("Show {}", usage.name) } else { format!("Show {} ({})", usage.name, index + 1) };
                controls::named_button(ui, can_navigate, label, format!("erc_report:report:{revision}:row:{row_index}:show"))
                    .clicked()
                    .then(|| Navigation::from(at))
            }
        }
    }

    /// Draw one visible label-name finding; a lone global label is prefixed with its run severity
    /// (Error or Warning). Show selects its first listed placement without editing it.
    fn show_label_name_row(ui: &mut Ui, revision: u64, label_index: usize, finding: &label_names::Finding, can_navigate: bool) -> Option<Navigation> {
        let names = finding.names.iter().map(|usage| usage.name.as_str()).collect::<Vec<_>>().join(", ");
        let label = format!("{} {names}", if finding.names.len() > 1 { "names" } else { "name" });
        let rule = rule_label(finding.rule);
        let description = match (finding.rule, finding.severity) {
            (label_names::LONE_GLOBAL, "error") => format!("{label} · Error: {rule}"),
            (label_names::LONE_GLOBAL, _) => format!("{label} · Warning: {rule}"),
            _ => format!("{label} · {rule}"),
        };
        ui.add(egui::Label::new(&description).truncate().show_tooltip_when_elided(false)).on_hover_text(description);
        let target = finding.names.iter().find_map(|usage| usage.placements.first().map(|at| (usage.name.as_str(), at)));
        let button_label = match target {
            Some((name, _)) => format!("Show {name}"),
            None => "Show".into(),
        };
        let width = egui::WidgetText::from(button_label.as_str())
            .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button)
            .size()
            .x
            + ui.spacing().button_padding.x.max(Tokens::get().space_12) * 2.0;
        let show = controls::bounded_button(ui, "show", &button_label, width, can_navigate && target.is_some())
            .on_hover_text(&button_label)
            .on_disabled_hover_text(&button_label);
        automation::publish(ui, &show, format!("erc_report:report:{revision}:label:{label_index}:show"));
        if show.clicked() { target.map(|(_, at)| Navigation::from(at)) } else { None }
    }

    /// Arm repeated marking at current view authority, releasing prior selection and highlights.
    /// Escape/right-click cancels normally without changing authored state.
    pub(super) fn begin_no_connect(&mut self) {
        if self.views.active.workspace != Workspace::Schematic || self.views.active.input(&self.session).is_none() {
            return;
        }
        self.views.sync(&self.session);
        self.select(Selection::default());
        self.message = None;
        self.views.active.schematic.tool = Some(Tool::NoConnect { revision: self.session.revision() });
    }

    /// Use the shared revision-checked edit only with current sheet input. Successful placement
    /// releases prior selection and counterpart highlights; removal leaves other valid markers selected.
    pub(super) fn set_no_connect(&mut self, source: ViewInput, target: Attachment, marked: bool) {
        if self.views.view(source.view()).and_then(|view| view.sheet_input(&self.session)) != Some(source) {
            return;
        }
        let repeat = matches!(self.views.active.schematic.tool, Some(Tool::NoConnect { .. }));
        self.run(pcbcraft_engine::no_connect::SET, &json!({"target":target,"marked":marked,"expected_revision":source.revision}));
        if marked && self.message.is_none() {
            self.select(Selection::default());
        }
        if repeat && self.message.is_none() {
            self.views.active.schematic.tool = Some(Tool::NoConnect { revision: self.session.revision() });
        }
    }

    /// Whether an interactive ERC job is currently running.
    #[cfg(test)]
    pub(crate) fn erc_pending(&self) -> bool {
        self.erc_runner.busy()
    }

    /// Number of retained net-name conflict detail payloads constructed by the last completed run.
    #[cfg(test)]
    pub(crate) fn erc_last_name_details_built(&self) -> Option<usize> {
        self.erc_runner.last_name_details_built
    }

    /// Validate scope and parameters and start a cancellable ERC job without blocking the frame.
    fn start_erc_run(&mut self, severity: erc::Severity) -> bool {
        match self.session.prepare_erc(&json!({"severities":{"lone_global_label":severity}})) {
            Ok(job) => {
                self.message = None;
                self.erc_runner.start(job);
                true
            }
            Err(error) => {
                self.message = Some(error.to_string());
                false
            }
        }
    }

    /// Poll the in-flight ERC runner without blocking and request repaints while work continues.
    pub(super) fn poll_erc(&mut self, ctx: &egui::Context) {
        match self.erc_runner.poll(&mut self.session) {
            ErcPoll::Idle => {}
            ErcPoll::Running => {
                #[cfg(test)]
                ctx.request_repaint();
                #[cfg(not(test))]
                ctx.request_repaint_after(std::time::Duration::from_millis(8));
            }
            ErcPoll::Finished => ctx.request_repaint(),
            ErcPoll::Error(error) => {
                self.message = Some(error);
                ctx.request_repaint();
            }
        }
    }

    /// Start ERC off the interactive frame and open its report dialog. The run changes no
    /// project data, history or revision; once published, MCP's `schematic.erc_report` reads it.
    pub(super) fn run_erc(&mut self) {
        let Some(source) = self.views.active.input(&self.session) else { return };
        self.run_erc_from(source, erc::Severity::Ignore);
    }

    pub(super) fn run_erc_from(&mut self, source: ViewInput, severity: erc::Severity) {
        if self.start_erc_run(severity) {
            self.dialog = Dialog::NoConnects(Box::new(Inspection::new(source)));
        }
    }

    /// Shared modal chrome shows the session's ERC report. Rows and wording follow only the
    /// report's status, as MCP's `schematic.erc_report` does: a report from an older revision
    /// shows no rows and asks for a rerun. Show, Remove marker and Run again require current
    /// sheet input, preferring the source, then the active view, then another open schematic.
    /// The report stays visible even with no sheet input. Navigation focuses the target host; edits require an explicit
    /// marker, rating or waiver action.
    pub(super) fn no_connect_dialog(&mut self, ctx: &egui::Context, mut inspection: Box<Inspection>) {
        let input = self
            .views
            .view(inspection.source.view())
            .and_then(|view| view.sheet_input(&self.session))
            .or_else(|| self.views.active.sheet_input(&self.session))
            .or_else(|| self.views.hosts.values().find_map(|host| host.layout.find_view(&mut |id| self.views.view(id)?.sheet_input(&self.session))));
        if let Some(source) = input {
            inspection.source = source;
        }
        let busy = self.erc_runner.busy();
        let progress = self.erc_runner.progress();
        let notice = self.erc_runner.notice().map(str::to_owned);
        let ran = self.session.erc_report();
        let current = ran.as_ref().is_some_and(|(_, status)| *status == erc::Status::Current);
        let report_revision = ran.as_ref().map(|(ran, _)| ran.revision);
        let current_arc = ran.as_ref().filter(|_| current && !busy).map(|(report, _)| report);
        let current_report = current_arc.map(Arc::as_ref);
        let report = current_report.and_then(|report| report.no_connect());
        let pairing = current_report.and_then(|report| report.hierarchy_pairing());
        let conflicts = current_report.and_then(|report| report.pin_conflict());
        let polarity = current_report.and_then(|report| report.capacitor_polarity());
        // Without a part to compare, the dialog does not claim that ratings were checked.
        let ratings = current_report
            .and_then(|report| report.voltage_rating())
            .filter(|report| report.total_within_limit + report.total_findings + report.total_not_checked > 0);
        let names = current_report.and_then(|report| report.net_names());
        let labels = current_report.and_then(|report| report.label_names());
        let used_lone_label = ran.as_ref().map_or(erc::Severity::Ignore, |(report, _)| report.severities.lone_global_label);
        let mut next_lone_label = inspection.next_lone_label.unwrap_or(used_lone_label);
        let cached = inspection.rows(current_arc, self.session.snapshot());
        let name_index = cached.and_then(|rows| rows.names.as_ref());
        let rows: &[Row] = cached.map_or(&[][..], |rows| rows.pins.as_slice());
        let (mut navigate, mut remove, mut close, mut rerun, mut cancel) = (None::<Navigation>, None::<Attachment>, false, false, false);
        let mut ratings_form = false;
        let mut waive = None::<erc_waivers::Draft>;
        let mut unwaive = None::<FindingId>;
        let closing = shell::dialog_width(ctx, "erc_report", "Electrical rules check", 540., |ui| {
            if busy {
                if let Some(progress) = progress {
                    ui.label(shell::dim(format!("Checking revision {} · {}", progress.revision, progress.stage)));
                    controls::progress(ui, "erc_progress", progress.fraction());
                } else {
                    ui.label(shell::dim("Checking schematic…"));
                }
            } else {
                match (&ran, report) {
                    (Some((ran, _)), Some(report)) => {
                        ui.label(shell::dim(format!("Checked revision {}", ran.revision)));
                        ui.label(format!("No-connect markers: {} · Findings: {}", report.total_markers, ran.total_findings));
                        if let Some(names) = names {
                            ui.label(format!("{}: {}", erc::NET_NAMES.title, names.total_findings));
                        }
                        if let Some(labels) = labels {
                            ui.label(format!("{}: {}", erc::LABEL_NAMES.title, labels.total_findings));
                        }
                        let total_markers = report.total_markers;
                        if let Some(conflicts) = conflicts {
                            ui.label(format!("Pin conflicts · Errors: {} · Warnings: {}", conflicts.error_count, conflicts.warning_count));
                            if conflicts.findings.len() < conflicts.total_findings {
                                ui.label(format!("Showing {} of {} pin conflicts.", conflicts.findings.len(), conflicts.total_findings));
                            }
                        }
                        let not_checked = ratings.map_or(0, |report| report.total_not_checked);
                        if let Some(ratings) = ratings {
                            let (within, over) = (ratings.total_within_limit, ratings.total_findings);
                            ui.label(format!("Voltage ratings: {within} within limit · {over} over · {not_checked} not checked"));
                        }
                        let unchecked_polarity = polarity.map_or(0, |report| report.total_not_checked);
                        if let Some(report) = polarity.filter(|r| r.total_not_checked > 0 || r.total_findings > 0) {
                            ui.label(format!(
                                "Capacitor polarity: {} reversed · {unchecked_polarity} not checked ({} shown)",
                                report.total_findings,
                                report.not_checked.len()
                            ));
                        }
                        // Accepted findings and waivers that no longer apply are not "no problems".
                        let (waived, stale) = (ran.waived.len(), ran.stale_waivers.len());
                        if waived + stale > 0 {
                            let shortened = if ran.waived_truncated { " (list shortened)" } else { "" };
                            ui.label(format!("Waived: {waived}{shortened} · Stale waivers: {stale}"));
                        }
                        if ran.total_findings + total_markers + not_checked + unchecked_polarity + waived + stale == 0 {
                            ui.label("No problems found.");
                        }
                    }
                    (Some((ran, _)), None) => {
                        ui.label(shell::dim("The schematic changed since this check. Run again to refresh."));
                        ui.label(shell::dim(format!("Checked revision {} · current revision {}", ran.revision, self.session.revision())));
                    }
                    (None, _) => {
                        ui.label(shell::dim("Not run"));
                    }
                }
                if let Some(notice) = &notice {
                    ui.label(shell::dim(notice));
                }
                if input.is_none() {
                    ui.label(shell::dim("Open a schematic view to navigate."));
                }
                if let Some(ran) = current_report
                    && ran.rules.iter().any(|rule| rule.truncated)
                {
                    let shown_markers = report.map_or(0, |report| report.markers.len() + report.wire_markers.len());
                    let shown_findings = report.map_or(0, |report| report.findings.len() + report.wire_findings.len())
                        + ran.pin_findings().count()
                        + names.map_or(0, |n| n.findings.len())
                        + labels.map_or(0, |l| l.findings.len())
                        + ran.bus().map_or(0, |report| report.findings.len())
                        + pairing.map_or(0, |report| report.findings.len())
                        + conflicts.map_or(0, |report| report.findings.len())
                        + ran.multiply_driven().map_or(0, |report| report.findings.len())
                        + ran.undriven_input().map_or(0, |report| report.findings.len())
                        + polarity.map_or(0, |report| report.findings.len())
                        + ratings.map_or(0, |report| report.findings.len());
                    ui.label(format!("Showing {shown_markers} marker records and {shown_findings} findings."));
                    // Unchecked parts are not findings, so their own list says when it is cut short.
                    if let Some(ratings) = ratings.filter(|report| report.not_checked.len() < report.total_not_checked) {
                        ui.label(format!("Showing {} of {} parts not checked.", ratings.not_checked.len(), ratings.total_not_checked));
                    }
                }
                if let Some(names) = names
                    && names.truncated
                {
                    ui.label(format!(
                        "Showing {} of {} net name findings; some names or placements are omitted.",
                        names.findings.len(),
                        names.total_findings
                    ));
                }
                if let Some(labels) = labels
                    && labels.truncated
                {
                    ui.label(format!(
                        "Showing {} of {} label name findings; some names or placements are omitted.",
                        labels.findings.len(),
                        labels.total_findings
                    ));
                }
                let label_start = rows.len() + name_index.map_or(0, |index| index.len);
                let count = label_start + labels.map_or(0, |report| report.findings.len());
                let row_height = Tokens::get().control_height * 2. + Tokens::get().space_8;
                egui::ScrollArea::vertical().id_salt("no_connect_findings").max_height(420.).show_rows(ui, row_height, count, |ui, range| {
                    let revision = report_revision.unwrap_or_default();
                    let start = range.start.min(rows.len());
                    let end = range.end.min(rows.len());
                    for (index, Row { target, label, summary, positions, issue, waiver }) in (start..end).zip(&rows[start..end]) {
                        ui.push_id(index, |ui| {
                            ui.set_min_height(row_height);
                            ui.add(egui::Label::new(summary.as_str()).truncate().show_tooltip_when_elided(false)).on_hover_text(summary.as_str());
                            ui.horizontal(|ui| {
                                let show = input.is_some() && !positions.is_empty();
                                if !label.is_empty()
                                    && controls::named_button(
                                        ui,
                                        show,
                                        format!("Show {label}"),
                                        format!("erc_report:report:{revision}:row:{index}:show"),
                                    )
                                    .clicked()
                                {
                                    navigate = positions.first().cloned();
                                }
                                if let Some(target) = target
                                    && !matches!(issue, Some("unconnected_pin" | "dangling_wire" | "no_connect_pin_connected"))
                                    && controls::named_button(
                                        ui,
                                        input.is_some(),
                                        "Remove marker",
                                        format!("erc_report:report:{revision}:row:{index}:remove"),
                                    )
                                    .clicked()
                                {
                                    remove = Some(target.clone());
                                }
                                let Some(waiver) = waiver else { return };
                                let (name, action, id) = match waiver {
                                    Waiver::Add(id) => ("Waive…", "waive", id),
                                    Waiver::Remove(id, _) => ("Remove waiver", "remove_waiver", id),
                                };
                                if controls::named_button(ui, input.is_some(), name, waiver_target(action, id)).clicked() {
                                    match (waiver, input, current_arc) {
                                        (Waiver::Add(_), Some(source), Some(report)) => {
                                            waive = Some(erc_waivers::Draft::new(source, report, id.clone(), summary.clone()));
                                        }
                                        (Waiver::Add(_), ..) => {}
                                        (Waiver::Remove(..), ..) => unwaive = Some(id.clone()),
                                    }
                                }
                                if let Waiver::Remove(_, reason) = waiver {
                                    let label = egui::Label::new(shell::dim(reason.as_str())).truncate().show_tooltip_when_elided(false);
                                    ui.add(label).on_hover_text(reason.as_str());
                                }
                            });
                        });
                    }
                    if let (Some(names), Some(name_index), Some(cached)) = (names, name_index, cached) {
                        for index in range.start.max(rows.len())..range.end.min(label_start) {
                            let Some(row) = name_index.row(names, index - rows.len()) else { continue };
                            ui.push_id(index, |ui| {
                                ui.set_min_height(row_height);
                                if let Some(at) = self.show_net_name_row(ui, cached, row, input.is_some(), revision, index) {
                                    navigate = Some(at);
                                }
                            });
                        }
                    }
                    if let Some(labels) = labels {
                        for index in range.start.max(label_start)..range.end {
                            let label_index = index - label_start;
                            let Some(finding) = labels.findings.get(label_index) else { continue };
                            ui.push_id(index, |ui| {
                                ui.set_min_height(row_height);
                                if let Some(at) = Self::show_label_name_row(ui, revision, label_index, finding, input.is_some()) {
                                    navigate = Some(at);
                                }
                            });
                        }
                    }
                });
            }
            if !busy {
                ui.add_enabled_ui(input.is_some(), |ui| lone_label_severity_choice(ui, &mut next_lone_label));
                if next_lone_label != used_lone_label {
                    ui.label(shell::dim("Run again to apply the selected severity."));
                }
            }
            ui.horizontal(|ui| {
                if busy {
                    cancel = controls::named_button(ui, true, "Cancel check", "erc_report:cancel").clicked();
                } else {
                    rerun = controls::named_button(ui, input.is_some(), "Run again", "erc_report:run_again").clicked();
                    ratings_form =
                        controls::named_button(ui, input.is_some(), "Voltage ratings…", crate::dialog_target!("no_connect_check", "voltage_ratings"))
                            .clicked();
                }
                close = controls::named_button(ui, true, "Close", crate::dialog_target!("no_connect_check", "close")).clicked();
            });
        });
        if cancel {
            self.erc_runner.cancel("Check canceled");
            self.dialog = Dialog::NoConnects(inspection);
            return;
        }
        if close || closing {
            self.erc_runner.cancel("Check canceled");
            self.erc_runner.clear_notice();
            return;
        }
        inspection.next_lone_label = (next_lone_label != used_lone_label).then_some(next_lone_label);
        if !busy && rerun && input.is_some() {
            inspection.rows = None;
            if self.start_erc_run(next_lone_label) {
                inspection.next_lone_label = None;
                ctx.request_repaint();
            }
            self.dialog = Dialog::NoConnects(inspection);
            return;
        }
        if let Some(draft) = waive {
            self.message = None;
            self.dialog = Dialog::WaiveErc(Box::new(draft));
            return;
        }
        if let Some(finding) = unwaive {
            self.run(REMOVE, &json!({"finding":finding,"expected_revision":self.session.revision()}));
            if self.message.is_none() {
                self.start_erc_run(used_lone_label);
            }
            self.dialog = Dialog::NoConnects(inspection);
            return;
        }
        if ratings_form && let Some(source) = input {
            self.begin_rating_rules(source);
            return;
        }
        if !busy
            && current
            && let (Some(source), Some(target)) = (input, remove)
        {
            self.set_no_connect(source, target, false);
            return;
        }
        if !busy
            && current
            && let (Some(source), Some(at)) = (input, navigate)
        {
            if let Some(id) = self.views.open_document(source.view(), DocumentTarget::Sheet(at.sheet), &self.session)
                && let Some(view) = self.views.view_mut(id)
            {
                view.schematic.selection = at.selection;
                view.camera.center_on(at.at);
                if let Some(host) = self.views.owner(id) {
                    ctx.send_viewport_cmd_to(crate::editor_windows::viewport(host), egui::ViewportCommand::Focus);
                }
            }
            return;
        }
        self.dialog = Dialog::NoConnects(inspection);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seeking to the last visible report page never enumerates its preceding placements.
    #[test]
    fn deep_net_name_scroll_seeks_without_walking_the_preceding_rows() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let sheet = session.project().unwrap().sheet_target();
        let placement =
            net_names::Placement { source: net_names::Source::Local, sheet, object: "net-label-1".into(), at: Point { x_nm: 0, y_nm: 0 } };
        let findings = (0..16)
            .map(|finding| net_names::Finding {
                key: finding.to_string(),
                rule: net_names::MULTIPLE_NAMES,
                severity: "warning",
                net: "A".into(),
                resolved_name: "A".into(),
                resolution: net_names::RESOLUTION,
                total_names: 64,
                names: (0..64)
                    .map(|name| net_names::NameUse { name: name.to_string(), placements: vec![placement.clone(); 16], total_placements: 16 })
                    .collect(),
            })
            .collect();
        let report = net_names::Report { findings, total_findings: 16, truncated: false };
        let index = NetNameIndex::new(&report);
        assert_eq!(index.len, 16_400);
        assert_eq!(index.spans.len(), 1_040);
        assert!(matches!(index.row(&report, 1_025), Some(NetNameRow::Finding(finding)) if finding.key == "1"));
        let mut probes = 0;
        assert_eq!(index.span(16_399, || probes += 1).unwrap().finding, 15);
        assert!(probes <= 12, "{probes} comparisons for one deep row");
        assert!(matches!(index.row(&report, 16_399), Some(NetNameRow::Placement { usage, index: 15, .. }) if usage.name == "63"));
        assert!(index.row(&report, 16_400).is_none());
    }
}
