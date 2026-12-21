//! The native Simulation workspace shares the schematic editor and its project transactions.
mod chart;
mod model;
mod probes;
mod setup_file;

use std::{
    collections::BTreeMap,
    sync::{Arc, mpsc},
    time::Duration,
};

use egui::{Pos2, Rect, Stroke, Ui};
use model::{NamedSource, Run, solve};
use pcbcraft_chrome::{
    Tokens, automation, controls,
    workspace::{self, Placement, RibbonTool, ToolIcon},
};
use pcbcraft_engine::{
    Project, SheetTarget,
    simulation_setup::{Configuration, Mode, Probe, Reading, SET_SETUP, Setup, VoltagePoint},
};
use pcbcraft_simulation::{
    Complex64, SourceKind, expression,
    spice::{Directive, Scale, VoltageSource, Wave},
};
use probes::{Drag, PinView, ProbeView, Tool, VoltagePointView};

use crate::{PcbApp, canvas_camera::Camera, editor_view::ViewId};

const PLAYBACK_SECONDS: f64 = 8.0;
const AC_PREVIEW_SECONDS: f32 = 3.0;
const MARKER_PERIODS_PER_AMP_SECOND: f64 = 1_000.0;
const LINEAR_MARKER_RATE: f64 = 10.0;
const FAST_MARKER_HEADROOM: f64 = 8.0;
const PLAYBACK_SPEEDS: &[(f64, &str, &str)] = &[
    (0.01, "0.01", "0.01×"),
    (0.025, "0.025", "0.025×"),
    (0.05, "0.05", "0.05×"),
    (0.1, "0.1", "0.1×"),
    (0.25, "0.25", "0.25×"),
    (0.5, "0.5", "0.5×"),
    (1.0, "1", "1×"),
    (2.0, "2", "2×"),
    (4.0, "4", "4×"),
    (8.0, "8", "8×"),
];
const ANALYSES: &[(Mode, &str, &str)] = &[
    (Mode::Dc, "dc", "DC operating point"),
    (Mode::DcSweep, "dc-sweep", "DC sweep"),
    (Mode::Ac, "ac", "AC response"),
    (Mode::Transient, "transient", "Transient"),
];

trait SetupAnalysis {
    fn directive(&self, sweep: Option<&NamedSource>) -> Directive;
    fn apply_directive(&mut self, directive: Directive, sweep: Option<&NamedSource>) -> Result<(), String>;
    fn source_settings(&self, source: &NamedSource) -> VoltageSource;
    fn source_fallback(&self, source: &NamedSource) -> VoltageSource;
    fn sweep_source<'a>(&self, sources: &'a [NamedSource]) -> Option<&'a NamedSource>;
    fn parse_directive<'a>(line: &str, sources: &'a [NamedSource]) -> Result<(Directive, Option<&'a NamedSource>), String>;
    fn resolve_directive<'a>(&self, project: &Project, sources: &'a [NamedSource]) -> Result<(Directive, Option<&'a str>), String>;
}

impl SetupAnalysis for Setup {
    /// Convert display units (ms, µs, and mA) to SI for solver cards.
    fn directive(&self, sweep: Option<&NamedSource>) -> Directive {
        match self.mode {
            Mode::Dc => Directive::OperatingPoint,
            Mode::DcSweep => {
                let scale = sweep.map_or(1.0, |source| source_scale(source.kind));
                Directive::Dc { start: self.dc_start / scale, stop: self.dc_stop / scale, step: self.dc_step / scale }
            }
            Mode::Ac => Directive::Ac { scale: self.ac_scale, points: self.ac_points, start: self.ac_start, stop: self.ac_stop },
            Mode::Transient => Directive::Transient {
                step: self.print_us * 1e-6,
                stop: self.stop_ms * 1e-3,
                start: self.start_ms * 1e-3,
                max_step: self.step_us * 1e-6,
            },
        }
    }

    /// Apply the parsed card only if its values fit the units used by the setup form.
    fn apply_directive(&mut self, directive: Directive, sweep: Option<&NamedSource>) -> Result<(), String> {
        let check = |values: &[f64]| {
            if values.iter().all(|value| value.is_finite()) { Ok(()) } else { Err("The directive exceeds the supported settings range.".to_owned()) }
        };
        match directive {
            Directive::OperatingPoint => self.mode = Mode::Dc,
            Directive::Dc { start, stop, step } => {
                let scale = sweep.map_or(1.0, |source| source_scale(source.kind));
                let fields = [start * scale, stop * scale, step * scale];
                check(&fields)?;
                self.mode = Mode::DcSweep;
                self.sweep_source = sweep.map(|source| source.id.clone());
                [self.dc_start, self.dc_stop, self.dc_step] = fields;
            }
            Directive::Ac { scale, points, start, stop } => {
                self.mode = Mode::Ac;
                (self.ac_scale, self.ac_points, self.ac_start, self.ac_stop) = (scale, points, start, stop);
            }
            Directive::Transient { step, stop, start, max_step } => {
                let fields = [step * 1e6, stop * 1e3, start * 1e3, max_step * 1e6];
                check(&fields)?;
                self.mode = Mode::Transient;
                [self.print_us, self.stop_ms, self.start_ms, self.step_us] = fields;
            }
        }
        Ok(())
    }

    /// Use the saved parameters by component ID, with safe defaults for newly added sources.
    fn source_settings(&self, source: &NamedSource) -> VoltageSource {
        source.authored.map(VoltageSource::from).unwrap_or_else(|| self.source_fallback(source))
    }

    /// Keep setup-file defaults separate so Undo can remove a schematic override.
    fn source_fallback(&self, source: &NamedSource) -> VoltageSource {
        self.sources.get(&source.id).copied().unwrap_or_else(|| {
            let first = source.enabled_index == 0;
            match (source.kind, first) {
                (SourceKind::Voltage, true) => self.source,
                (SourceKind::Current, true) => VoltageSource { dc: 1e-3, ac: 1e-3, phase_deg: 0.0, wave: Wave::Constant },
                (_, false) => VoltageSource { dc: 0.0, ac: 0.0, phase_deg: 0.0, wave: Wave::Constant },
            }
        })
    }

    /// A GUI sweep uses a stable source binding, with the first source as the initial choice.
    fn sweep_source<'a>(&self, sources: &'a [NamedSource]) -> Option<&'a NamedSource> {
        match self.sweep_source.as_deref() {
            Some(id) => sources.iter().find(|source| source.id == id),
            None => sources.first(),
        }
    }

    /// Resolve textual DC sweeps only when one source matches the reference ignoring ASCII case.
    /// A sweep selected by component ID does not need this name lookup.
    fn parse_directive<'a>(line: &str, sources: &'a [NamedSource]) -> Result<(Directive, Option<&'a NamedSource>), String> {
        let mut words = line.split_ascii_whitespace();
        let source = if words.next().is_some_and(|word| word.eq_ignore_ascii_case(".dc")) {
            let name = words.next().ok_or("Name a source in the .dc directive.")?;
            let mut matches = sources.iter().filter(|source| source.reference.eq_ignore_ascii_case(name));
            let source = matches.next().ok_or_else(|| format!("No simulation source named {name}."))?;
            if matches.next().is_some() {
                return Err(format!("Simulation source {name} is ambiguous. Give the sources distinct references."));
            }
            Some(source)
        } else {
            None
        };
        let directive = Directive::parse(line, source.map_or("", |source| source.reference.as_str()))?;
        Ok((directive, source))
    }

    /// Run either the configured analysis or one matching directive authored on the sheet.
    fn resolve_directive<'a>(&self, project: &Project, sources: &'a [NamedSource]) -> Result<(Directive, Option<&'a str>), String> {
        if !self.sheet_directives {
            let source = self.sweep_source(sources);
            return Ok((self.directive(source), source.map(|source| source.id.as_str())));
        }
        let keyword = match self.mode {
            Mode::Dc => ".op",
            Mode::DcSweep => ".dc",
            Mode::Ac => ".ac",
            Mode::Transient => ".tran",
        };
        let mut lines = project
            .texts()
            .iter()
            .flat_map(|note| note.text.lines())
            .map(str::trim)
            .filter(|line| line.split_ascii_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case(keyword)));
        let line = lines.next().ok_or_else(|| format!("Place a {keyword} directive as text on this schematic, or turn off schematic directives."))?;
        if lines.next().is_some() {
            return Err(format!("Choose one {keyword} directive for this sheet."));
        }
        let (directive, source) = Self::parse_directive(line, sources)?;
        Ok((directive, source.map(|source| source.id.as_str())))
    }
}

/// The source form used by inline and expanded schematic Properties.
#[derive(Clone, Debug)]
pub(crate) struct SourceEdit {
    kind: SourceKind,
    original: VoltageSource,
    settings: VoltageSource,
    spice_text: String,
    notice: Option<String>,
}

