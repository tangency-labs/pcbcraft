//! Probe placement and annotation geometry for the Simulation schematic.
use std::collections::BTreeMap;

use egui::{Align2, Color32, Pos2, Rect, Stroke, Ui};
use pcbcraft_chrome::{Tokens, automation};
use pcbcraft_engine::{
    Project,
    netlist::TerminalRef,
    schematic::Point,
    selection::Selection,
    simulation_setup::{Anchor, Pin, Probe, VoltagePoint, WirePoint},
};

use crate::canvas_camera::Camera;

use super::{Flow, Overlay, Reading};

/// Resolve a persisted pin identity in the currently visible schematic.
pub(super) trait PinView {
    /// Hit-test a terminal using schematic selection rules. Return no pin when the pointer
    /// misses or the visible sheet does not contain the terminal's symbol.
    fn at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, selected: &Selection) -> Option<Self>
    where
        Self: Sized;
    /// Resolve the component terminal for analysis, if this symbol and pin exist on the visible sheet.
    fn logical(&self, project: &Project) -> Option<TerminalRef>;
    /// Return the pin's screen position if the visible sheet can resolve its schematic position.
    fn position(&self, project: &Project, camera: &Camera, rect: Rect) -> Option<Pos2>;
}

impl PinView for Pin {
    fn at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, selected: &Selection) -> Option<Self> {
        let terminal = crate::no_connect::pin_at(project, camera, rect, pointer, selected)?;
        Some(Self { symbol: project.terminal_symbol(terminal)?.id(), number: terminal.number().into() })
    }

    /// Resolve the stable pin on the visible schematic sheet.
    fn logical(&self, project: &Project) -> Option<TerminalRef> {
        let symbol = project.symbol(&self.symbol)?;
        symbol.terminals().iter().find(|terminal| terminal.number() == self.number)?;
        Some(TerminalRef { part: symbol.component_id(), terminal: self.number.clone() })
    }

    fn position(&self, project: &Project, camera: &Camera, rect: Rect) -> Option<Pos2> {
        let terminal = project.symbol(&self.symbol)?.terminals().into_iter().find(|terminal| terminal.number() == self.number)?;
        Some(camera.screen(project.terminal_position(terminal)?, rect))
    }
}

pub(super) trait VoltagePointView {
    fn caption(&self, project: &Project) -> String;
    fn anchor(&self) -> Anchor;
}

impl VoltagePointView for VoltagePoint {
    /// Name the pin or wire that a waveform reads.
    fn caption(&self, project: &Project) -> String {
        match self {
            Self::Pin(pin) => project
                .symbol(&pin.symbol)
                .and_then(|symbol| project.component(symbol))
                .map_or_else(|| format!("{}·{}", pin.symbol, pin.number), |part| format!("{}.{}", part.reference(), pin.number)),
            Self::Wire(wire) => wire.id.clone(),
        }
    }

    fn anchor(&self) -> Anchor {
        match self {
            Self::Pin(pin) => Anchor::Pin(pin.clone()),
            Self::Wire(wire) => Anchor::WirePoint(wire.clone()),
        }
    }
}

trait AnchorView {
    fn position(&self, project: &Project, camera: &Camera, rect: Rect) -> Option<Pos2>;
}

impl AnchorView for Anchor {
    fn position(&self, project: &Project, camera: &Camera, rect: Rect) -> Option<Pos2> {
        match self {
            Self::Symbol(id) => project.symbol(id).map(|symbol| camera.screen(symbol.position, rect)),
            Self::Pin(pin) => pin.position(project, camera, rect),
            Self::Point(at) => Some(camera.screen(*at, rect)),
            Self::Wire(id) | Self::WirePoint(WirePoint { id, .. }) => {
                let wire = project.wires().iter().find(|wire| wire.id() == *id)?;
                let path = project.wire_path(wire);
                if let Self::WirePoint(picked) = self {
                    let cursor = camera.screen(picked.at, rect);
                    nearest_on_path(&path, camera, rect, cursor).map(|(_, at)| at)
                } else {
                    path.windows(2)
                        .max_by_key(|pair| pair[0].x_nm.abs_diff(pair[1].x_nm) + pair[0].y_nm.abs_diff(pair[1].y_nm))
                        .map(|pair| camera.screen(pair[0], rect).lerp(camera.screen(pair[1], rect), 0.5))
                }
            }
        }
    }
}

pub(super) trait ProbeView {
    fn on_sheet(&self, project: &Project) -> bool;
}

