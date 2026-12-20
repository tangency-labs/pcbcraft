//! Pin- and wire-attached original schematic marks and the read-only ERC report dialog.
use crate::{Dialog, PcbApp, Selection, Tool, ViewInput, Workspace, editor_view::DocumentTarget, schematic_canvas::Camera};
use egui::{Painter, Pos2, Rect, Stroke, StrokeKind, Ui, vec2};
use pcbcraft_chrome::{Tokens, controls, shell};
use pcbcraft_engine::{
    Project, erc,
    no_connect::{Appearance, Attachment, Report, WireAppearance, WireTarget},
    schematic::{Point, Shape, SymbolPlacement, Terminal},
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// Cached formatted rows for one immutable ERC report and project snapshot.
struct CachedRows {
    report: Arc<erc::Report>,
    project: Option<Arc<Project>>,
    rows: Vec<Row>,
}

impl std::fmt::Debug for CachedRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedRows").field("revision", &self.report.revision).field("rows", &self.rows.len()).finish()
    }
}

/// The ERC dialog remembers the view that asked for it and caches the formatted rows for the
/// current report snapshot. Its findings are always the session's one ERC report, the same
/// results MCP reads, so the two cannot disagree.
#[derive(Debug)]
pub(super) struct Inspection {
    pub(super) source: ViewInput,
    cached: Option<CachedRows>,
    #[cfg(test)]
    pub(super) row_builds: usize,
}

/// Bus findings shown in the ERC dialog before the no-connect rows.
const BUS_ROWS: usize = 20;

/// List the bus rule's findings as plain lines: severity, rule and the bus or entry. Their
/// positions and names stay in the shared report and in `schematic.inspect_buses`.
fn bus_findings(ui: &mut Ui, report: &pcbcraft_engine::buses::Report) {
    ui.label(shell::dim(format!("{} · Findings: {}", erc::BUS.title, report.total_findings)));
    for finding in report.findings.iter().take(BUS_ROWS) {
        let names = if finding.names.is_empty() { String::new() } else { format!(" ({})", finding.names.join(", ")) };
        ui.label(format!("{} · {} · {}{names}", finding.severity, finding.rule.replace('_', " "), finding.object));
    }
    if report.total_findings > BUS_ROWS {
        ui.label(shell::dim(format!("{} more bus findings", report.total_findings - BUS_ROWS)));
    }
}

impl Inspection {
    pub(super) fn new(source: ViewInput) -> Self {
        Self {
            source,
            cached: None,
            #[cfg(test)]
            row_builds: 0,
        }
    }

    #[cfg(test)]
    pub(super) fn has_cached_rows(&self) -> bool {
        self.cached.is_some()
    }
}