impl SourceEdit {
    /// Resolve the same fallback that a simulation with this project's sources uses.
    pub(crate) fn for_component(project: &Project, component: &pcbcraft_engine::schematic::PartInstance, flow: Option<&Flow>) -> Option<Self> {
        component.definition.simulation.as_ref().filter(|binding| binding.model.is_source())?;
        let component = component.id();
        let sources = model::named_sources(project);
        let source = sources.iter().find(|source| source.id == component)?;
        let settings = flow.map_or_else(|| Setup::default().source_settings(source), |flow| flow.setup.source_settings(source));
        Some(Self { kind: source.kind, original: settings, settings, spice_text: String::new(), notice: None })
    }

    /// Refresh settings only when the effective fallback changed and the draft is clean.
    pub(crate) fn needs_refresh(&self, current: &Self) -> bool {
        !self.changed() && self.spice_text.is_empty() && self.original != current.original
    }

    pub(crate) fn changed(&self) -> bool {
        self.settings != self.original
    }

    /// Validate the complete waveform before the schematic transaction accepts it.
    pub(crate) fn settings(&self) -> Result<pcbcraft_engine::schematic::source::SourceSettings, String> {
        self.settings.try_into()
    }

    /// Draw the same parameter fields in both presentations of schematic Properties.
    pub(crate) fn show(&mut self, ui: &mut Ui, scope: &str) {
        source_fields(ui, &mut self.settings, self.kind, false, scope);
        source_spice_fields(ui, &mut self.settings, self.kind, &mut self.spice_text, &mut self.notice, scope);
        if let Some(error) = &self.notice {
            ui.label(error);
        }
    }
}

/// Present the same effective source parameters used by Properties and the solver.
pub(crate) fn source_labels(project: &Project, flow: Option<&Flow>) -> crate::schematic_canvas::fields::SourceLabels {
    let default = Setup::default();
    let setup = flow.map_or(&default, |flow| &flow.setup);
    model::named_sources(project)
        .into_iter()
        .filter(|source| source.can_edit_on_schematic)
        .map(|source| {
            let label = source_label(source.kind, setup.source_settings(&source));
            (source.id, label)
        })
        .collect()
}

fn source_label(kind: SourceKind, source: VoltageSource) -> String {
    use pcbcraft_engine::library::parts::{Quantity, display_quantity};
    let unit = match kind {
        SourceKind::Voltage => Quantity::Voltage,
        SourceKind::Current => Quantity::Current,
    };
    let level = |value: f64| display_quantity(&value.to_string(), unit.unit());
    match source.wave {
        Wave::Constant => format!("DC {}", level(source.dc)),
        Wave::Pulse { low, high, .. } => {
            if low == 0.0 {
                return format!("Pulse 0–{}", level(high));
            }
            let low = level(low);
            let high = level(high);
            match (low.split_once(' '), high.split_once(' ')) {
                (Some((value, low_unit)), Some((_, high_unit))) if low_unit == high_unit => format!("Pulse {value}–{high}"),
                _ => format!("Pulse {low} to {high}"),
            }
        }
        Wave::Sine { offset, amplitude, hz, .. } => {
            let amplitude = level(amplitude);
            let frequency = display_quantity(&hz.to_string(), Quantity::Frequency.unit());
            if offset == 0.0 { format!("Sine {amplitude} @ {frequency}") } else { format!("Sine {} ± {amplitude} @ {frequency}", level(offset)) }
        }
    }
}

/// Edit a source's DC, AC, and transient parameters. Return whether a numeric field is being dragged.
fn source_fields(ui: &mut Ui, source: &mut VoltageSource, kind: SourceKind, show_wave: bool, scope: &str) -> bool {
    #[derive(Clone, Copy, PartialEq)]
    enum Shape {
        Constant,
        Pulse,
        Sine,
    }
    let scale = source_scale(kind);
    let unit = source_unit(kind);
    let field = |ui: &mut Ui, label: &str, value: &mut f64| scaled_numeric(ui, &format!("{label} ({unit})"), value, scale, 0.1);
    let mut shape = match source.wave {
        Wave::Constant => Shape::Constant,
        Wave::Pulse { .. } => Shape::Pulse,
        Wave::Sine { .. } => Shape::Sine,
    };
    let shape_changed = pcbcraft_chrome::properties::field(ui, "Waveform", |ui| {
        pcbcraft_chrome::settings::named_choice(
            ui,
            "Waveform",
            &mut shape,
            &[(Shape::Constant, "dc", "DC"), (Shape::Pulse, "pulse", "Pulse"), (Shape::Sine, "sine", "Sine")],
            &format!("{scope}:source-shape"),
        )
    });
    if shape_changed {
        source.wave = match shape {
            Shape::Constant => Wave::Constant,
            Shape::Pulse => {
                let mut wave = Wave::pulse();
                if let Wave::Pulse { high, .. } = &mut wave {
                    *high /= scale;
                }
                wave
            }
            Shape::Sine => {
                let mut wave = Wave::sine();
                if let Wave::Sine { amplitude, .. } = &mut wave {
                    *amplitude /= scale;
                }
                wave
            }
        };
    }
    let dc = field(ui, "DC", &mut source.dc).on_hover_text("Source value for DC operating point. For AC response, set AC magnitude.");
    automation::publish(ui, &dc, format!("{scope}:source-dc"));
    let ac = field(ui, "AC magnitude", &mut source.ac);
    automation::publish(ui, &ac, format!("{scope}:source-ac"));
    let phase = numeric(ui, "AC phase (°)", &mut source.phase_deg, 1.0);
    automation::publish(ui, &phase, format!("{scope}:source-ac-phase"));
    let mut dragging = dc.dragged() || ac.dragged() || phase.dragged();
    let options = match source.wave {
        Wave::Pulse { .. } => Some("Pulse settings"),
        Wave::Sine { .. } => Some("Sine settings"),
        Wave::Constant => None,
    };
    if let Some(options) = options {
        controls::named_collapsing_unindented(
            ui,
            "waveform-settings",
            options,
            show_wave,
            shape_changed.then_some(true),
            format!("{scope}:waveform-settings"),
            |ui| match &mut source.wave {
                Wave::Pulse { low, high, delay, rise, fall, width, period } => {
                    for (key, label, value) in [("low", "Low", low), ("high", "High", high)] {
                        let response = field(ui, label, value);
                        dragging |= response.dragged();
                        automation::publish(ui, &response, format!("{scope}:pulse:{key}"));
                    }
                    for (key, label, value, factor, step) in [
                        ("delay", "Delay (ms)", delay, 1e3, 0.01),
                        ("rise", "Rise (ns)", rise, 1e9, 1.0),
                        ("fall", "Fall (ns)", fall, 1e9, 1.0),
                        ("width", "Width (ms)", width, 1e3, 0.01),
                        ("period", "Period (ms)", period, 1e3, 0.01),
                    ] {
                        let response = scaled_numeric(ui, label, value, factor, step);
                        dragging |= response.dragged();
                        automation::publish(ui, &response, format!("{scope}:pulse:{key}"));
                    }
                }
                Wave::Sine { offset, amplitude, hz, delay, damping, phase_deg } => {
                    for (key, label, value) in [("offset", "Offset", offset), ("amplitude", "Amplitude", amplitude)] {
                        let response = field(ui, label, value);
                        dragging |= response.dragged();
                        automation::publish(ui, &response, format!("{scope}:sine:{key}"));
                    }
                    for (key, label, value, factor, step) in [
                        ("frequency", "Frequency (Hz)", hz, 1.0, 10.0),
                        ("delay", "Delay (ms)", delay, 1e3, 0.01),
                        ("damping", "Damping (1/s)", damping, 1.0, 1.0),
                        ("phase", "Phase (°)", phase_deg, 1.0, 1.0),
                    ] {
                        let response = scaled_numeric(ui, label, value, factor, step);
                        dragging |= response.dragged();
                        automation::publish(ui, &response, format!("{scope}:sine:{key}"));
                    }
                }
                Wave::Constant => {}
            },
        );
    }
    dragging
}

/// Parse an optional SPICE source clause into the same typed parameters as the GUI fields.
fn source_spice_fields(ui: &mut Ui, source: &mut VoltageSource, kind: SourceKind, text: &mut String, notice: &mut Option<String>, scope: &str) {
    controls::named_collapsing(ui, "source-spice", "SPICE parameters", false, None, format!("{scope}:source-parameters"), |ui| {
        if let Ok(clause) = source.clause() {
            ui.monospace(clause);
        }

        let response = ui.add(
            pcbcraft_chrome::properties::input(text)
                .hint_text(if kind == SourceKind::Current { "DC 1m AC 0" } else { "DC 5 AC 1" })
                .char_limit(512)
                .desired_width(ui.available_width()),
        );
        automation::publish(ui, &response, format!("{scope}:source-text"));
        if controls::named_button(ui, !text.trim().is_empty(), "Apply source parameters", format!("{scope}:apply-source")).clicked() {
            match VoltageSource::parse(text) {
                Ok(parsed) => {
                    *source = parsed;
                    text.clear();
                    *notice = None;
                }
                Err(error) => *notice = Some(error),
            }
        }
    });
}