impl ProbeView for Probe {
    /// Verify that legacy setup targets still exist in the current sheet projection.
    fn on_sheet(&self, project: &Project) -> bool {
        let wire = |id: &str| project.wires().iter().any(|wire| wire.id() == id);
        let point = |target: &VoltagePoint| match target {
            VoltagePoint::Pin(pin) => pin.logical(project).is_some(),
            VoltagePoint::Wire(target) => wire(&target.id),
        };
        let anchor_exists = match &self.anchor {
            Anchor::Wire(id) | Anchor::WirePoint(WirePoint { id, .. }) => wire(id),
            Anchor::Pin(pin) => pin.logical(project).is_some(),
            Anchor::Symbol(id) => project.symbol(id).is_some(),
            Anchor::Point(_) => true,
        };
        anchor_exists
            && match &self.reading {
                Reading::Voltage(id) | Reading::WireCurrent(id) => wire(id),
                Reading::VoltageAt(target) => point(target),
                Reading::Differential(positive, negative) => point(positive) && point(negative),
                Reading::Current(id) => project.symbol(id).is_some(),
                Reading::PinCurrent(pin) => pin.logical(project).is_some(),
                Reading::Expression(_) => true,
            }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Tool {
    Voltage,
    Current,
    Differential(Option<VoltagePoint>),
    Expression(String),
    Label(Probe),
}

impl Tool {
    pub fn prompt(&self) -> &'static str {
        match self {
            Self::Voltage => "Pick a pin or wire.",
            Self::Current => "Pick a pin, component, or wire.",
            Self::Differential(None) => "Pick the positive pin or wire.",
            Self::Differential(Some(_)) => "Pick the negative pin or wire.",
            Self::Expression(_) | Self::Label(_) => "Click to place the readout.",
        }
    }
}

#[derive(Debug)]
pub(super) struct Drag {
    probe: usize,
    grab: egui::Vec2,
    start: Pos2,
}

fn nearest_on_path(path: &[Point], camera: &Camera, rect: Rect, pointer: Pos2) -> Option<(f32, Pos2)> {
    path.windows(2)
        .map(|pair| {
            let a = camera.screen(pair[0], rect);
            let b = camera.screen(pair[1], rect);
            let delta = b - a;
            let t = ((pointer - a).dot(delta) / delta.length_sq().max(f32::EPSILON)).clamp(0.0, 1.0);
            let at = a + t * delta;
            (at.distance_sq(pointer), at)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

fn wire_at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2) -> Option<WirePoint> {
    // Skip ambiguous intersections as the ordinary editor does for connectivity.
    let mut hits = project
        .wires()
        .iter()
        .filter_map(|wire| {
            let (distance, at) = nearest_on_path(&project.wire_path(wire), camera, rect, pointer)?;
            (distance <= 7.0_f32.powi(2)).then(|| (distance, WirePoint { id: wire.id(), at: camera.unsnapped(at, rect) }))
        })
        .collect::<Vec<_>>();
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (distance, wire) = hits.first()?;
    if hits.get(1).is_some_and(|(other, _)| (other - distance).abs() < 0.5) {
        return None;
    }
    Some(wire.clone())
}

impl Flow {
    /// Release the probe placement gesture before another editor tool takes control.
    pub(crate) fn cancel_probe_placement(&mut self) {
        self.probe_tool = None;
        self.probe_hover = None;
        self.probe_pressed = false;
    }

    /// Let the active probe consume Escape ahead of the schematic's shortcuts.
    pub(crate) fn probe_escape(&mut self, ctx: &egui::Context) -> bool {
        if !self.active || self.probe_tool.is_none() || !ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            return false;
        }
        self.cancel_probe_placement();
        true
    }
    fn target_at(&self, ui: &Ui, project: &Project, selected: &Selection, camera: &Camera, rect: Rect, pointer: Pos2) -> Option<Anchor> {
        match self.probe_tool.as_ref()? {
            Tool::Voltage | Tool::Differential(_) => Pin::at(project, camera, rect, pointer, selected)
                .map(Anchor::Pin)
                .or_else(|| wire_at(project, camera, rect, pointer).map(Anchor::WirePoint)),
            Tool::Current => Pin::at(project, camera, rect, pointer, selected)
                .map(Anchor::Pin)
                .or_else(|| crate::schematic_canvas::symbol_at(project, camera, rect, pointer).map(|(symbol, _)| Anchor::Symbol(symbol.id())))
                .or_else(|| wire_at(project, camera, rect, pointer).map(Anchor::WirePoint)),
            Tool::Expression(_) | Tool::Label(_) => Some(Anchor::Point(camera.unsnapped(pointer, rect))),
        }
        .inspect(|_| ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair))
    }

    /// Capture probe gestures only when the focused schematic grants input.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn probe_input(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        selected: &Selection,
        camera: &Camera,
        rect: Rect,
        revision: u64,
        enabled: bool,
    ) -> bool {
        if !enabled {
            self.probe_drag = None;
            self.probe_pressed = false;
            return false;
        }
        let primary = egui::PointerButton::Primary;
        let (pointer, pressed, released, clicked, down) = ui.input(|input| {
            let pointer = &input.pointer;
            (
                pointer.interact_pos(),
                pointer.button_pressed(primary),
                pointer.button_released(primary),
                pointer.button_clicked(primary),
                pointer.primary_down(),
            )
        });
        let over_canvas = pointer.filter(|at| rect.contains(*at) && ui.rect_contains_pointer(rect));
        if self.probe_tool.is_some() {
            if self.probe_escape(ui.ctx()) {
                return true;
            }
            // The schematic response owns the canvas even while its editing tools are gated.
            // Read the same pointer gesture instead of registering a competing full-canvas widget.
            if pressed {
                self.probe_pressed = over_canvas.is_some();
            }
            let target = over_canvas.and_then(|at| self.target_at(ui, project, selected, camera, rect, at));
            self.probe_hover = target.as_ref().and_then(|anchor| anchor.position(project, camera, rect));
            if released
                && std::mem::take(&mut self.probe_pressed)
                && clicked
                && let Some(target) = target
            {
                self.place_probe(target);
                ui.ctx().request_repaint();
            }
            return true;
        }

        self.probe_hover = None;
        let labels = self.probe_labels(ui, project, camera, rect, self.overlay_for(revision));
        let mut capture = self.probe_drag.is_some();
        for label in labels.iter().rev() {
            let bounds = label.bounds.intersect(rect);
            if !bounds.is_positive() {
                continue;
            }
            automation::region(ui, format!("circuit-flow:label:{}", label.index), bounds, true);
            if let Some(pointer) = over_canvas.filter(|at| bounds.contains(*at)) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                capture = true;
                if pressed && self.probe_drag.is_none() {
                    self.probe_drag = Some(Drag { probe: label.index, grab: label.at - pointer, start: pointer });
                }
            }
        }
        if let Some(drag) = &self.probe_drag {
            if let Some(pointer) = pointer.filter(|point| point.distance(drag.start) > 2.0)
                && let Some(probe) = self.probes.get_mut(drag.probe)
            {
                let at = (pointer + drag.grab).clamp(rect.min, rect.max);
                probe.label_at = Some(camera.unsnapped(at, rect));
            }
            if released || !down {
                self.probe_drag = None;
            }
        }
        capture
    }

    /// Advance the armed probe gesture for a valid target or stop it if the target is incompatible.
    fn place_probe(&mut self, target: Anchor) {
        let Some(tool) = self.probe_tool.take() else { return };
        let next = match tool {
            Tool::Label(mut probe) => {
                if let Anchor::Point(at) = target {
                    probe.label_at = Some(at);
                    self.add_probe(probe);
                }
                None
            }
            Tool::Expression(text) => {
                self.add_probe(Probe { anchor: target, reading: Reading::Expression(text), label_at: None });
                self.expression.clear();
                None
            }
            Tool::Current => {
                let reading = match &target {
                    Anchor::Symbol(id) => Reading::Current(id.clone()),
                    Anchor::Pin(pin) => Reading::PinCurrent(pin.clone()),
                    Anchor::WirePoint(wire) => Reading::WireCurrent(wire.id.clone()),
                    _ => return,
                };
                Some(Tool::Label(Probe { anchor: target, reading, label_at: None }))
            }
            Tool::Voltage | Tool::Differential(_) => {
                let point = match target {
                    Anchor::Pin(pin) => VoltagePoint::Pin(pin),
                    Anchor::WirePoint(wire) => VoltagePoint::Wire(wire),
                    _ => return,
                };
                match tool {
                    Tool::Voltage => Some(Tool::Label(Probe { anchor: point.anchor(), reading: Reading::VoltageAt(point), label_at: None })),
                    Tool::Differential(None) => Some(Tool::Differential(Some(point))),
                    Tool::Differential(Some(positive)) => {
                        Some(Tool::Label(Probe { anchor: positive.anchor(), reading: Reading::Differential(positive, point), label_at: None }))
                    }
                    _ => None,
                }
            }
        };
        self.probe_tool = next;
    }

    /// Lay out resolved probe anchors with an overlay already filtered by the caller.
    /// Use Awaiting analysis if that overlay has no text for a probe.
    fn probe_labels(&self, ui: &Ui, project: &Project, camera: &Camera, rect: Rect, overlay: Option<&Overlay>) -> Vec<Label> {
        let mut rows = BTreeMap::new();
        self.probes
            .iter()
            .enumerate()
            .filter_map(|(index, probe)| {
                let source = probe.anchor.position(project, camera, rect)?;
                let painter = ui.painter();
                let text = overlay.and_then(|overlay| overlay.labels.get(index)).map_or("Awaiting analysis", String::as_str);
                let galley = painter.layout_no_wrap(text.to_owned(), egui::FontId::monospace(12.0), Tokens::drawing().canvas_ink);
                let at = if let Some(at) = probe.label_at {
                    camera.screen(at, rect)
                } else if matches!(probe.anchor, Anchor::Point(_)) {
                    source
                } else {
                    let row = rows.entry((source.x.round() as i32, source.y.round() as i32)).or_insert(0);
                    let at = source + egui::vec2(24.0, -32.0 - 21.0 * *row as f32);
                    *row += 1;
                    at
                };
                let bounds = Rect::from_min_size(at, galley.size()).expand(4.0);
                let negative =
                    if let Reading::Differential(_, negative) = &probe.reading { negative.anchor().position(project, camera, rect) } else { None };
                Some(Label { index, at, source, negative, bounds, galley })
            })
            .collect()
    }

    /// Paint probe anchors using the caller's revision-filtered overlay.
    /// Anchors keep their Awaiting analysis labels while a reading is unavailable.
    pub(super) fn paint_probes(&self, ui: &Ui, project: &Project, camera: &Camera, rect: Rect, overlay: Option<&Overlay>) {
        let tokens = Tokens::drawing();
        let painter = ui.painter_at(rect);
        let stroke = Stroke::new(1.0, tokens.schematic_highlight.gamma_multiply(0.65));
        for label in self.probe_labels(ui, project, camera, rect, overlay) {
            for point in std::iter::once(label.source).chain(label.negative) {
                if !label.bounds.contains(point) {
                    let end = point.clamp(label.bounds.min, label.bounds.max);
                    painter.line_segment([point, end], stroke);
                    painter.circle_filled(point, 2.5, tokens.schematic_highlight);
                }
            }
            if label.negative.is_some() {
                self.polarity_mark(&painter, label.source, "+", tokens.schematic_highlight);
            }
            if let Some(negative) = label.negative {
                self.polarity_mark(&painter, negative, "−", tokens.schematic_highlight);
            }
            painter.rect_filled(label.bounds, 3.0, tokens.canvas);
            painter.galley(label.at, label.galley, tokens.canvas_ink);
        }
        let positive = match &self.probe_tool {
            Some(Tool::Differential(Some(point))) => Some(point),
            Some(Tool::Label(Probe { reading: Reading::Differential(point, _), .. })) => Some(point),
            _ => None,
        };
        if let Some(at) = positive.and_then(|point| point.anchor().position(project, camera, rect)) {
            self.polarity_mark(&painter, at, "+", tokens.schematic_highlight);
        }
        if let Some(at) = self.probe_hover {
            painter.circle_stroke(at, 6.0, stroke);
            if let Some(Tool::Label(probe)) = &self.probe_tool
                && let Some(source) = probe.anchor.position(project, camera, rect)
            {
                painter.line_segment([source, at], stroke);
            }
        }
    }

    fn polarity_mark(&self, painter: &egui::Painter, at: Pos2, sign: &str, color: Color32) {
        let offset = egui::vec2(8.0, -8.0);
        painter.text(at + offset, Align2::LEFT_BOTTOM, sign, egui::FontId::monospace(12.0), color);
    }
}