/// Report navigation carries a sheet-local selection, independently of which marker kind owns it.
#[derive(Clone)]
struct Navigation {
    sheet: pcbcraft_engine::SheetTarget,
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

/// One bounded display row uses an optional marker target for removal and sheet positions for navigation.
struct Row {
    target: Option<Attachment>,
    label: String,
    summary: String,
    positions: Vec<Navigation>,
    issue: Option<&'static str>,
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
fn cross(painter: &Painter, center: Pos2, step: f32, color: egui::Color32) {
    let radius = radius(step);
    for direction in [-1., 1.] {
        let offset = vec2(radius, direction * radius);
        painter.line_segment([center - offset, center + offset], Stroke::new(2., color));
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
pub(super) fn paint(
    painter: &Painter,
    project: &Project,
    camera: &Camera,
    rect: Rect,
    selected: &Selection,
    highlighted: &Selection,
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
            cross(
                painter,
                center,
                camera.unit_step(),
                if connected || incompatible { Tokens::drawing().error } else { Tokens::drawing().schematic_no_connect },
            );
            let target = Attachment::Pin(pcbcraft_engine::no_connect::Target { part: symbol.component_id(), terminal: terminal.number().into() });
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
        cross(painter, center, camera.unit_step(), if conflict { Tokens::drawing().error } else { Tokens::drawing().schematic_no_connect });
        if selected.no_connects.contains(&Attachment::WireEnd(target.clone())) {
            selection_outline(painter, center, camera.unit_step(), Tokens::drawing().accent);
        } else if highlighted.no_connects.contains(&Attachment::WireEnd(target.clone())) {
            selection_outline(painter, center, camera.unit_step(), Tokens::drawing().schematic_highlight);
        }
        painted(Mark::WireEnd { target: &target, center });
    }
}

/// Replace the system arrow with the no-connect cursor at the pointer or its exact attachment target.
/// The cross center is the click point; moving the cursor never authors a detached marker.
pub(super) fn preview(painter: &Painter, project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, selected: &Selection) -> Option<Attachment> {
    let target = target_at(project, camera, rect, pointer, selected);
    let center = target.as_ref().map_or(pointer, |pick| camera.screen(pick.at, rect));
    painter.ctx().set_cursor_icon(egui::CursorIcon::None);
    pcbcraft_chrome::cursor::no_connect(painter, center);
    target.map(|pick| pick.target)
}

/// Stable rule IDs are machine contracts; the report presents ordinary labels.
fn rule_label(rule: &str) -> &'static str {
    match rule {
        "no_connect_connected" => "Marked pin is connected",
        "no_connect_missing_target" => "No-connect target is missing",
        "no_connect_incompatible_terminal" => "Terminal type changed",
        "dangling_wire" => "Unterminated wire end",
        "no_connect_not_dangling" => "Marked wire end is connected",
        erc::hierarchy_pairing::UNMATCHED_HIERARCHICAL_LABEL => "Hierarchical label has no parent sheet placement",
        _ => "Unconnected pin",
    }
}

impl PcbApp {
    /// Merge pin and wire-end report records without hiding either kind's addressed findings.
    fn no_connect_rows(&self, report: &Report) -> Vec<Row> {
        let references: HashMap<String, &str> =
            self.session.project().into_iter().flat_map(Project::components).map(|part| (part.id(), part.reference())).collect();
        let row_summary = |label: &str, issue: Option<&'static str>| format!("{label} · {}", issue.map_or("Intentionally unconnected", rule_label));
        let pin_row = |target: &pcbcraft_engine::no_connect::Target, appearances: &[Appearance], issue| {
            let name = references.get(target.part.as_str()).copied().unwrap_or(target.part.as_str());
            let label = format!("{name} pin {}", target.terminal);
            let summary = row_summary(&label, issue);
            Row {
                target: Some(Attachment::Pin(target.clone())),
                label,
                summary,
                positions: appearances.iter().map(Navigation::from).collect(),
                issue,
            }
        };
        let mut rows = Vec::with_capacity(report.findings.len() + report.markers.len() + report.wire_findings.len() + report.wire_markers.len());
        rows.extend(report.findings.iter().map(|finding| pin_row(&finding.target, &finding.appearances, Some(finding.rule))));
        rows.extend(report.markers.iter().filter(|marker| marker.issues.is_empty()).map(|marker| pin_row(&marker.target, &marker.appearances, None)));
        rows.extend(report.wire_findings.iter().map(|finding| {
            let label = "wire end".to_owned();
            let summary = row_summary(&label, Some(finding.rule));
            Row {
                target: Some(Attachment::WireEnd(finding.target.clone())),
                label,
                summary,
                positions: vec![Navigation::from(&finding.appearance)],
                issue: Some(finding.rule),
            }
        }));
        rows.extend(report.wire_markers.iter().filter(|marker| marker.issues.is_empty()).map(|marker| {
            let label = "wire end".to_owned();
            let summary = row_summary(&label, None);
            Row {
                target: Some(Attachment::WireEnd(marker.target.clone())),
                label,
                summary,
                positions: vec![Navigation::from(&marker.appearance)],
                issue: None,
            }
        }));
        rows
    }

    /// Show jumps to the first located member, without copying a multi-unit pin's entire appearance list.
    fn pin_conflict_rows(report: &erc::pin_conflict::Report) -> Vec<Row> {
        use erc::pin_conflict::Endpoint;
        report
            .findings
            .iter()
            .enumerate()
            .map(|(index, finding)| {
                let position = finding.members.iter().find_map(|member| match &member.endpoint {
                    Endpoint::Pin { appearances, .. } => appearances.first().map(Navigation::from),
                    Endpoint::SheetPin { sheet, at, .. } | Endpoint::HierarchicalLabel { sheet, at, .. } => {
                        Some(Navigation { sheet: *sheet, selection: Selection::default(), at: *at })
                    }
                });
                let label = format!("pin conflict {}", index + 1);
                let reason = finding.reason.unwrap_or("Conflicting connection types");
                let severity = finding.severity.as_str();
                let summary = format!("{severity} · {} · {} · {} endpoints · {reason}", finding.cell, finding.net, finding.total_members);
                Row { target: None, label, summary, positions: position.into_iter().collect(), issue: Some(finding.rule) }
            })
            .collect()
    }

    /// Convert unmatched hierarchical label findings into navigable report rows naming the label and sheet path.
    fn hierarchy_pairing_rows(report: &erc::hierarchy_pairing::Report) -> Vec<Row> {
        report
            .findings
            .iter()
            .map(|finding| {
                let label = format!("{} ({})", finding.name, finding.child.sheet.path);
                let summary = format!("{label} · {}", rule_label(finding.rule));
                Row { target: None, label, summary, positions: vec![Navigation::from(&finding.appearance)], issue: Some(finding.rule) }
            })
            .collect()
    }