/// Present current in mA and voltage in V while keeping solver quantities in SI units.
fn source_scale(kind: SourceKind) -> f64 {
    match kind {
        SourceKind::Voltage => 1.0,
        SourceKind::Current => 1_000.0,
    }
}

fn source_unit(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Voltage => "V",
        SourceKind::Current => "mA",
    }
}

/// Present actual source designators while saving only the stable schematic identity.
fn choose_source(ui: &mut Ui, label: &str, handle: &str, sources: &[NamedSource], selected: &mut Option<String>) -> bool {
    let mut index = match selected.as_deref() {
        Some(id) => sources.iter().position(|source| source.id == id).unwrap_or(sources.len()),
        None => 0,
    };
    let choices: Vec<_> = sources.iter().enumerate().map(|(index, source)| (index, source.id.as_str(), source.reference.as_str())).collect();
    let changed =
        pcbcraft_chrome::properties::field(ui, label, |ui| pcbcraft_chrome::settings::named_choice(ui, label, &mut index, &choices, handle));
    if changed {
        *selected = sources.get(index).map(|source| source.id.clone());
    }
    changed
}

fn panel_section(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui)) {
    pcbcraft_chrome::settings::subheading(ui, title);
    ui.separator();
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = Tokens::get().space_4;
        body(ui);
    });
}

fn numeric(ui: &mut Ui, label: &str, value: &mut f64, speed: f64) -> egui::Response {
    scaled_numeric(ui, label, value, 1.0, speed)
}

/// Edit a finite scaled number using its visible property label as the accessible name.
fn scaled_numeric(ui: &mut Ui, label: &str, value: &mut f64, scale: f64, speed: f64) -> egui::Response {
    pcbcraft_chrome::properties::labelled_field(ui, label, |ui| {
        let mut displayed = *value * scale;
        let response =
            ui.add_sized([ui.available_width(), Tokens::get().control_height], egui::DragValue::new(&mut displayed).speed(speed).max_decimals(9));
        if response.changed() && displayed.is_finite() {
            *value = displayed / scale;
        }
        response
    })
}

#[derive(Debug)]
pub(super) struct Flow {
    pub active: bool,
    file: Option<mpsc::Receiver<Result<setup_file::Outcome, String>>>,
    file_notice: Option<String>,
    setup: Setup,
    stored_setup: Option<(SheetTarget, Option<Configuration>)>,
    rejected_setup: Option<(Configuration, String)>,
    numeric_dragging: bool,
    playback_speed: f64,
    job: Option<Job>,
    overlay: Option<Overlay>,
    dock_open: bool,
    graph: Option<GraphPlacement>,
    dock_collapsed: bool,
    probe_tool: Option<Tool>,
    probe_drag: Option<Drag>,
    probe_hover: Option<Pos2>,
    probe_pressed: bool,
    probes: Vec<Probe>,
    expression: String,
    spice_source: String,
    source_selected: Option<String>,
    spice_directive: String,
    spice_notice: Option<String>,
    plot_probe: usize,
    spectrum: bool,
}

impl Default for Flow {
    fn default() -> Self {
        Self {
            active: false,
            file: None,
            file_notice: None,
            setup: Setup::default(),
            stored_setup: None,
            rejected_setup: None,
            numeric_dragging: false,
            playback_speed: 1.0,
            job: None,
            overlay: None,
            dock_open: true,
            graph: None,
            dock_collapsed: false,
            probe_tool: None,
            probe_drag: None,
            probe_hover: None,
            probe_pressed: false,
            probes: Vec::new(),
            expression: String::new(),
            spice_source: String::new(),
            source_selected: None,
            spice_directive: String::new(),
            spice_notice: None,
            plot_probe: 0,
            spectrum: false,
        }
    }
}

#[derive(Debug)]
struct Job {
    sheet: SheetTarget,
    revision: u64,
    setup: Setup,
    state: State,
}

impl Job {
    /// A result is usable only for the sheet, project revision, and settings it solved.
    fn matches(&self, project: &Project, revision: u64, setup: &Setup) -> bool {
        self.sheet == project.sheet_target() && self.revision == revision && self.setup == *setup
    }
}

#[derive(Debug)]
enum State {
    Solving(mpsc::Receiver<Result<Run, String>>),
    Ready(Box<Replay>),
    Failed(String),
}

#[derive(Debug)]
struct Replay {
    run: Run,
    cursor: f64,
    playing: bool,
    phase: f32,
    marker_phases: BTreeMap<String, f64>,
    chart: Option<chart::Series>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GraphPlacement {
    Split,
    Detached,
}

#[derive(Debug)]
pub(super) struct Overlay {
    revision: u64,
    wires: BTreeMap<String, WireOverlay>,
    labels: Vec<String>,
    ac_voltage_scale: Option<f64>,
}

#[derive(Debug)]
struct WireOverlay {
    voltage: f64,
    current: f64,
    marker_phase: f64,
}

/// Advance through one marker spacing using signed branch current in amps and elapsed preview seconds.
fn advance_marker_phase(phase: f64, current_amps: f64, playback_speed: f64, seconds: f64) -> f64 {
    let rate = current_amps.abs() * (MARKER_PERIODS_PER_AMP_SECOND * playback_speed);
    let excess = (rate - LINEAR_MARKER_RATE).max(0.0);
    // Compress fast motion gradually so high currents still produce different speeds.
    let rate = rate.min(LINEAR_MARKER_RATE) + FAST_MARKER_HEADROOM * (1.0 - FAST_MARKER_HEADROOM / (FAST_MARKER_HEADROOM + excess));
    (phase + rate.copysign(current_amps) * seconds).rem_euclid(1.0)
}

impl PcbApp {
    pub(super) fn place_simulation(&mut self, ctx: &egui::Context, placement: Placement) -> Result<(), String> {
        self.session.project().ok_or("Open a schematic to simulate it.")?;
        let source = self.views.active.id();
        let (id, host) = match placement {
            Placement::Here => (source, self.views.host),
            Placement::Beside => (self.views.open_beside(source).ok_or("Could not create a Simulation pane.")?, self.views.host),
            Placement::Window => {
                let host = self.views.open_window(source).ok_or("Could not create a Simulation window.")?;
                (self.views.hosts[&host].focused, host)
            }
        };
        self.views.switch_workspace(id, crate::Workspace::Schematic, &self.session);
        self.library_editors.focus(None)?;
        self.home = false;
        if host == self.views.host {
            self.activate_editor(ctx, id);
            self.ribbon_tab = crate::RUN_SIMULATION_TAB;
        }
        if let Some(view) = self.views.view_mut(id) {
            view.simulation.get_or_insert_with(Flow::default).active = true;
        }
        self.begin_circuit_flow(ctx, id);
        ctx.send_viewport_cmd_to(crate::editor_windows::viewport(host), egui::ViewportCommand::Focus);
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Restore the sheet's saved setup before starting analysis for the requested view.
    fn begin_circuit_flow(&mut self, ctx: &egui::Context, id: ViewId) {
        let Some(view) = self.views.view_mut(id) else { return };
        let Some(project) = view.snapshot(&self.session) else { return };
        if let Some(flow) = &mut view.simulation {
            flow.restore_project_setup(&project);
            flow.start(ctx, project, self.session.revision());
        }
    }

    pub(super) fn simulation_run_tab(&mut self, ui: &mut Ui) {
        let actions = [
            RibbonTool {
                icon: ToolIcon::Measure,
                label: "Run analysis",
                description: "Run the current simulation setup",
                shortcut: "",
                enabled: self.session.project().is_some(),
                active: false,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Settings,
                label: "Simulation setup",
                description: "Show analysis settings and playback",
                shortcut: "",
                enabled: true,
                active: false,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Measure,
                label: "Waveforms",
                description: "Open waveforms in a split pane",
                shortcut: "",
                enabled: true,
                active: false,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Measure,
                label: "Detach waveforms",
                description: "Open waveforms in a separate window",
                shortcut: "",
                enabled: true,
                active: false,
                menu_check: None,
            },
        ];
        match workspace::ribbon_group_with_menu(ui, "Simulation", &actions, &[]) {
            Some(0) => self.begin_circuit_flow(ui.ctx(), self.views.active.id()),
            Some(index) => {
                if let Some(flow) = &mut self.views.active.simulation {
                    if index == 1 {
                        flow.dock_open = !flow.dock_open;
                    } else {
                        let placement = if index == 2 { GraphPlacement::Split } else { GraphPlacement::Detached };
                        flow.graph = (flow.graph != Some(placement)).then_some(placement);
                    }
                }
            }
            None => {}
        }
    }

    /// Draw the controls and publish settled edits through the session. Return `Rect::NOTHING`
    /// when the active view has no project snapshot or Simulation flow.
    pub(super) fn simulation_controls(&mut self, ui: &mut Ui, area: Rect) -> Rect {
        let view = &mut self.views.active;
        let snapshot = view.snapshot(&self.session);
        let id = view.id();
        let (Some(project), Some(flow)) = (snapshot, &mut view.simulation) else { return Rect::NOTHING };
        flow.restore_project_setup(&project);
        let rect = flow.controls(ui, area, project.clone(), id, self.session.revision());
        self.commit_simulation_setup(&project);
        rect
    }

    /// Publish the visible sheet's settled Simulation edits through the project session.
    pub(super) fn commit_simulation_setup(&mut self, project: &Project) {
        let Some(flow) = self.views.active.simulation.as_mut().filter(|flow| flow.active) else { return };
        let Some(configuration) = flow.edited_configuration(project) else { return };
        let revision = self.session.revision();
        match self
            .session
            .apply(SET_SETUP, &serde_json::json!({"sheet":project.sheet_target().id(),"configuration":configuration,"expected_revision":revision}))
        {
            Ok(_) => {
                let saved = (configuration != Configuration::default()).then_some(configuration);
                flow.stored_setup = Some((project.sheet_target(), saved));
                flow.rejected_setup = None;
                // Probe and playback edits change the project revision without changing the solve.
                if let Some(job) = &mut flow.job
                    && job.matches(project, revision, &flow.setup)
                {
                    job.revision = self.session.revision();
                    if let Some(overlay) = &mut flow.overlay {
                        overlay.revision = job.revision;
                    }
                }
            }
            Err(error @ pcbcraft_engine::CommandError::InvalidParams(_)) => {
                flow.rejected_setup = Some((configuration, error.to_string()));
            }
            Err(error) => self.message = Some(error.to_string()),
        }
    }

    pub(super) fn simulation_waveform_split(&mut self, ui: &mut Ui) {
        let view = &mut self.views.active;
        let id = view.id();
        let snapshot = view.snapshot(&self.session);
        if let (Some(project), Some(flow)) = (snapshot, &mut view.simulation)
            && flow.graph == Some(GraphPlacement::Split)
        {
            egui::Panel::bottom(egui::Id::unique(("simulation-waveforms-split", id))).resizable(true).default_size(295.0).min_size(140.0).show(
                ui,
                |ui| {
                    ui.horizontal(|ui| {
                        ui.strong("Waveforms");
                        if controls::named_button(ui, true, "Close", "circuit-flow:close-waveforms").clicked() {
                            flow.graph = None;
                        }
                    });
                    flow.graph_contents(ui, &project, self.session.revision());
                },
            );
        }
    }
}

impl Flow {
    /// Clear display and picker state while retaining any in-flight solve for the view.
    pub(super) fn deactivate(&mut self) -> bool {
        if !std::mem::take(&mut self.active) {
            return false;
        }
        if !self.solving() {
            self.job = None;
        }
        self.overlay = None;
        self.file = None;
        self.graph = None;
        self.probe_tool = None;
        self.probe_drag = None;
        self.probe_hover = None;
        true
    }

