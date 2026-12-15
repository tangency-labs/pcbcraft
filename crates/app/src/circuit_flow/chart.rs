//! Waveforms and frequency response share the same samples as schematic probes.
use egui::{Align2, Pos2, Rect, Stroke, Ui, vec2};
use pcbcraft_chrome::{Tokens, automation};
use pcbcraft_engine::Project;
use pcbcraft_simulation::spectrum;

use super::{Mode, Probe, Reading, ReadingResult, Replay, VoltagePointView};

#[derive(Debug)]
pub(super) struct Series {
    probe: Reading,
    mode: Mode,
    spectrum: bool,
    data: Result<Vec<Curve>, String>,
}

#[derive(Debug)]
struct Curve {
    title: String,
    points: Vec<(f64, f64)>,
    log_x: bool,
    x_label: &'static str,
}

/// Plot the selected schematic reading and cache its curves until the mode or probe changes.
pub(super) fn show(ui: &mut Ui, replay: &mut Replay, mode: Mode, project: &Project, probes: &[Probe], selected: &mut usize, fft: &mut bool) {
    if probes.is_empty() {
        ui.label("Select a wire or component on the schematic and add a probe.");
        return;
    }
    *selected = (*selected).min(probes.len() - 1);
    let caption = |probe: &Probe| match &probe.reading {
        Reading::Voltage(id) | Reading::WireCurrent(id) => format!("{} · {id}", probe.reading.name(&replay.run, Some(project))),
        Reading::VoltageAt(point) => format!("Voltage · {}", point.caption(project)),
        Reading::Differential(positive, negative) => format!("Voltage · {} − {}", positive.caption(project), negative.caption(project)),
        _ => probe.reading.name(&replay.run, Some(project)),
    };
    ui.horizontal(|ui| {
        let response = egui::ComboBox::from_id_salt("probe")
            .selected_text(caption(&probes[*selected]))
            .show_ui(ui, |ui| {
                for (index, probe) in probes.iter().enumerate() {
                    let name = caption(probe);
                    let response = ui.selectable_value(selected, index, name);
                    automation::publish(ui, &response, format!("circuit-flow:plot-probe:{index}"));
                }
            })
            .response;
        automation::publish(ui, &response, "circuit-flow:plot-probe");
        if mode == Mode::Transient {
            let response = pcbcraft_chrome::settings::checkbox(ui, "FFT", "FFT spectrum", fft);
            automation::publish(ui, &response, "circuit-flow:fft");
        }
    });
    let spectrum = mode == Mode::Transient && *fft;
    let reading = &probes[*selected].reading;
    if replay.chart.as_ref().is_none_or(|series| series.probe != *reading || series.spectrum != spectrum || series.mode != mode) {
        replay.chart = Some(Series { probe: reading.clone(), spectrum, mode, data: curves(reading, replay, mode, spectrum, project) });
    }
    let Some(series) = &replay.chart else { return };
    match &series.data {
        Ok(curves) => {
            let height = (ui.available_height() / curves.len().max(1) as f32).clamp(112.0, 320.0);
            let scale = sweep_scale(mode, &replay.run);
            for curve in curves {
                if let Some(cursor) = curve.paint(ui, height, if spectrum { None } else { Some(replay.cursor * scale) }) {
                    replay.cursor = cursor / scale;
                    if mode == Mode::Transient {
                        replay.playing = false;
                    }
                }
            }
        }
        Err(error) => {
            ui.label(error);
        }
    }
}