    /// List parts over their voltage limit, then the parts that could not be compared, in the
    /// engine's own words.
    fn voltage_rating_rows(report: &erc::voltage_rating::Report) -> Vec<Row> {
        let row = |reference: &str, message: &str, appearances: &[Appearance], issue| Row {
            target: None,
            label: reference.to_owned(),
            summary: message.to_owned(),
            positions: appearances.iter().map(Navigation::from).collect(),
            issue,
        };
        let over = report.findings.iter().map(|finding| row(&finding.reference, &finding.message, &finding.appearances, Some(finding.rule)));
        let not_checked = report.not_checked.iter().map(|part| row(&part.reference, &part.message, &part.appearances, None));
        over.chain(not_checked).collect()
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

    /// Run ERC through the shared read-only command and show its report. The run changes no
    /// project data, history or revision; MCP's `schematic.erc_report` then returns the same report.
    pub(super) fn run_erc(&mut self) {
        let Some(source) = self.views.active.input(&self.session) else { return };
        self.run_erc_from(source);
    }

    /// Run ERC and show its report as [`Self::run_erc`] does, for a given sheet view.
    pub(super) fn run_erc_from(&mut self, source: ViewInput) {
        self.run(erc::RUN, &json!({}));
        if self.message.is_none() {
            self.dialog = Dialog::NoConnects(Box::new(Inspection::new(source)));
        }
    }

    /// Shared modal chrome shows the session's ERC report. Rows and wording follow only the
    /// report's status, as MCP's `schematic.erc_report` does: a report from an older revision
    /// shows no rows and asks for a rerun. Show, Remove marker and Run again require current
    /// sheet input, preferring the source, then the active view, then another open schematic.
    /// The report stays visible even with no sheet input. Navigation focuses the target host; nothing here
    /// edits the document except the explicit Remove marker action, an ordinary revision-checked edit.
    /// Waived findings and stale waivers are counted apart; "No problems found." needs none of them.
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
        let ran = self.session.erc_report();
        let current = ran.as_ref().is_some_and(|(_, status)| *status == erc::Status::Current);
        let current_report = ran.as_ref().filter(|_| current).map(|(report, _)| report);
        let no_connect = current_report.and_then(|report| report.no_connect());
        let pairing = current_report.and_then(|report| report.hierarchy_pairing());
        let conflicts = current_report.and_then(|report| report.pin_conflict());
        // Without a part to compare, the dialog does not claim that ratings were checked.
        let ratings = current_report
            .and_then(|report| report.voltage_rating())
            .filter(|report| report.total_within_limit + report.total_findings + report.total_not_checked > 0);
        let snapshot = self.session.snapshot();
        let rows: &[Row] = match current_report {
            Some(ran_report) => {
                let hit = inspection.cached.as_ref().is_some_and(|cached| {
                    Arc::ptr_eq(&cached.report, ran_report)
                        && match (&cached.project, &snapshot) {
                            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                            (None, None) => true,
                            _ => false,
                        }
                });
                if !hit {
                    let mut built = conflicts.map(Self::pin_conflict_rows).unwrap_or_default();
                    if let Some(report) = no_connect {
                        built.extend(self.no_connect_rows(report));
                    }
                    if let Some(pairing) = pairing {
                        built.extend(Self::hierarchy_pairing_rows(pairing));
                    }
                    if let Some(check) = ran_report.undriven_input() {
                        built.extend(check.findings.iter().map(|finding| {
                            let label = finding.net_name.clone();
                            let summary = format!("{label} · No driver for {} input pin(s) (warning)", finding.total_receivers);
                            let positions = finding.receivers.iter().flat_map(|pin| &pin.appearances).map(Navigation::from).collect();
                            Row { target: None, label, summary, positions, issue: Some(finding.rule) }
                        }));
                    }
                    if let Some(check) = ran_report.multiply_driven() {
                        built.extend(check.findings.iter().map(|finding| {
                            let label = finding.net_name.clone();
                            let summary = format!("{label} · {} conflicting drivers ({})", finding.total_drivers, finding.severity.as_str());
                            let positions = finding.drivers.iter().flat_map(|pin| &pin.appearances).map(Navigation::from).collect();
                            Row { target: None, label, summary, positions, issue: Some(finding.rule) }
                        }));
                    }
                    if let Some(ratings) = ratings {
                        built.extend(Self::voltage_rating_rows(ratings));
                    }
                    inspection.cached = Some(CachedRows { report: Arc::clone(ran_report), project: snapshot.clone(), rows: built });
                    #[cfg(test)]
                    {
                        inspection.row_builds += 1;
                    }
                }
                inspection.cached.as_ref().map_or(&[], |cached| cached.rows.as_slice())
            }
            None => {
                inspection.cached = None;
                &[]
            }
        };
        let (mut navigate, mut remove, mut close, mut rerun, mut ratings_form) = (None::<Navigation>, None::<Attachment>, false, false, false);
        let closing = shell::dialog_width(ctx, "erc_report", "Electrical rules check", 540., |ui| {
            match (&ran, current_report) {
                (Some((ran, _)), Some(_)) => {
                    let rule_titles = ran
                        .rules
                        .iter()
                        .filter(|rule| ratings.is_some() || rule.result.voltage_rating().is_none())
                        .map(|rule| rule.title)
                        .collect::<Vec<_>>()
                        .join(" · ");
                    ui.label(shell::dim(format!("Revision {} · {rule_titles}", ran.revision)));
                    let total_markers = no_connect.map_or(0, |report| report.total_markers);
                    ui.label(format!("No-connect markers: {total_markers} · Findings: {}", ran.total_findings));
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
                    let buses = ran.bus().filter(|buses| buses.total_findings > 0);
                    // Accepted findings and waivers that no longer apply are not "no problems".
                    let (waived, stale) = (ran.waived.len(), ran.stale_waivers.len());
                    if waived + stale > 0 {
                        ui.label(format!("Waived: {waived} · Stale waivers: {stale}"));
                    }
                    if ran.total_findings + total_markers + not_checked + waived + stale == 0 {
                        ui.label("No problems found.");
                    }
                    if let Some(buses) = buses {
                        bus_findings(ui, buses);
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
            if input.is_none() {
                ui.label(shell::dim("Open a schematic view to navigate."));
            }
            if let Some(ran) = current_report
                && ran.rules.iter().any(|rule| rule.truncated)
            {
                let shown_markers = no_connect.map_or(0, |report| report.markers.len() + report.wire_markers.len());
                let shown_findings = no_connect.map_or(0, |report| report.findings.len() + report.wire_findings.len())
                    + ran.bus().map_or(0, |report| report.findings.len().min(BUS_ROWS))
                    + pairing.map_or(0, |report| report.findings.len())
                    + conflicts.map_or(0, |report| report.findings.len())
                    + ran.multiply_driven().map_or(0, |report| report.findings.len())
                    + ran.undriven_input().map_or(0, |report| report.findings.len())
                    + ratings.map_or(0, |report| report.findings.len());
                ui.label(format!("Showing {shown_markers} marker records and {shown_findings} findings."));
                // Unchecked parts are not findings, so their own list says when it is cut short.
                if let Some(ratings) = ratings.filter(|report| report.not_checked.len() < report.total_not_checked) {
                    ui.label(format!("Showing {} of {} parts not checked.", ratings.not_checked.len(), ratings.total_not_checked));
                }
            }
            let count = rows.len();
            let row_height = Tokens::get().control_height * 2. + Tokens::get().space_8;
            egui::ScrollArea::vertical().id_salt("no_connect_findings").max_height(420.).show_rows(ui, row_height, count, |ui, range| {
                for index in range {
                    let Some(Row { target, label, summary, positions, issue }) = rows.get(index) else { continue };
                    ui.add(egui::Label::new(summary.as_str()).truncate().show_tooltip_when_elided(false)).on_hover_text(summary.as_str());
                    ui.horizontal(|ui| {
                        let show = input.is_some() && !positions.is_empty();
                        if ui.add_enabled_ui(show, |ui| controls::button(ui, format!("Show {label}"))).inner.clicked() {
                            navigate = positions.first().cloned();
                        }
                        if let Some(target) = target
                            && !matches!(issue, Some("unconnected_pin" | "dangling_wire"))
                            && ui.add_enabled_ui(input.is_some(), |ui| controls::button(ui, "Remove marker")).inner.clicked()
                        {
                            remove = Some(target.clone());
                        }
                    });
                }
            });
            ui.horizontal(|ui| {
                rerun = ui.add_enabled_ui(input.is_some(), |ui| controls::button(ui, "Run again")).inner.clicked();
                ratings_form =
                    controls::named_button(ui, input.is_some(), "Voltage ratings…", crate::dialog_target!("no_connect_check", "voltage_ratings"))
                        .clicked();
                close = controls::named_button(ui, true, "Close", crate::dialog_target!("no_connect_check", "close")).clicked();
            });
        });
        if rerun && input.is_some() {
            self.run(erc::RUN, &json!({}));
            self.dialog = Dialog::NoConnects(inspection);
            return;
        }
        if ratings_form && let Some(source) = input {
            self.begin_rating_rules(source);
            return;
        }
        if current && let (Some(source), Some(target)) = (input, remove) {
            self.set_no_connect(source, target, false);
            return;
        }
        if current && let (Some(source), Some(at)) = (input, navigate) {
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
        if !close && !closing {
            self.dialog = Dialog::NoConnects(inspection);
        }
    }
}