    /// Restore the sheet's project-owned setup when it changes, including Undo and Redo.
    fn restore_project_setup(&mut self, project: &Project) {
        let sheet = project.sheet_target();
        let saved = project.simulation_setup();
        if self.stored_setup.as_ref().is_some_and(|(target, setup)| *target == sheet && setup.as_ref() == saved) {
            return;
        }
        let Configuration { setup, probes, playback_speed } = saved.cloned().unwrap_or_default();
        self.setup = setup;
        self.probes = probes;
        self.playback_speed = playback_speed;
        self.stored_setup = Some((sheet, saved.cloned()));
        self.rejected_setup = None;
        self.numeric_dragging = false;
        self.cancel_probe_placement();
        self.probe_drag = None;
        self.plot_probe = 0;
    }

    /// Return a settled edit once a numeric or probe drag ends. Leave rejected drafts editable.
    fn edited_configuration(&self, project: &Project) -> Option<Configuration> {
        let (sheet, previous) = self.stored_setup.as_ref()?;
        if self.numeric_dragging || self.probe_drag.is_some() || *sheet != project.sheet_target() || previous.as_ref() != project.simulation_setup() {
            return None;
        }
        let unchanged = previous.as_ref().map_or_else(
            || self.setup == Setup::default() && self.probes.is_empty() && self.playback_speed == 1.0,
            |saved| self.setup == saved.setup && self.probes == saved.probes && self.playback_speed == saved.playback_speed,
        );
        let rejected = self
            .rejected_setup
            .as_ref()
            .is_some_and(|(draft, _)| self.setup == draft.setup && self.probes == draft.probes && self.playback_speed == draft.playback_speed);
        (!unchanged && !rejected).then(|| Configuration {
            setup: self.setup.clone(),
            probes: self.probes.clone(),
            playback_speed: self.playback_speed,
        })
    }

    /// Keep one analysis in flight per view. After it finishes the controls coalesce
    /// changed settings into a new request using the latest visible sheet and revision.
    fn start(&mut self, ctx: &egui::Context, project: Arc<Project>, revision: u64) {
        self.poll_job();
        if self.solving() {
            return;
        }
        let sheet = project.sheet_target();
        let (sender, receiver) = mpsc::channel();
        let repaint = ctx.clone();
        let viewport = ctx.viewport_id();
        let setup = self.setup.clone();
        let worker_setup = setup.clone();
        let state = match std::thread::Builder::new().name("circuit-simulation".into()).spawn(move || {
            let _ = sender.send(solve(&project, &worker_setup));
            repaint.request_repaint_of(viewport);
        }) {
            Ok(_) => State::Solving(receiver),
            Err(error) => State::Failed(error.to_string()),
        };
        self.job = Some(Job { sheet, revision, setup, state });
        self.overlay = None;
    }

    /// A receiver remains owned by the view even when Simulation is hidden.
    fn solving(&self) -> bool {
        self.job.as_ref().is_some_and(|job| matches!(job.state, State::Solving(_)))
    }