fn curves(reading: &Reading, replay: &Replay, mode: Mode, fft: bool, project: &Project) -> Result<Vec<Curve>, String> {
    let axis = &replay.run.data.axis;
    let values: Vec<_> = (0..axis.len()).map(|sample| reading.value(&replay.run, Some(project), sample)).collect();
    if values.iter().all(Result::is_err) {
        return Err(values.into_iter().find_map(Result::err).unwrap_or_else(|| "No probe samples.".into()));
    }
    if fft {
        let time_values = values
            .iter()
            .map(|value| value.as_ref().map(|value| value.re * reading.scale()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("FFT needs a value at every sample. {error}"))?;
        let start = axis.first().copied().ok_or("No transient samples.")?;
        let stop = axis.last().copied().ok_or("No transient samples.")?;
        let points = spectrum::hann(axis, &time_values, start, stop, 1024)?;
        return Ok(vec![Curve {
            title: format!("FFT peak amplitude  {}  ·  Hann, 1024 points", reading.unit()),
            points,
            log_x: false,
            x_label: "Frequency (Hz)",
        }]);
    }
    if mode == Mode::Ac {
        let magnitude = axis
            .iter()
            .copied()
            .zip(values.iter().map(|value| value.as_ref().map_or(f64::NAN, |value| 20.0 * value.norm().max(1e-15).log10())))
            .collect();
        let phase = axis.iter().copied().zip(values.iter().map(|value| value.as_ref().map_or(f64::NAN, |value| value.arg().to_degrees()))).collect();
        return Ok(vec![
            Curve { title: "Magnitude (dB re 1)".into(), points: magnitude, log_x: replay.run.log_frequency, x_label: "Frequency (Hz)" },
            Curve { title: "Phase (°)".into(), points: phase, log_x: replay.run.log_frequency, x_label: "Frequency (Hz)" },
        ]);
    }
    let x_label = match mode {
        Mode::Transient => "Time (ms)",
        Mode::DcSweep if replay.run.sweep_current => "Source current (mA)",
        Mode::DcSweep => "Source voltage (V)",
        _ => "Operating point",
    };
    let scale = sweep_scale(mode, &replay.run);
    let points =
        axis.iter().map(|x| x * scale).zip(values.iter().map(|value| value.as_ref().map_or(f64::NAN, |value| value.re * reading.scale()))).collect();
    Ok(vec![Curve { title: format!("{} {}", reading.name(&replay.run, Some(project)), reading.unit()), points, log_x: false, x_label }])
}

/// Show current sweeps in mA and convert plot clicks back to the solver's SI axis.
fn sweep_scale(mode: Mode, run: &super::Run) -> f64 {
    if mode == Mode::DcSweep && run.sweep_current { 1e3 } else { 1.0 }
}

impl Curve {
    /// Paint the sampled curve. Return the selected axis position in the curve's underlying units
    /// when the cursor is enabled and the user clicks or drags inside the plot. Otherwise return None.
    fn paint(&self, ui: &mut Ui, height: f32, cursor: Option<f64>) -> Option<f64> {
        let &(first, _) = self.points.first()?;
        let &(last, _) = self.points.last()?;
        let tokens = Tokens::drawing();
        let (frame, response) = ui.allocate_exact_size(vec2(ui.available_width().max(160.0), height), egui::Sense::click_and_drag());
        let plot = Rect::from_min_max(frame.min + vec2(54.0, 20.0), frame.max - vec2(14.0, 37.0));
        let painter = ui.painter_at(frame);
        painter.rect_filled(plot, 0.0, tokens.canvas);
        let x_value = |value: f64| if self.log_x { value.log10() } else { value };
        let start = x_value(first);
        let end = x_value(last);
        let min = self.points.iter().map(|&(_, y)| y).filter(|y| y.is_finite()).fold(f64::INFINITY, f64::min);
        let max = self.points.iter().map(|&(_, y)| y).filter(|y| y.is_finite()).fold(f64::NEG_INFINITY, f64::max);
        let padding = if min == max { min.abs().max(1.0) * 0.1 } else { (max - min) * 0.08 };
        let y_min = min - padding;
        let y_max = max + padding;
        let x_screen =
            |value| if start == end { plot.center().x } else { plot.left() + ((x_value(value) - start) / (end - start)) as f32 * plot.width() };
        let y_screen = |value| plot.bottom() - ((value - y_min) / (y_max - y_min)) as f32 * plot.height();
        let grid = Stroke::new(1.0, tokens.canvas_ink.gamma_multiply(0.18));
        let text = egui::FontId::monospace(10.0);
        painter.text(frame.left_top() + vec2(3.0, 2.0), Align2::LEFT_TOP, &self.title, text.clone(), tokens.canvas_ink);
        for index in 0..=4 {
            let value = y_min + (y_max - y_min) * f64::from(index) / 4.0;
            let y = y_screen(value);
            painter.hline(plot.x_range(), y, grid);
            painter.text(Pos2::new(plot.left() - 5.0, y), Align2::RIGHT_CENTER, axis_number(value), text.clone(), tokens.canvas_ink);
        }
        let ticks: Vec<_> = if start == end {
            vec![first]
        } else if self.log_x && end - start >= 1.0 {
            (start.ceil() as i32..=end.floor() as i32).map(|decade| 10f64.powi(decade)).collect()
        } else {
            (0..=4)
                .map(|index| {
                    let value = start + (end - start) * f64::from(index) / 4.0;
                    if self.log_x { 10f64.powf(value) } else { value }
                })
                .collect()
        };
        for value in ticks {
            let x = x_screen(value);
            painter.vline(x, plot.y_range(), grid);
            let shown = if self.x_label == "Time (ms)" { value * 1000.0 } else { value };
            painter.text(Pos2::new(x, plot.bottom() + 4.0), Align2::CENTER_TOP, axis_number(shown), text.clone(), tokens.canvas_ink);
        }
        painter.text(Pos2::new(plot.center().x, frame.bottom() - 3.0), Align2::CENTER_BOTTOM, self.x_label, text, tokens.canvas_ink);
        for segment in self.points.split(|&(_, y)| !y.is_finite()) {
            match segment {
                [] => {}
                [(x, y)] => {
                    painter.circle_filled(Pos2::new(x_screen(*x), y_screen(*y)), 3.0, tokens.schematic_wire);
                }
                _ => {
                    let points: Vec<_> = segment.iter().map(|&(x, y)| Pos2::new(x_screen(x), y_screen(y))).collect();
                    painter.add(egui::Shape::line(points, Stroke::new(1.8, tokens.schematic_wire)));
                }
            }
        }
        if let Some(cursor) = cursor.filter(|cursor| (first..=last).contains(cursor)) {
            painter.vline(x_screen(cursor), plot.y_range(), Stroke::new(1.2, tokens.schematic_highlight));
        }
        if (response.clicked() || response.dragged())
            && cursor.is_some()
            && let Some(at) = response.interact_pointer_pos().filter(|at| plot.contains(*at))
        {
            let ratio = f64::from((at.x - plot.left()) / plot.width()).clamp(0.0, 1.0);
            let x = start + ratio * (end - start);
            return Some(if self.log_x { 10f64.powf(x) } else { x });
        }
        None
    }
}

fn axis_number(value: f64) -> String {
    if value != 0.0 && (value.abs() < 0.01 || value.abs() >= 10_000.0) { format!("{value:.1e}") } else { format!("{value:.2}") }
}