struct Label {
    index: usize,
    at: Pos2,
    source: Pos2,
    negative: Option<Pos2>,
    bounds: Rect,
    galley: std::sync::Arc<egui::Galley>,
}

pub(super) fn paint_wires(overlay: &Overlay, ui: &Ui, project: &Project, camera: &Camera, rect: Rect) {
    let tokens = Tokens::drawing();
    let painter = ui.painter_at(rect);
    for wire in project.wires() {
        let Some(flow) = overlay.wires.get(&wire.id()) else { continue };
        let path: Vec<Pos2> = project.wire_path(wire).into_iter().map(|point| camera.screen(point, rect)).collect();
        let sign_color =
            if overlay.ac_voltage_scale.is_some() && flow.voltage < 0.0 { tokens.schematic_no_connect } else { tokens.schematic_highlight };
        let scale = overlay.ac_voltage_scale.unwrap_or(5.0);
        let voltage_color = tokens.schematic_wire.lerp_to_gamma(sign_color, (flow.voltage.abs() / scale).clamp(0.0, 1.0) as f32);
        if path.len() >= 2 {
            painter.add(egui::Shape::line(path.clone(), Stroke::new(2.0, voltage_color)));
        }
        if flow.current.abs() >= 1e-7 {
            flow.paint_current(&painter, &path, camera.unit_step());
        }
    }
}