    /// Consume the worker's terminal result or report a disconnected worker.
    fn poll_job(&mut self) {
        if let Some(job) = &mut self.job
            && let State::Solving(receiver) = &job.state
        {
            match receiver.try_recv() {
                Ok(Ok(run)) => {
                    job.state = State::Ready(Box::new(Replay {
                        cursor: run.data.axis.first().copied().unwrap_or_default(),
                        run,
                        playing: job.setup.mode != Mode::Transient,
                        phase: 0.0,
                        marker_phases: BTreeMap::new(),
                        chart: None,
                    }))
                }
                Ok(Err(error)) => job.state = State::Failed(error),
                Err(mpsc::TryRecvError::Disconnected) => job.state = State::Failed("The analysis stopped unexpectedly.".into()),
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    /// Adopt file and solver results before painting and starting work for changed settings.
    fn controls(&mut self, ui: &mut Ui, area: Rect, project: Arc<Project>, view: ViewId, revision: u64) -> Rect {
        self.numeric_dragging = false;
        self.poll_setup_file(&project);
        let sources: Vec<_> = model::named_sources(&project).into_iter().filter(|source| source.enabled).collect();
        self.poll_job();
        let current = self.job.as_ref().is_some_and(|job| job.matches(project.as_ref(), revision, &self.setup));
        if !current {
            self.overlay = None;
        }

        let dock = if self.dock_open {
            let (rect, toggle, close) = workspace::named_floating_card_width(
                ui,
                egui::Id::unique(("simulation-card", view)),
                "Simulation",
                area,
                self.dock_collapsed,
                false,
                (area.width() * 0.4).min(270.0),
                "circuit-flow:simulation-card",
                |ui| {
                    pcbcraft_chrome::properties::label_column(ui, 116.0, |ui| {
                        pcbcraft_chrome::properties::field(ui, "Playback speed", |ui| {
                            pcbcraft_chrome::settings::named_choice(
                                ui,
                                "Playback speed",
                                &mut self.playback_speed,
                                PLAYBACK_SPEEDS,
                                "circuit-flow:playback-speed",
                            );
                        });
                        ui.add_space(Tokens::get().space_8);
                        panel_section(ui, "Analysis", |ui| self.setup_controls(ui, &project, &sources));
                        if sources.is_empty() || sources.iter().any(|source| !source.can_edit_on_schematic) {
                            panel_section(ui, "Sources", |ui| self.sources_panel(ui, &sources));
                        }
                        if let Some((draft, error)) = &self.rejected_setup
                            && self.setup == draft.setup
                            && self.probes == draft.probes
                            && self.playback_speed == draft.playback_speed
                        {
                            ui.label(error);
                        }
                        panel_section(ui, "Results", |ui| match self.job.as_mut() {
                            Some(Job { state: State::Ready(replay), setup, .. }) if current && self.setup == *setup => {
                                replay.controls(ui, self.setup.mode)
                            }
                            Some(Job { state: State::Failed(error), setup, .. }) if current && self.setup == *setup => {
                                ui.label(error.as_str());
                            }
                            _ => {
                                ui.spinner();
                                ui.label("Solving");
                            }
                        });
                        panel_section(ui, "Probes", |ui| self.probe_controls(ui));
                        ui.add_space(Tokens::get().space_8);
                        ui.separator();
                        self.setup_files(ui, &project);
                    });
                },
            );
            if close {
                self.dock_open = false;
            }
            if toggle {
                self.dock_collapsed = !self.dock_collapsed;
            }
            rect
        } else {
            Rect::NOTHING
        };

        if !self.solving() && self.job.as_ref().is_none_or(|job| !job.matches(&project, revision, &self.setup)) {
            self.start(ui.ctx(), project.clone(), revision);
        }

        if let Some(job) = self.job.as_mut().filter(|job| job.matches(project.as_ref(), revision, &self.setup))
            && let State::Ready(replay) = &mut job.state
        {
            self.overlay = Some(replay.advance(ui, job.setup.mode, self.playback_speed, revision, &project, &self.probes));
        }
        if self.graph == Some(GraphPlacement::Detached) {
            let viewport = egui::ViewportId::from_hash_of(("pcbcraft-waveforms", view));
            let builder =
                egui::ViewportBuilder::default().with_title("PCBcraft Waveforms").with_inner_size([740.0, 520.0]).with_min_inner_size([360.0, 200.0]);
            ui.ctx().show_viewport_immediate(viewport, builder, |ui, class| {
                if ui.input(|input| input.viewport().close_requested()) {
                    self.graph = None;
                } else if class == egui::ViewportClass::EmbeddedWindow {
                    egui::Window::new("Waveforms").show(ui.ctx(), |ui| {
                        if controls::named_button(ui, true, "Close", "circuit-flow:close-waveforms").clicked() {
                            self.graph = None;
                        }
                        egui::ScrollArea::vertical().show(ui, |ui| self.graph_contents(ui, &project, revision));
                    });
                } else {
                    egui::CentralPanel::default().show(ui, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| self.graph_contents(ui, &project, revision));
                    });
                }
            });
        }
        dock
    }

    fn graph_contents(&mut self, ui: &mut Ui, project: &Project, revision: u64) {
        match self.job.as_mut().filter(|job| job.matches(project, revision, &self.setup)) {
            Some(Job { state: State::Ready(replay), setup, .. }) => {
                chart::show(ui, replay, setup.mode, project, &self.probes, &mut self.plot_probe, &mut self.spectrum);
            }
            Some(Job { state: State::Failed(error), .. }) => {
                ui.label(error.as_str());
            }
            _ => {
                ui.label("Waiting for analysis.");
            }
        }
    }

    /// Apply an import only when its project and sheet still match the visible view.
    fn poll_setup_file(&mut self, project: &Project) {
        let Some(file) = &self.file else { return };
        let result = match file.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("The setup file operation stopped.".into()),
        };
        self.file = None;
        match result {
            Ok(setup_file::Outcome::Imported(file)) if file.project != project.id().to_string() => {
                self.file_notice = Some("This setup belongs to another project.".into());
            }
            Ok(setup_file::Outcome::Imported(file)) if file.sheet.is_some_and(|sheet| sheet != project.sheet_target()) => {
                self.file_notice = Some("This setup belongs to another schematic sheet.".into());
            }
            Ok(setup_file::Outcome::Imported(mut file)) => {
                let count = file.probes.len();
                file.probes.retain(|probe| probe.on_sheet(project));
                self.setup = file.setup;
                self.cancel_probe_placement();
                self.probe_drag = None;
                self.overlay = None;
                self.probes = file.probes;
                self.plot_probe = 0;
                let skipped = count - self.probes.len();
                self.file_notice = Some(if skipped == 0 {
                    "Simulation setup loaded.".into()
                } else {
                    format!("Simulation setup loaded. {skipped} probe(s) could not be restored on this sheet.")
                });
            }
            Ok(setup_file::Outcome::ExportedWithWarning(warning)) => self.file_notice = Some(warning),
            Ok(setup_file::Outcome::Exported) => self.file_notice = Some("Simulation setup saved.".into()),
            Ok(setup_file::Outcome::Cancelled) => {}
            Err(error) => self.file_notice = Some(error),
        }
    }

    /// Stand in for the native chooser while retaining the real request and result slot.
    #[cfg(test)]
    pub(super) fn hold_setup_picker(&mut self, ctx: &egui::Context, project: &Project, save: bool) -> impl FnOnce() + use<> {
        let saved = save.then(|| setup_file::Saved::capture(project, self.setup.clone(), &self.probes));
        let picker = setup_file::Picker::new(ctx, saved);
        let (sender, receiver) = mpsc::channel();
        self.file = Some(receiver);
        move || {
            let outcome = if save { setup_file::Outcome::Exported } else { setup_file::Outcome::Cancelled };
            assert!(sender.send(Ok(outcome)).is_ok());
            drop(picker);
        }
    }

    fn setup_files(&mut self, ui: &mut Ui, project: &Project) {
        ui.horizontal_wrapped(|ui| {
            let ready = self.file.is_none();
            let open = controls::named_button(ui, ready, "Open setup", "circuit-flow:open-setup").clicked();
            let save = controls::named_button(ui, ready, "Save setup", "circuit-flow:save-setup").clicked();
            if open || save {
                let saved = save.then(|| setup_file::Saved::capture(project, self.setup.clone(), &self.probes));
                self.file_notice = None;
                match setup_file::pick(ui.ctx(), saved) {
                    Ok(receiver) => self.file = Some(receiver),
                    Err(error) => self.file_notice = Some(error),
                }
            }
        });
        if let Some(notice) = &self.file_notice {
            ui.label(notice);
        }
    }

    /// Update GUI settings directly and apply a typed directive only after validation.
    /// Keep rejected directive text editable alongside its error.
    fn setup_controls(&mut self, ui: &mut Ui, project: &Project, sources: &[NamedSource]) {
        pcbcraft_chrome::properties::field(ui, "Type", |ui| {
            pcbcraft_chrome::settings::named_choice(ui, "Analysis", &mut self.setup.mode, ANALYSES, "circuit-flow:analysis");
        });
        pcbcraft_chrome::settings::checkbox(
            ui,
            "Use schematic directives",
            "Use the selected analysis directive from schematic text",
            &mut self.setup.sheet_directives,
        );
        if !self.setup.sheet_directives {
            let setup = &mut self.setup;
            match setup.mode {
                Mode::Dc => {}
                Mode::DcSweep => {
                    choose_source(ui, "Sweep source", "circuit-flow:sweep-source", sources, &mut setup.sweep_source);
                    let unit = setup.sweep_source(sources).map_or("V", |source| source_unit(source.kind));
                    self.numeric_dragging |= numeric(ui, &format!("Start ({unit})"), &mut setup.dc_start, 0.1).dragged();
                    self.numeric_dragging |= numeric(ui, &format!("Stop ({unit})"), &mut setup.dc_stop, 0.1).dragged();
                    self.numeric_dragging |= numeric(ui, &format!("Step ({unit})"), &mut setup.dc_step, 0.01).dragged();
                }
                Mode::Ac => {
                    pcbcraft_chrome::properties::field(ui, "Spacing", |ui| {
                        pcbcraft_chrome::settings::choice(
                            ui,
                            "Spacing",
                            &mut setup.ac_scale,
                            &[(Scale::Decade, "Decade"), (Scale::Octave, "Octave"), (Scale::Linear, "Linear")],
                        );
                    });
                    self.numeric_dragging |= numeric(ui, "Start (Hz)", &mut setup.ac_start, 1.0).dragged();
                    self.numeric_dragging |= numeric(ui, "Stop (Hz)", &mut setup.ac_stop, 100.0).dragged();
                    let points = match setup.ac_scale {
                        Scale::Linear => "Points",
                        Scale::Decade => "Points / decade",
                        Scale::Octave => "Points / octave",
                    };
                    self.numeric_dragging |= pcbcraft_chrome::properties::labelled_field(ui, points, |ui| {
                        ui.add_sized([ui.available_width(), Tokens::get().control_height], egui::DragValue::new(&mut setup.ac_points).range(1..=4096))
                    })
                    .dragged();
                }
                Mode::Transient => {
                    self.numeric_dragging |= numeric(ui, "Start (ms)", &mut setup.start_ms, 0.1).dragged();
                    self.numeric_dragging |= numeric(ui, "Stop (ms)", &mut setup.stop_ms, 0.1).dragged();
                    self.numeric_dragging |= numeric(ui, "Output step (µs)", &mut setup.print_us, 0.25).dragged();
                    self.numeric_dragging |= numeric(ui, "Max step (µs)", &mut setup.step_us, 0.25).dragged();
                }
            }
        }
        let directive = self.setup.resolve_directive(project, sources).and_then(|(directive, id)| {
            let source = id.and_then(|id| sources.iter().find(|source| source.id == id));
            if self.setup.mode == Mode::DcSweep && source.is_none() {
                return Err("Choose a source for the DC sweep.".into());
            }
            directive.validate()?;
            Ok(directive.line(source.map_or("", |source| source.reference.as_str())))
        });
        controls::named_collapsing(ui, "spice-directive", "SPICE directive", false, None, "circuit-flow:spice-directive".into(), |ui| {
            match &directive {
                Ok(line) => {
                    ui.monospace(line);
                }
                Err(error) => {
                    ui.label(error);
                }
            }
            let response = ui.add(
                pcbcraft_chrome::properties::input(&mut self.spice_directive)
                    .hint_text(".tran 5u 4m")
                    .char_limit(512)
                    .desired_width(ui.available_width()),
            );
            automation::publish(ui, &response, "circuit-flow:directive-text");
            ui.horizontal_wrapped(|ui| {
                if controls::named_button(ui, !self.spice_directive.is_empty(), "Apply directive", "circuit-flow:apply-directive").clicked() {
                    match Setup::parse_directive(&self.spice_directive, sources)
                        .and_then(|(directive, source)| self.setup.apply_directive(directive, source))
                    {
                        Ok(()) => {
                            self.setup.sheet_directives = false;
                            self.spice_directive.clear();
                            self.spice_notice = None;
                        }
                        Err(error) => self.spice_notice = Some(error),
                    }
                }
                if controls::named_button(ui, directive.is_ok(), "Copy directive", "circuit-flow:copy-directive").clicked()
                    && let Ok(line) = &directive
                {
                    ui.ctx().copy_text(line.clone());
                }
            });
        });

        if let Some(error) = &self.spice_notice {
            ui.label(error);
        }
    }

