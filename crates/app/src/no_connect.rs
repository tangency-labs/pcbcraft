//! Pin- and wire-attached original schematic marks and the read-only ERC report dialog.
use crate::{Dialog, PcbApp, Selection, Tool, ViewInput, Workspace, editor_view::DocumentTarget, erc_waivers, schematic_canvas::Camera};
use egui::{Painter, Pos2, Rect, Stroke, StrokeKind, Ui, vec2};
use pcbcraft_chrome::{Tokens, automation, controls, shell};
use pcbcraft_engine::{
    Project,
    erc::{
        self, label_names,
        pin_conflict::Endpoint,
        waivers::{Finding, FindingId, REMOVE, Stale, StaleWaiver, Waived},
    },
    no_connect::{self, Appearance, Attachment, WireAppearance, WireTarget},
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
    next_lone_label: Option<erc::Severity>,
    cached: Option<CachedRows>,
    /// A warning margin still being dragged; the check runs again when it settles.
    margin_draft: Option<u8>,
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
            next_lone_label: None,
            cached: None,
            margin_draft: None,
            #[cfg(test)]
            row_builds: 0,
        }
    }

    #[cfg(test)]
    pub(super) fn has_cached_rows(&self) -> bool {
        self.cached.is_some()
    }
}

/// The options of one ERC run. Reruns from the ERC dialog and its forms repeat the shown report's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RunOptions {
    pub(super) strict: bool,
    pub(super) lone_global_label: erc::Severity,
    /// Power budgets warn above this percentage of the rated output current.
    pub(super) margin_percent: u8,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self { strict: false, lone_global_label: erc::Severity::Ignore, margin_percent: erc::power_budget::DEFAULT_MARGIN_PERCENT }
    }
}

impl From<&erc::Report> for RunOptions {
    fn from(report: &erc::Report) -> Self {
        Self { strict: report.strict, lone_global_label: report.severities.lone_global_label, margin_percent: report.power_budget_margin_percent() }
    }
}