    /// Edit the selected source while retaining settings for the other sources.
    fn sources_panel(&mut self, ui: &mut Ui, sources: &[NamedSource]) {
        if sources.is_empty() {
            ui.label("Place a simulation source.");
            return;
        }
        if self.source_selected.as_deref().is_some_and(|id| !sources.iter().any(|source| source.id == id)) {
            self.source_selected = None;
            self.spice_source.clear();
        }
        if sources.len() > 1 && choose_source(ui, "Source", "circuit-flow:source-select", sources, &mut self.source_selected) {
            self.spice_source.clear();
            self.spice_notice = None;
        }
        let selected = self.source_selected.as_deref().and_then(|id| sources.iter().find(|source| source.id == id)).unwrap_or(&sources[0]);
        if selected.can_edit_on_schematic {
            ui.label(format!("Edit {} in schematic Properties.", selected.reference));
            return;
        }
        ui.push_id(&selected.id, |ui| {
            controls::named_collapsing_unindented(
                ui,
                "spice-source",
                &selected.reference,
                sources.len() > 1,
                None,
                "circuit-flow:spice-source".into(),
                |ui| self.source_controls(ui, selected),
            );
        });
    }

    /// Retain the source controls for legacy symbols without an authored binding.
    fn source_controls(&mut self, ui: &mut Ui, selected: &NamedSource) {
        let fallback = self.setup.source_fallback(selected);
        let mut source = fallback;
        self.numeric_dragging |= source_fields(ui, &mut source, selected.kind, self.setup.mode == Mode::Transient, "circuit-flow");
        source_spice_fields(ui, &mut source, selected.kind, &mut self.spice_source, &mut self.spice_notice, "circuit-flow");
        if source != fallback {
            self.setup.sources.insert(selected.id.clone(), source);
        }
    }

    /// Arm the chosen placement tool or clear the existing probes and chart selection.
    fn probe_controls(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if controls::named_button(ui, true, "Voltage", "circuit-flow:probe-voltage").clicked() {
                self.probe_tool = Some(Tool::Voltage);
            }
            if controls::named_button(ui, true, "Differential", "circuit-flow:probe-differential").clicked() {
                self.probe_tool = Some(Tool::Differential(None));
            }
            if controls::named_button(ui, true, "Current", "circuit-flow:probe-current").clicked() {
                self.probe_tool = Some(Tool::Current);
            }
        });
        let expression_input = ui.add(
            pcbcraft_chrome::properties::input(&mut self.expression)
                .hint_text("V(R1.2) - V(R1.1)")
                .char_limit(expression::MAX_EXPRESSION_BYTES)
                .desired_width(ui.available_width()),
        );
        automation::publish(ui, &expression_input, "circuit-flow:probe-text");
        if controls::named_button(ui, !self.expression.trim().is_empty(), "Add expression", "circuit-flow:probe-expression").clicked() {
            self.probe_tool = Some(Tool::Expression(self.expression.trim().into()));
        }
        if let Some(tool) = &self.probe_tool {
            ui.label(tool.prompt());
        }
        if controls::named_button(ui, !self.probes.is_empty(), "Clear probes", "circuit-flow:clear-probes").clicked() {
            self.probes.clear();
            self.plot_probe = 0;
            self.probe_drag = None;
            if let Some(State::Ready(replay)) = self.job.as_mut().map(|job| &mut job.state) {
                replay.chart = None;
            }
        }
    }

    fn add_probe(&mut self, probe: Probe) {
        if !self.probes.contains(&probe) {
            self.probes.push(probe);
        }
    }

    /// Use only results from the current revision for both wire and probe rendering.
    fn overlay_for(&self, revision: u64) -> Option<&Overlay> {
        self.overlay.as_ref().filter(|overlay| overlay.revision == revision)
    }

    pub(super) fn paint(&self, ui: &Ui, project: &Project, camera: &Camera, rect: Rect, revision: u64) {
        if !self.active {
            return;
        }
        let overlay = self.overlay_for(revision);
        if let Some(overlay) = overlay {
            probes::paint_wires(overlay, ui, project, camera, rect);
        }
        self.paint_probes(ui, project, camera, rect, overlay);
    }
}

trait ReadingResult {
    fn name(&self, run: &Run, project: Option<&Project>) -> String;
    fn value(&self, run: &Run, project: Option<&Project>, sample: usize) -> Result<Complex64, String>;
    fn unit(&self) -> &'static str;
    fn scale(&self) -> f64;
}

impl ReadingResult for Reading {
    /// Label a pin current by reference only when that reference identifies the probed part.
    fn name(&self, run: &Run, project: Option<&Project>) -> String {
        match self {
            Self::Voltage(_) | Self::VoltageAt(_) => "Voltage".into(),
            Self::Differential(_, _) => "Differential voltage".into(),
            Self::WireCurrent(id) => {
                if run.wires.get(id).is_some_and(model::WireResult::is_estimated) { "Estimated wire current" } else { "Wire current" }.into()
            }
            Self::Current(id) => {
                let component = project.and_then(|project| project.symbol(id).and_then(|symbol| project.component(symbol)));
                component.map_or_else(
                    || "Branch current".into(),
                    |component| {
                        let reference = component.reference();
                        if let Some(binding) = component.definition.simulation.as_ref().filter(|binding| binding.terminals.len() > 2) {
                            format!("I({reference}.{})", binding.terminals[0])
                        } else {
                            format!("I({reference})")
                        }
                    },
                )
            }
            Self::PinCurrent(pin) => project
                .and_then(|project| {
                    let pin = pin.logical(project)?;
                    let (reference, _) = run.components.iter().find(|(_, component)| component.as_ref() == Some(&pin.part))?;
                    Some(format!("I({reference}.{})", pin.terminal))
                })
                .unwrap_or_else(|| "Pin current".into()),
            Self::Expression(text) => text.clone(),
        }
    }

    fn value(&self, run: &Run, project: Option<&Project>, sample: usize) -> Result<Complex64, String> {
        match self {
            Self::Voltage(wire) => run.wires.get(wire).and_then(|wire| run.net_voltage(wire.net, sample)).ok_or("Voltage unavailable".into()),
            Self::VoltageAt(point) => voltage_at(run, project, point, sample),
            Self::Differential(positive, negative) => Ok(voltage_at(run, project, positive, sample)? - voltage_at(run, project, negative, sample)?),
            Self::WireCurrent(id) => {
                run.wires.get(id).and_then(|wire| run.probe_wire_current(wire, sample)).ok_or("Current is undetermined for this ideal wire.".into())
            }
            Self::Current(symbol) => project
                .and_then(|project| project.symbol(symbol))
                .and_then(|symbol| run.component_current(&symbol.component_id(), sample))
                .ok_or("Current unavailable".into()),
            Self::PinCurrent(pin) => project
                .and_then(|project| pin.logical(project))
                .and_then(|pin| run.data.terminal_amps.get(&pin)?.get(sample).copied())
                .ok_or("Pin current unavailable".into()),
            Self::Expression(text) => expression::evaluate(text, |signal, name| run.lookup(signal, name, sample)),
        }
    }

    fn unit(&self) -> &'static str {
        match self {
            Self::Voltage(_) | Self::VoltageAt(_) | Self::Differential(_, _) => "V",
            Self::Current(_) | Self::PinCurrent(_) | Self::WireCurrent(_) => "mA",
            Self::Expression(_) => "",
        }
    }

    fn scale(&self) -> f64 {
        if matches!(self, Self::Current(_) | Self::PinCurrent(_) | Self::WireCurrent(_)) { 1_000.0 } else { 1.0 }
    }
}

fn voltage_at(run: &Run, project: Option<&Project>, point: &VoltagePoint, sample: usize) -> Result<Complex64, String> {
    let value = match point {
        VoltagePoint::Wire(point) => run.wires.get(&point.id).and_then(|wire| run.net_voltage(wire.net, sample)),
        VoltagePoint::Pin(pin) => project.and_then(|project| pin.logical(project)).and_then(|pin| run.pin_voltage(&pin, sample)),
    };
    value.ok_or("Voltage unavailable".into())
}

impl Replay {
    fn sample(&self) -> usize {
        self.run.data.axis.partition_point(|value| *value <= self.cursor).saturating_sub(1)
    }

    /// Change playback or select a solved sample without changing the analysis results.
    fn controls(&mut self, ui: &mut Ui, mode: Mode) {
        if mode == Mode::Transient {
            let mut milliseconds = self.cursor * 1e3;
            let start = self.run.data.axis.first().copied().unwrap_or_default();
            let stop = self.run.data.axis.last().copied().unwrap_or_default();
            let slider = pcbcraft_chrome::properties::labelled_field(ui, "Time (ms)", |ui| {
                ui.add_sized(
                    [ui.available_width(), Tokens::get().control_height],
                    egui::DragValue::new(&mut milliseconds).range(start * 1e3..=stop * 1e3).speed(0.01).fixed_decimals(3),
                )
            });
            let slider_changed = slider.changed();
            let slider = ui
                .horizontal(|ui| {
                    ui.spacing_mut().slider_width = ui.available_width();
                    ui.add(egui::Slider::new(&mut milliseconds, start * 1e3..=stop * 1e3).clamping(egui::SliderClamping::Edits).show_value(false))
                })
                .inner;
            slider.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), milliseconds, "Playback time (ms)"));
            automation::publish(ui, &slider, "circuit-flow:time");

            if slider_changed || slider.changed() {
                self.cursor = milliseconds * 1e-3;
                self.playing = false;
            }
            ui.horizontal_wrapped(|ui| {
                let label = if self.playing {
                    "Pause"
                } else if self.cursor >= stop {
                    "Replay"
                } else {
                    "Play"
                };
                if controls::named_button(ui, true, label, "circuit-flow:play").clicked() {
                    if self.cursor >= stop {
                        self.cursor = start;
                        self.phase = 0.0;
                        self.marker_phases.clear();
                    }
                    self.playing = !self.playing;
                }
                if let Some(fall) = self.run.first_fall.filter(|fall| (start..stop).contains(fall))
                    && controls::named_button(ui, true, "Jump to fall", "circuit-flow:reversal").clicked()
                {
                    self.cursor = (fall + (stop - start) * 0.025).min(stop);
                    self.playing = false;
                    self.phase = 0.0;
                    self.marker_phases.clear();
                }
            });
        } else if matches!(mode, Mode::Ac | Mode::DcSweep) {
            let mut sample = self.sample();
            let scale = if mode == Mode::DcSweep && self.run.sweep_current { 1e3 } else { 1.0 };
            let axis = self.run.data.axis[sample] * scale;
            let label = match (mode, self.run.sweep_current) {
                (Mode::Ac, _) => "Frequency (Hz)",
                (_, true) => "Source (mA)",
                _ => "Source (V)",
            };
            pcbcraft_chrome::properties::field(ui, label, |ui| {
                ui.monospace(format!("{axis:.3}"));
            });
            let slider = ui
                .horizontal(|ui| {
                    ui.spacing_mut().slider_width = ui.available_width();
                    ui.add(egui::Slider::new(&mut sample, 0..=self.run.data.axis.len() - 1).show_value(false))
                })
                .inner;
            slider.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), sample as f64, "Analysis sample"));
            automation::publish(ui, &slider, "circuit-flow:sample");
            if slider.changed() {
                self.cursor = self.run.data.axis[sample];
            }
            if mode == Mode::Ac {
                pcbcraft_chrome::properties::field(ui, "Preview phase", |ui| {
                    ui.monospace(format!("{:.0}°", self.phase / AC_PREVIEW_SECONDS * 360.0));
                });
                if controls::named_button(ui, true, if self.playing { "Pause preview" } else { "Resume preview" }, "circuit-flow:ac-preview")
                    .on_hover_text("At 1× playback, one cycle takes three seconds.")
                    .clicked()
                {
                    self.playing = !self.playing;
                }
            } else {
                self.flow_button(ui);
            }
        } else {
            self.flow_button(ui);
        }
    }

    /// Pause or resume current markers without changing the selected DC sample.
    fn flow_button(&mut self, ui: &mut Ui) {
        if controls::named_button(ui, true, if self.playing { "Pause flow" } else { "Resume flow" }, "circuit-flow:dc-flow").clicked() {
            self.playing = !self.playing;
        }
    }

    /// Advance the display clock without changing the solved analysis samples.
    fn advance(&mut self, ui: &Ui, mode: Mode, speed: f64, revision: u64, project: &Project, probes: &[Probe]) -> Overlay {
        let dt = if self.playing { ui.input(|input| input.stable_dt).clamp(0.0, 0.05) } else { 0.0 };
        let playback_dt = f64::from(dt) * speed;
        if self.playing {
            if mode == Mode::Transient
                && let Some(&end) = self.run.data.axis.last()
            {
                let start = self.run.data.axis.first().copied().unwrap_or_default();
                self.cursor = (self.cursor + playback_dt * (end - start) / PLAYBACK_SECONDS).min(end);
                self.playing = self.cursor < end;
            }
            self.phase = (self.phase + playback_dt as f32).rem_euclid(AC_PREVIEW_SECONDS);
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
        let sample = self.sample();
        let rotation = if mode == Mode::Ac {
            Complex64::from_polar(1.0, f64::from(self.phase / AC_PREVIEW_SECONDS) * std::f64::consts::TAU)
        } else {
            Complex64::new(1.0, 0.0)
        };
        let ac_voltage_scale = (mode == Mode::Ac).then(|| {
            self.run
                .data
                .net_volts
                .iter()
                .filter_map(|values| values.as_ref()?.get(sample))
                .map(|voltage| voltage.norm())
                .fold(f64::MIN_POSITIVE, f64::max)
        });
        let wires = self
            .run
            .wires
            .iter()
            .filter_map(|(id, wire)| {
                let voltage = self.run.net_voltage(wire.net, sample)?;
                let current = (self.run.wire_current(wire, sample) * rotation).re;
                let phase = self.marker_phases.entry(id.clone()).or_default();
                // Integrate the signed animation speed so reversal changes direction at the current position.
                *phase = advance_marker_phase(*phase, current, speed, f64::from(dt));
                Some((id.clone(), WireOverlay { voltage: (voltage * rotation).re, current, marker_phase: *phase }))
            })
            .collect();
        let labels = probes
            .iter()
            .map(|probe| {
                let name = probe.reading.name(&self.run, Some(project));
                match probe.reading.value(&self.run, Some(project), sample) {
                    Ok(value) if mode == Mode::Ac => {
                        format!("{name}  {:.3} {}  ∠{:+.1}°", value.norm() * probe.reading.scale(), probe.reading.unit(), value.arg().to_degrees())
                    }
                    Ok(value) => format!("{name}  {:+.3} {}", value.re * probe.reading.scale(), probe.reading.unit()),
                    Err(error) => error,
                }
            })
            .collect();
        Overlay { revision, wires, labels, ac_voltage_scale }
    }
}

impl WireOverlay {
    /// Carry marker spacing through bends and clip the tail at each leg boundary.
    fn paint_current(&self, painter: &egui::Painter, path: &[Pos2], unit_step: f32) {
        let tokens = Tokens::drawing();
        let color = if self.current < 0.0 { tokens.schematic_highlight } else { tokens.canvas_ink };
        let polarity = self.current.signum() as f32;
        let radius = (unit_step * 0.18).clamp(2.5, 6.0);
        let trail = 3.5 * radius;
        let spacing = 10.0 * radius;
        let mut start = self.marker_phase as f32 * spacing;
        for pair in path.windows(2) {
            let delta = pair[1] - pair[0];
            let length = delta.length();
            if length == 0.0 {
                continue;
            }
            let axis = delta / length;
            let clip = painter.clip_rect().expand(radius + trail);
            let near = axis.dot(clip.min - pair[0]);
            let far = axis.dot(clip.max - pair[0]);
            let across = axis.dot(egui::pos2(clip.min.x, clip.max.y) - pair[0]);
            let across_other = axis.dot(egui::pos2(clip.max.x, clip.min.y) - pair[0]);
            let lower = near.min(far).min(across).min(across_other).max(0.0);
            let upper = near.max(far).max(across).max(across_other).min(length);
            let mut distance = lower + (start - lower).rem_euclid(spacing);
            while distance < upper {
                for (offset, width, opacity) in [(1.0, 0.35, 0.28), (0.67, 0.60, 0.52), (0.33, 1.0, 0.78)] {
                    let from = (distance - trail * offset * polarity).clamp(0.0, length);
                    let to = (distance - trail * (offset - 0.34).max(0.0) * polarity).clamp(0.0, length);
                    if from != to {
                        painter
                            .line_segment([pair[0] + axis * from, pair[0] + axis * to], Stroke::new(radius * width, color.gamma_multiply(opacity)));
                    }
                }
                let head = pair[0] + distance * axis;
                painter.circle_filled(head, radius + 1.0, tokens.canvas);
                painter.circle_filled(head, radius, color);
                let next = distance + spacing;
                if next <= distance {
                    break;
                }
                distance = next;
            }
            start -= length;
        }
    }
}