impl RunOptions {
    /// The parameters of `schematic.run_erc`.
    fn params(self) -> serde_json::Value {
        json!({
            "strict": self.strict,
            "severities": {"lone_global_label": self.lone_global_label},
            "power_budget_margin_percent": self.margin_percent,
        })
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

impl Navigation {
    /// An unrecognized label ID still centres on the anchor.
    fn named(sheet: pcbcraft_engine::SheetTarget, at: Point, object: &str, power: bool) -> Self {
        let selection = if power {
            Selection::one_symbol(object.to_owned())
        } else {
            object.strip_prefix("net-label-").and_then(|id| id.parse::<u64>().ok()).map_or_else(Selection::default, Selection::one_net_label)
        };
        Self { sheet, selection, at }
    }
}

impl From<&erc::multiple_net_names::Anchor> for Navigation {
    fn from(anchor: &erc::multiple_net_names::Anchor) -> Self {
        Self::named(anchor.sheet, anchor.at, &anchor.object, anchor.kind == erc::multiple_net_names::AnchorKind::Power)
    }
}

impl From<&label_names::Placement> for Navigation {
    fn from(at: &label_names::Placement) -> Self {
        Self::named(at.sheet, at.at, &at.object, at.source == label_names::Source::Power)
    }
}

impl From<&erc::hierarchy_pairing::Appearance> for Navigation {
    fn from(at: &erc::hierarchy_pairing::Appearance) -> Self {
        Self { sheet: at.sheet, selection: Selection::default(), at: at.at }
    }
}

/// What a row offers for the project's waivers.
enum Waiver {
    /// Accept this finding with a reason.
    Add(FindingId),
    /// Drop the waiver of this finding, which has this reason.
    Remove(FindingId, String),
}

/// One bounded display row uses an optional marker target for removal and sheet positions for navigation.
struct Row {
    target: Option<Attachment>,
    label: String,
    summary: String,
    positions: Vec<Navigation>,
    issue: Option<&'static str>,
    waiver: Option<Waiver>,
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
        "dangling_wire" => "Unterminated wire end",
        "no_connect_not_dangling" => "Marked wire end is connected",
        erc::hierarchy_pairing::UNMATCHED_HIERARCHICAL_LABEL => "Hierarchical label has no parent sheet placement",
        erc::undriven_input::RULE_ID => "Net with inputs has no driver",
        erc::multiply_driven::RULE_ID => "Net has conflicting drivers",
        erc::pin_conflict::RULE_ID => "Connection types conflict",
        erc::voltage_rating::VOLTAGE_RATING_EXCEEDED => "Voltage rating exceeded",
        erc::capacitor_polarity::RULE_ID => "Reversed capacitor",
        erc::multiple_net_names::RULE_ID => "Net has more than one name",
        label_names::CASE_ONLY => "Names differ only in case",
        label_names::LOCAL_GLOBAL => "Same name used by local and global labels",
        label_names::LONE_GLOBAL => "Global label used only once",
        erc::missing_pull::RULE_ID => "Open-collector/emitter net has no pull resistor",
        "single_pin_net" => "Net has only one pin",
        "passive_only_net" => "Net has only passive pins",
        erc::power_budget::RULE_ID => "Rail current budget exceeded",
        erc::supply_range::SUPPLY_ABOVE_MAX => "Rail voltage above supply_max",
        erc::supply_range::SUPPLY_BELOW_MIN => "Rail voltage below supply_min",
        erc::supply_range::SUPPLY_BELOW_UVLO => "Rail voltage below UVLO",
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

/// Formats report records as rows, naming parts by their references.
struct Rows<'a> {
    references: HashMap<String, &'a str>,
}

impl<'a> Rows<'a> {
    fn new(project: Option<&'a Project>) -> Self {
        Self { references: project.into_iter().flat_map(Project::components).map(|part| (part.id(), part.reference())).collect() }
    }

    fn reference<'b>(&self, part: &'b str) -> &'b str
    where
        'a: 'b,
    {
        self.references.get(part).copied().unwrap_or(part)
    }

    /// A pin finding, or a marker that agrees with the circuit when there is no `issue`.
    fn pin(&self, target: &no_connect::Target, appearances: &[Appearance], issue: Option<&'static str>) -> Row {
        let label = format!("{} pin {}", self.reference(&target.part), target.terminal);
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
                let position = Navigation { sheet: finding.sheet, selection: Selection::default(), at: finding.at };
                row(label.into(), format!("{label} · {}{names}", rule_label(finding.rule)), vec![position], finding.rule)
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
            Finding::MultipleNetNames(finding) => {
                let label = finding.names.join(" / ");
                let summary = format!(
                    "{label} · resolved as {} ({}) · {} ({})",
                    finding.net_name,
                    finding.resolution,
                    rule_label(finding.rule),
                    finding.severity
                );
                row(label, summary, finding.anchors.iter().map(Navigation::from).collect(), finding.rule)
            }
            Finding::LabelNames(finding) => {
                let names = finding.names.iter().map(|usage| usage.name.as_str()).collect::<Vec<_>>().join(", ");
                let summary = format!("{names} · {} ({})", rule_label(finding.rule), finding.severity);
                let label = finding.names.first().map(|usage| usage.name.clone()).unwrap_or_default();
                let first = finding.names.iter().find_map(|usage| usage.placements.first());
                row(label, summary, first.map(Navigation::from).into_iter().collect(), finding.rule)
            }
            Finding::MissingPull(finding) => {
                let label = finding.net_name.clone();
                let summary = format!("{label} · {} open-collector/emitter pin(s) without a pull resistor (warning)", finding.total_open_pins);
                let positions = finding.open_pins.iter().flat_map(|pin| &pin.appearances).map(Navigation::from).collect();
                row(label, summary, positions, finding.rule)
            }
            Finding::NetPopulation(finding) => {
                let label = finding.net_name.clone();
                let summary = if finding.rule == erc::SINGLE_PIN_NET.id {
                    format!("{label} · Only one pin (warning)")
                } else {
                    format!("{label} · {} passive pins only (warning)", finding.total_pins)
                };
                let positions = finding.pins.iter().flat_map(|pin| &pin.appearances).map(Navigation::from).collect();
                row(label, summary, positions, finding.rule)
            }
            Finding::PowerBudget(finding) => {
                let positions = finding.appearances.iter().map(Navigation::from).collect();
                row(finding.source_reference.clone(), finding.message.clone(), positions, finding.rule)
            }
            Finding::SupplyRange(finding) => {
                let positions = finding.appearances.iter().map(Navigation::from).collect();
                row(finding.consumer.reference.clone(), finding.message.clone(), positions, finding.rule)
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
        let part = key.next().and_then(|part| self.references.get(part));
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
        if let Some(pairing) = report.hierarchy_pairing() {
            rows.extend(pairing.findings.iter().map(|found| self.open(&found.key, None, &Finding::HierarchyPairing(found.clone()))));
        }
        if let Some(check) = report.undriven_input() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::UndrivenInput(found.clone()))));
        }
        if let Some(check) = report.multiply_driven() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::MultiplyDriven(found.clone()))));
        }
        if let Some(check) = report.multiple_net_names() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::MultipleNetNames(found.clone()))));
        }
        if let Some(check) = report.missing_pull() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::MissingPull(found.clone()))));
        }
        for check in [report.single_pin_net(), report.passive_only_net()].into_iter().flatten() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::NetPopulation(found.clone()))));
        }
        if let Some(check) = report.label_names() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::LabelNames(found.clone()))));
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
        if let Some(budget) = report.power_budget() {
            rows.extend(budget.findings.iter().map(|found| self.open(&found.key, None, &Finding::PowerBudget(found.clone()))));
            rows.extend(budget.not_checked.iter().map(|item| Row {
                target: None,
                label: item.reference.clone().or_else(|| item.rail_name.clone()).unwrap_or_default(),
                summary: item.message.clone(),
                positions: item.appearances.iter().map(Navigation::from).collect(),
                issue: None,
                waiver: None,
            }));
        }
        if let Some(range) = report.supply_range() {
            rows.extend(range.findings.iter().map(|found| self.open(&found.key, None, &Finding::SupplyRange(found.clone()))));
            rows.extend(range.not_checked.iter().map(|item| Row {
                target: None,
                label: item.reference.clone().or_else(|| item.rail_name.clone()).unwrap_or_default(),
                summary: item.message.clone(),
                positions: item.appearances.iter().map(Navigation::from).collect(),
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
        self.run_erc_with(source, RunOptions::default());
    }

    /// Run ERC with the requested options and show its report.
    pub(super) fn run_erc_with(&mut self, source: ViewInput, options: RunOptions) {
        self.run(erc::RUN, &options.params());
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
        let used_lone_label = ran.as_ref().map_or(erc::Severity::Ignore, |(report, _)| report.severities.lone_global_label);
        let mut next_lone_label = inspection.next_lone_label.unwrap_or(used_lone_label);
        let no_connect = current_report.and_then(|report| report.no_connect());
        let pairing = current_report.and_then(|report| report.hierarchy_pairing());
        let conflicts = current_report.and_then(|report| report.pin_conflict());
        let polarity = current_report.and_then(|report| report.capacitor_polarity());
        let power_budget = current_report
            .and_then(|report| report.power_budget())
            .filter(|report| report.total_within_budget + report.total_findings + report.total_not_checked > 0);
        let supply_range = current_report
            .and_then(|report| report.supply_range())
            .filter(|report| report.total_within_range + report.total_findings + report.total_not_checked > 0);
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
                    let built = Rows::new(self.session.project()).of(ran_report);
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
        let mut options = ran.as_ref().map(|(report, _)| RunOptions::from(&**report)).unwrap_or_default();
        let ran_margin = options.margin_percent;
        options.margin_percent = inspection.margin_draft.unwrap_or(ran_margin);
        let mut dragging = false;
        let mut waive = None::<erc_waivers::Draft>;
        let mut unwaive = None::<FindingId>;
        let closing = shell::dialog_width(ctx, "erc_report", "Electrical rules check", 540., |ui| {
            match (&ran, current_report) {
                (Some((ran, _)), Some(_)) => {
                    let rule_titles = ran
                        .rules
                        .iter()
                        .filter(|rule| match &rule.result {
                            erc::RuleResult::VoltageRating(_) => ratings.is_some(),
                            erc::RuleResult::PassiveOnlyNetCheck(report) => report.enabled,
                            erc::RuleResult::PowerBudget(_) => power_budget.is_some(),
                            erc::RuleResult::SupplyRange(_) => supply_range.is_some(),
                            _ => true,
                        })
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
                    let labels = ran.label_names();
                    if let Some(labels) = labels.filter(|report| report.total_findings > 0) {
                        ui.label(format!("{}: {}", erc::LABEL_NAMES.title, labels.total_findings));
                    }
                    let omitted = |finding: &label_names::Finding| {
                        finding.names.len() < finding.total_names || finding.names.iter().any(|u| u.placements.len() < u.total_placements)
                    };
                    let waived_omitted = ran.waived.iter().any(|w| matches!(&w.finding, Finding::LabelNames(finding) if omitted(finding)));
                    if labels.is_some_and(|report| report.truncated || report.findings.iter().any(omitted)) || waived_omitted {
                        ui.label("Some label findings, names or placements are omitted.");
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
                    let unchecked_budget = power_budget.map_or(0, |report| report.total_not_checked);
                    if let Some(report) = power_budget {
                        ui.label(format!(
                            "Power budgets ({}% margin): {} within budget · {} over · {unchecked_budget} not checked",
                            report.margin_percent, report.total_within_budget, report.total_findings
                        ));
                    }
                    let unchecked_range = supply_range.map_or(0, |report| report.total_not_checked);
                    if let Some(report) = supply_range {
                        ui.label(format!(
                            "Supply ranges: {} within range · {} out of range · {unchecked_range} not checked",
                            report.total_within_range, report.total_findings
                        ));
                    }
                    // Accepted findings and waivers that no longer apply are not "no problems".
                    let (waived, stale) = (ran.waived.len(), ran.stale_waivers.len());
                    if waived + stale > 0 {
                        let shortened = if ran.waived_truncated { " (list shortened)" } else { "" };
                        ui.label(format!("Waived: {waived}{shortened} · Stale waivers: {stale}"));
                    }
                    if ran.total_findings + total_markers + not_checked + unchecked_polarity + unchecked_budget + unchecked_range + waived + stale
                        == 0
                    {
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
            if input.is_none() {
                ui.label(shell::dim("Open a schematic view to navigate."));
            }
            if let Some(ran) = current_report
                && ran.rules.iter().any(|rule| rule.truncated)
            {
                let shown_markers = no_connect.map_or(0, |report| report.markers.len() + report.wire_markers.len());
                let shown_findings = no_connect.map_or(0, |report| report.findings.len() + report.wire_findings.len())
                    + ran.bus().map_or(0, |report| report.findings.len())
                    + pairing.map_or(0, |report| report.findings.len())
                    + conflicts.map_or(0, |report| report.findings.len())
                    + ran.multiply_driven().map_or(0, |report| report.findings.len())
                    + ran.undriven_input().map_or(0, |report| report.findings.len())
                    + polarity.map_or(0, |report| report.findings.len())
                    + ran.multiple_net_names().map_or(0, |report| report.findings.len())
                    + ran.label_names().map_or(0, |report| report.findings.len())
                    + ratings.map_or(0, |report| report.findings.len())
                    + ran.missing_pull().map_or(0, |report| report.findings.len())
                    + ran.single_pin_net().map_or(0, |report| report.findings.len())
                    + ran.passive_only_net().map_or(0, |report| report.findings.len())
                    + ran.power_budget().map_or(0, |report| report.findings.len())
                    + ran.supply_range().map_or(0, |report| report.findings.len());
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
                    let Some(Row { target, label, summary, positions, issue, waiver }) = rows.get(index) else { continue };
                    ui.add(egui::Label::new(summary.as_str()).truncate().show_tooltip_when_elided(false)).on_hover_text(summary.as_str());
                    ui.horizontal(|ui| {
                        // A stale waiver has no finding to show.
                        let show = input.is_some() && !positions.is_empty();
                        let clicked = if matches!(issue, Some(label_names::CASE_ONLY | label_names::LOCAL_GLOBAL | label_names::LONE_GLOBAL)) {
                            let text = format!("Show {label}");
                            let response = controls::bounded_button(ui, ("show_label", index), &text, 260., show)
                                .on_hover_text(&text)
                                .on_disabled_hover_text(&text);
                            if let (Some(report), Some(Waiver::Add(id))) = (current_report, waiver)
                                && let Some(labels) = report.label_names()
                                && let Ok(i) = labels.findings.binary_search_by(|finding| finding.key.cmp(&id.key))
                            {
                                automation::publish(ui, &response, format!("erc_report:report:{}:label:{i}:show", report.revision));
                            }
                            response.clicked()
                        } else {
                            !label.is_empty() && ui.add_enabled_ui(show, |ui| controls::button(ui, format!("Show {label}"))).inner.clicked()
                        };
                        if clicked {
                            navigate = positions.first().cloned();
                        }
                        if let Some(target) = target
                            && !matches!(issue, Some("unconnected_pin" | "dangling_wire"))
                            && ui.add_enabled_ui(input.is_some(), |ui| controls::button(ui, "Remove marker")).inner.clicked()
                        {
                            remove = Some(target.clone());
                        }
                        let Some(waiver) = waiver else { return };
                        let (name, action, id) = match waiver {
                            Waiver::Add(id) => ("Waive…", "waive", id),
                            Waiver::Remove(id, _) => ("Remove waiver", "remove_waiver", id),
                        };
                        if controls::named_button(ui, input.is_some(), name, waiver_target(action, id)).clicked() {
                            match (waiver, input, current_report) {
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
                }
            });
            ui.add_enabled_ui(input.is_some(), |ui| lone_label_severity_choice(ui, &mut next_lone_label));
            if next_lone_label != used_lone_label {
                ui.label(shell::dim("Run again to apply the selected severity."));
            }
            ui.horizontal(|ui| {
                ui.add_enabled_ui(input.is_some(), |ui| {
                    let label = ui.label("Power budget warning margin");
                    let field = egui::DragValue::new(&mut options.margin_percent).range(1..=100).suffix("%").update_while_editing(false);
                    let response = ui
                        .add(field)
                        .labelled_by(label.id)
                        .on_hover_text("Warn when the loads on a rail draw more than this share of its source's rated output current.");
                    automation::publish(ui, &response, crate::dialog_target!("no_connect_check", "margin"));
                    dragging = response.dragged();
                });
            });
            ui.horizontal(|ui| {
                rerun = controls::named_button(ui, input.is_some(), "Run again", "erc_report:run_again").clicked();
                rerun |= ui
                    .add_enabled_ui(input.is_some(), |ui| controls::checkbox(ui, &mut options.strict, "Strict (passive-only nets)").changed())
                    .inner;
                ratings_form =
                    controls::named_button(ui, input.is_some(), "Voltage ratings…", crate::dialog_target!("no_connect_check", "voltage_ratings"))
                        .clicked();
                close = controls::named_button(ui, true, "Close", crate::dialog_target!("no_connect_check", "close")).clicked();
            });
        });
        inspection.margin_draft = (dragging && options.margin_percent != ran_margin).then_some(options.margin_percent);
        inspection.next_lone_label = (next_lone_label != used_lone_label).then_some(next_lone_label);
        rerun |= !dragging && options.margin_percent != ran_margin;
        if rerun && input.is_some() {
            options.lone_global_label = next_lone_label;
            inspection.margin_draft = None;
            inspection.next_lone_label = None;
            self.run(erc::RUN, &options.params());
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
                self.run(erc::RUN, &options.params());
            }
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