#[cfg(test)]
mod marker_tests {
    use super::*;
    use pcbcraft_engine::Session;
    use serde_json::json;

    /// The normal folder and archive storage paths restore a sheet's authored Simulation setup.
    #[test]
    fn project_save_and_reopen_restore_simulation_settings_and_probes() {
        use pcbcraft_engine::{
            persistence::{encode_documents, encode_packed},
            schematic::Point,
            simulation_setup::Anchor,
        };

        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({})).unwrap();
        app.session.apply(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":app.session.revision()})).unwrap();
        let initial = app.session.snapshot().unwrap();
        let second = initial.sheets().nth(1).unwrap().target;
        let mut flow = Flow { active: true, ..Flow::default() };
        flow.restore_project_setup(&initial);
        flow.setup.stop_ms = 4_000.0;
        flow.setup.step_us = 100.0;
        flow.playback_speed = 0.1;
        let position = Point { x_nm: 2_540_000, y_nm: 5_080_000 };
        flow.probes.push(Probe { anchor: Anchor::Point(position), reading: Reading::Expression("V(COL_A, COL_B)".into()), label_at: Some(position) });
        let expected = flow.edited_configuration(&initial).unwrap();
        app.views.active.simulation = Some(flow);
        app.commit_simulation_setup(&initial);
        let second_setup = Configuration { setup: Setup { mode: Mode::Dc, ..Setup::default() }, ..Configuration::default() };
        app.session
            .apply(SET_SETUP, &serde_json::json!({"sheet":second.id(),"configuration":second_setup,"expected_revision":app.session.revision()}))
            .unwrap();

        let snapshot = app.session.snapshot().unwrap();
        assert_eq!(snapshot.simulation_setup(), Some(&expected));
        let documents = encode_documents(snapshot.clone()).unwrap();
        assert!(documents.contains_key("simulation.json"));
        assert!(!encode_documents(initial).unwrap().contains_key("simulation.json"));
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("board");
        let archive = temp.path().join("board.pc");
        pcbcraft_storage::save(&folder, None, &documents, &mut |_| Ok(())).unwrap();
        std::fs::write(&archive, encode_packed(snapshot).unwrap()).unwrap();
        for path in [folder, archive] {
            let reopened = pcbcraft_storage::open(&path).unwrap();
            assert_eq!(reopened.simulation_setup(), Some(&expected));
            assert_eq!(reopened.for_sheet(second).unwrap().simulation_setup(), Some(&second_setup));
            let mut restored = Flow::default();
            restored.restore_project_setup(&reopened);
            assert_eq!(restored.setup, expected.setup);
            assert_eq!(restored.playback_speed, expected.playback_speed);
            assert_eq!(restored.probes, expected.probes);
            assert!(restored.job.is_none());
            assert!(restored.edited_configuration(&reopened).is_none());
        }
    }

    /// Rejected pulse edits stay visible until a related field is corrected.
    #[test]
    fn rejected_simulation_source_draft_can_be_corrected() {
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({})).unwrap();
        let project = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        let mut flow = Flow { active: true, ..Flow::default() };
        flow.restore_project_setup(&project);
        let source = VoltageSource {
            wave: Wave::Pulse { low: 0.0, high: 5.0, delay: 0.0, rise: 1e-9, fall: 1e-9, width: 0.02, period: 0.01 },
            ..VoltageSource::default()
        };
        flow.setup.sources.insert("legacy-source".into(), source);
        app.views.active.simulation = Some(flow);
        app.commit_simulation_setup(&project);
        assert_eq!(app.session.revision(), revision);
        let flow = app.views.active.simulation.as_mut().unwrap();
        flow.restore_project_setup(&project);
        assert!(flow.rejected_setup.is_some());
        let Wave::Pulse { width, period, .. } = &mut flow.setup.sources.get_mut("legacy-source").unwrap().wave else {
            panic!("rejected draft was lost");
        };
        assert_eq!(*width, 0.02);
        *period = 0.03;
        app.commit_simulation_setup(&project);
        assert_eq!(app.session.revision(), revision + 1);
        assert!(app.views.active.simulation.as_ref().unwrap().rejected_setup.is_none());
    }

    /// Intermediate settings from one numeric drag never enter project history.
    #[test]
    fn simulation_numeric_drag_publishes_once_at_release() {
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({})).unwrap();
        let project = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        let mut flow = Flow { active: true, ..Flow::default() };
        flow.restore_project_setup(&project);
        flow.numeric_dragging = true;
        app.views.active.simulation = Some(flow);
        for stop in [5.0, 6.0, 7.0] {
            app.views.active.simulation.as_mut().unwrap().setup.stop_ms = stop;
            app.commit_simulation_setup(&project);
            assert_eq!(app.session.revision(), revision);
        }
        app.views.active.simulation.as_mut().unwrap().numeric_dragging = false;
        app.commit_simulation_setup(&project);
        assert_eq!(app.session.revision(), revision + 1);
        assert_eq!(app.session.project().unwrap().simulation_setup().unwrap().setup.stop_ms, 7.0);
        app.session.apply("edit.undo", &json!({})).unwrap();
        assert!(app.session.project().unwrap().simulation_setup().is_none());
    }

    /// Converted transient settings must be finite before any setup field changes.
    #[test]
    fn applying_an_overflowing_directive_preserves_the_setup() {
        let mut setup = Setup::default();
        let original = setup.clone();
        let (card, source) = Setup::parse_directive(".tran 1e303 2e303 0 1e303", &[]).unwrap();
        assert!(setup.apply_directive(card, source).is_err());
        assert_eq!(setup, original);
        let (card, source) = Setup::parse_directive(".tran 5u 4m", &[]).unwrap();
        assert!(setup.apply_directive(card, source).is_ok());
    }

    /// Repeated presses and workspace switches retain the single outstanding worker.
    #[test]
    fn circuit_flow_waits_for_an_in_flight_analysis_before_rerunning() {
        let ctx = egui::Context::default();
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let project = session.snapshot().unwrap();
        let (send, receiver) = mpsc::channel();
        let mut flow = Flow {
            active: true,
            job: Some(Job { revision: 1, sheet: project.sheet_target(), setup: Setup::default(), state: State::Solving(receiver) }),
            ..Flow::default()
        };
        flow.setup.mode = Mode::Dc;
        flow.start(&ctx, project.clone(), 2);
        assert!(flow.deactivate());
        flow.start(&ctx, project.clone(), 3);
        assert_eq!(flow.job.as_ref().unwrap().revision, 1);
        send.send(Err("Previous solve ended.".into())).unwrap();
        flow.start(&ctx, project, 3);
        let job = flow.job.unwrap();
        assert_eq!(job.revision, 3);
        assert_eq!(job.setup.mode, Mode::Dc);
    }

    #[test]
    fn doubling_current_doubles_marker_speed_across_runs() {
        let start = 0.25;
        let elapsed = 0.05;
        let at_2_5_ma = advance_marker_phase(start, 0.0025, 1.0, elapsed);
        let at_5_ma = advance_marker_phase(start, 0.005, 1.0, elapsed);
        assert!((at_5_ma - start - 2.0 * (at_2_5_ma - start)).abs() < 1e-12);
        assert_eq!(advance_marker_phase(at_5_ma, -0.005, 1.0, elapsed), start);
        assert_eq!(advance_marker_phase(start, 0.0, 1.0, elapsed), start);
        assert_eq!(advance_marker_phase(start, 0.005, 1.0, 0.0), start);
    }

    #[test]
    fn global_speed_scales_the_current_before_compression() {
        let elapsed = 0.01;
        let at_50_ma = advance_marker_phase(0.0, 0.05, 1.0, elapsed);
        let at_100_ma = advance_marker_phase(0.0, 0.1, 1.0, elapsed);
        assert!(at_100_ma > at_50_ma);
        assert!((advance_marker_phase(0.0, 0.05, 0.05, elapsed) - advance_marker_phase(0.0, 0.0025, 1.0, elapsed)).abs() < 1e-12);
        assert!(advance_marker_phase(0.0, 0.0025, 4.0, elapsed) > advance_marker_phase(0.0, 0.0025, 1.0, elapsed));
    }
}
