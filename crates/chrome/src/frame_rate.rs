//! Bottom-right frame-rate readout and click-to-toggle frame-time details overlay.
//!
//! Ported from SolidCraft (`crates/ui-egui/src/frame_rate.rs`; see `ATTRIBUTION.md`) and adapted
//! to PCBCraft's chrome layer with explicit layout/telemetry inputs and Craft automation handles.
//!
//! Drawing is strictly on-demand: the readout never polls continuously. It arms one
//! [`egui::Context::request_repaint_after`] only on a counted non-idle frame so an untouched
//! window paints `"0 FPS"` once and stays completely idle.

use std::{collections::VecDeque, time::Duration};

use egui::{Align2, Color32, Context, FontId, Order, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use solidcraft_ui_kit::BackingTooltipExt as _;

/// EWMA weight on the newest frame (~20-frame time constant, smooths jitter while tracking drops).
const NEWEST: f64 = 0.05;
/// A gap longer than this means the window was idle, not rendering at < 1 FPS.
const IDLE_AFTER: f64 = 1.0;
/// Maximum number of recent frame samples kept for the graph, 1% low and histogram.
pub const HISTORY: usize = 240;
/// Upper bounds of the 9 frame-time histogram buckets, in milliseconds.
pub const BUCKETS: [f32; 9] = [4.0, 8.0, 12.0, 17.0, 25.0, 34.0, 50.0, 100.0, f32::INFINITY];
/// Labels shown under each histogram bucket bar.
const BUCKET_LABELS: [&str; BUCKETS.len()] = ["4", "8", "12", "17", "25", "34", "50", "100", "100+"];
/// Widest text the readout can show, so changing digits or `"0 FPS"` never jump horizontally.
const WIDEST: &str = "999 FPS · 999.9 ms";
/// Inset from the workspace corner and gap between the readout and overlapping right-side panes.
const MARGIN: f32 = 12.0;
/// Vertical gap between the readout and an intersecting bottom canvas navigation bar.
const NAV_BAR_GAP: f32 = 6.0;
/// Maximum obstacle-avoidance iterations per placement pass.
const MAX_PLACEMENT_STEPS: usize = 32;

/// One counted frame's wall-clock duration, kept in [`FrameRate`]'s ring buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    /// Elapsed time since the previous painted frame, in milliseconds.
    pub ms: f32,
}

/// Per-frame telemetry supplied by the host for the expanded details panel.
#[derive(Clone, Copy, Debug)]
pub struct FrameMeta<'a> {
    /// Previous frame's total CPU time (UI and rendering, excluding vsync), in milliseconds.
    pub frame_cpu_ms: f64,
    /// Backend and adapter label (`"<backend> · <adapter>"`, or `"CPU"` when unknown).
    pub renderer: &'a str,
}

/// Smoothed frame-rate estimator and bounded frame-time history.
#[derive(Clone, Debug, Default)]
pub struct FrameRate {
    mean_dt: f64,
    idle: bool,
    /// True after a single short frame following an idle gap (such as a maintenance repaint).
    /// Keeps the readout on `"0 FPS"` without waking until a second consecutive active frame
    /// confirms ongoing motion.
    provisional: bool,
    samples: VecDeque<Sample>,
}

impl FrameRate {
    /// Fold one frame delta (`seconds`) into the EWMA.
    ///
    /// Returns `true` when the frame was counted, `false` when `dt` was non-finite, non-positive
    /// (such as a second pass within the same frame), longer than [`IDLE_AFTER`] (which resets
    /// the running mean and marks the window idle), or the first short frame after an idle gap
    /// (held provisional on `"0 FPS"` until a second active frame confirms ongoing motion).
    pub fn record(&mut self, dt: f64) -> bool {
        if !dt.is_finite() || dt <= 0.0 {
            return false;
        }
        if dt > IDLE_AFTER {
            self.mean_dt = 0.0;
            self.idle = true;
            self.provisional = false;
            return false;
        }
        if self.idle {
            self.idle = false;
            self.provisional = true;
            self.mean_dt = 0.0;
            return false;
        }
        self.provisional = false;
        self.mean_dt = if self.mean_dt > 0.0 { self.mean_dt + NEWEST * (dt - self.mean_dt) } else { dt };
        true
    }

    /// Append one sample to the bounded [`HISTORY`]-frame ring buffer.
    pub fn push(&mut self, sample: Sample) {
        if self.samples.len() >= HISTORY {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    /// Recorded frame-time samples from oldest to newest.
    pub fn samples(&self) -> impl ExactSizeIterator<Item = &Sample> {
        self.samples.iter()
    }

    /// Current smoothed frames per second, or `None` while idle (including a single provisional
    /// maintenance frame after an idle gap) or before a non-idle frame has been counted.
    pub fn fps(&self) -> Option<f64> {
        if !self.idle && !self.provisional && self.mean_dt > 0.0 { Some(1.0 / self.mean_dt) } else { None }
    }

    /// Formatted readout string (`"60 FPS · 16.7 ms"` while active, `"0 FPS"` when idle or on a
    /// single provisional maintenance frame after an idle gap).
    pub fn label(&self) -> Option<String> {
        if self.idle || self.provisional {
            return Some("0 FPS".to_owned());
        }
        self.fps().map(|fps| format!("{fps:.0} FPS · {:.1} ms", 1000.0 * self.mean_dt))
    }

    /// Mean of the slowest 1% of samples and the single worst frame, both in milliseconds.
    pub fn slowest(&self) -> Option<(f32, f32)> {
        if self.samples.is_empty() {
            return None;
        }
        let mut ms: Vec<f32> = self.samples.iter().map(|sample| sample.ms).collect();
        ms.sort_by(|a, b| b.total_cmp(a));
        let worst = *ms.first()?;
        let count = (ms.len() / 100).max(1);
        let one_percent = ms.iter().take(count).sum::<f32>() / count as f32;
        Some((one_percent, worst))
    }

    /// Count how many recorded samples fall into each of the 9 [`BUCKETS`] upper bounds.
    pub fn histogram(&self) -> [u32; BUCKETS.len()] {
        let mut counts = [0u32; BUCKETS.len()];
        for sample in &self.samples {
            let bucket = BUCKETS.iter().position(|&up_to| sample.ms <= up_to).unwrap_or(BUCKETS.len() - 1);
            counts[bucket] += 1;
        }
        counts
    }
}

/// True when `rect` is finite, positive, and intersects `candidate`.
fn overlaps(candidate: Rect, rect: Rect) -> bool {
    rect.is_finite() && rect.is_positive() && rect.intersects(candidate)
}

/// True when `candidate` overlaps no valid covered pane and no expanded navigation bar.
fn is_clear(candidate: Rect, covered: &[Rect], nav_bars: &[Rect]) -> bool {
    !covered.iter().copied().any(|pane| overlaps(candidate, pane))
        && !nav_bars.iter().copied().any(|nav| nav.is_finite() && nav.is_positive() && candidate.intersects(nav.expand(4.0)))
}

/// Slide `readout` left past any overlapping right-side `panes` with a [`MARGIN`] gap, clamped
/// so the readout never leaves `view.left() + MARGIN`.
pub fn beside_panes(mut readout: Rect, view: Rect, panes: &[Rect]) -> Rect {
    let min_left = view.left() + MARGIN;
    for _ in 0..panes.len().min(MAX_PLACEMENT_STEPS) {
        let Some(pane) = panes.iter().copied().find(|pane| overlaps(readout, *pane)) else {
            break;
        };
        let left = (pane.left() - MARGIN - readout.width()).max(min_left);
        if left >= readout.left() {
            break;
        }
        readout = readout.translate(vec2(left - readout.left(), 0.0));
    }
    readout
}

/// Lift `readout` above any intersecting bottom canvas navigation bar by [`NAV_BAR_GAP`],
/// clamped inside `view.top() + MARGIN`.
fn above_nav_bars(mut readout: Rect, view: Rect, nav_bars: &[Rect]) -> Rect {
    let min_top = view.top() + MARGIN;
    for nav in nav_bars.iter().copied().filter(|nav| nav.is_finite() && nav.is_positive()) {
        if readout.intersects(nav.expand(4.0)) {
            let top = (nav.top() - NAV_BAR_GAP - readout.height()).max(min_top);
            if top < readout.top() {
                readout = readout.translate(vec2(0.0, top - readout.top()));
            }
        }
    }
    readout
}

/// Slide `readout` left past any overlapping covered pane or expanded navigation bar on the same
/// row, clamped to `min_left`.
fn slide_left_clear(mut readout: Rect, min_left: f32, covered: &[Rect], nav_bars: &[Rect]) -> Rect {
    for _ in 0..MAX_PLACEMENT_STEPS {
        let mut target_left: Option<f32> = None;
        for pane in covered.iter().copied().filter(|pane| overlaps(readout, *pane)) {
            let left = (pane.left() - MARGIN - readout.width()).max(min_left);
            if left < readout.left() {
                target_left = Some(target_left.map_or(left, |best| best.min(left)));
            }
        }
        for nav in nav_bars.iter().copied().filter(|nav| nav.is_finite() && nav.is_positive()) {
            let expanded = nav.expand(4.0);
            if readout.intersects(expanded) {
                let left = (expanded.left() - MARGIN - readout.width()).max(min_left);
                if left < readout.left() {
                    target_left = Some(target_left.map_or(left, |best| best.min(left)));
                }
            }
        }
        let Some(left) = target_left else {
            break;
        };
        readout = readout.translate(vec2(left - readout.left(), 0.0));
    }
    readout
}

/// Place the `size`-sized readout inside `view` near the bottom-right corner without overlapping
/// any covered pane or expanded navigation bar.
///
/// Prefers sliding left beside right-side panes and lifting above intersecting navigation bars,
/// re-checking covered panes after every lift. If lifting hits a wide pane, tries sliding left
/// past the navigation bar on the bottom row. Returns `None` when no clear position exists so the
/// readout never covers a card or navigation bar, and when `size` cannot fit inside `view`.
pub fn place_readout(size: egui::Vec2, view: Rect, covered: &[Rect], nav_bars: &[Rect]) -> Option<Rect> {
    if !view.is_finite() || !view.is_positive() || !size.is_finite() || size.x <= 0.0 || size.y <= 0.0 {
        return None;
    }
    let initial = Rect::from_min_size(pos2(view.right() - MARGIN - size.x, view.bottom() - MARGIN - size.y), size);
    let min_left = view.left() + MARGIN;
    let min_top = view.top() + MARGIN;
    if initial.left() < min_left || initial.top() < min_top {
        return (view.contains_rect(initial) && is_clear(initial, covered, nav_bars)).then_some(initial);
    }

    // Pass 1: preserve the preferred bottom-right / lifted-above-nav-bar placement, re-running
    // `beside_panes` after every lift and stepping above blocking panes when a row is full.
    let mut candidate = initial;
    for _ in 0..MAX_PLACEMENT_STEPS {
        candidate = beside_panes(candidate, view, covered);
        if is_clear(candidate, covered, nav_bars) {
            return Some(candidate);
        }
        let lifted_nav = above_nav_bars(candidate, view, nav_bars);
        if lifted_nav.top() < candidate.top() {
            candidate = Rect::from_min_size(pos2(initial.left(), lifted_nav.top()), size);
            continue;
        }
        let lift_pane_top = covered
            .iter()
            .copied()
            .filter(|pane| pane.is_finite() && pane.is_positive() && pane.top() < candidate.bottom() && pane.bottom() > candidate.top())
            .map(|pane| pane.top() - MARGIN - size.y)
            .filter(|&top| top >= min_top && top < candidate.top())
            .reduce(f32::max);
        if let Some(top) = lift_pane_top {
            candidate = Rect::from_min_size(pos2(initial.left(), top), size);
            continue;
        }
        break;
    }

    // Pass 2: if lifting above a bottom navigation bar ran into a card above it that leaves no
    // higher slot, try sliding left past the navigation bar on the bottom row instead.
    let bottom_slid = slide_left_clear(initial, min_left, covered, nav_bars);
    is_clear(bottom_slid, covered, nav_bars).then_some(bottom_slid)
}

/// Budget colour for a frame duration: accent at <= 60 FPS, warning up to 30 FPS, error above.
fn budget_colour(t: &solidcraft_theme::Tokens, ms: f32) -> Color32 {
    if ms <= 17.0 {
        t.accent
    } else if ms <= 34.0 {
        t.warning
    } else {
        t.error
    }
}

/// Truncate `text` to at most `max_chars` Unicode scalar values, ending with `'…'` when clipped.
fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Paint the bottom-right FPS readout and, when toggled on, the frame-time details popover.
///
/// When `enabled` is `false`, `state` is reset and nothing is drawn or scheduled. When `ui` is
/// disabled (for example while a modal dialog is open), the overlay renders on [`Order::Middle`]
/// without intercepting clicks or publishing automation targets over the modal.
#[allow(clippy::too_many_arguments)]
pub fn paint(
    ui: &mut Ui,
    rect: Rect,
    covered: &[Rect],
    nav_bars: &[Rect],
    enabled: bool,
    details: &mut bool,
    meta: FrameMeta<'_>,
    state: &mut FrameRate,
) {
    if !enabled {
        *state = FrameRate::default();
        return;
    }
    if !rect.is_finite() || !rect.is_positive() {
        return;
    }
    let ctx = ui.ctx().clone();
    let dt = f64::from(ctx.input(|input| input.unstable_dt));
    let counted = state.record(dt);
    if counted {
        state.push(Sample { ms: (dt * 1000.0) as f32 });
    }
    if counted && state.fps().is_some() {
        ctx.request_repaint_after(Duration::from_secs_f64(IDLE_AFTER + 0.1));
    }
    let Some(text) = state.label() else {
        return;
    };
    let t = solidcraft_theme::Tokens::get();
    let font = FontId::monospace(t.font_body);
    let galley = ui.painter().layout_no_wrap(text.clone(), font.clone(), t.text);
    let widest = ui.painter().layout_no_wrap(WIDEST.to_owned(), font, t.text).size().x;
    let size = vec2(galley.size().x.max(widest), galley.size().y) + vec2(16.0, 8.0);
    let Some(readout) = place_readout(size, rect, covered, nav_bars) else {
        return;
    };

    let interactive = ui.is_enabled();
    let order = if interactive { Order::Foreground } else { Order::Middle };
    let sense = if interactive { Sense::click() } else { Sense::hover() };
    let mut clicked = false;

    egui::Area::new(egui::Id::unique("pcbcraft_frame_rate"))
        .order(order)
        .fixed_pos(readout.min)
        .default_size(readout.size())
        .movable(false)
        .constrain(false)
        .fade_in(false)
        .show(&ctx, |area_ui| {
            let (box_rect, response) = area_ui.allocate_exact_size(readout.size(), sense);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, interactive, "Frame rate"));
            let response = if interactive { response.backing_on_hover_text("Click to show or hide frame rate details") } else { response };
            if interactive {
                crate::automation::publish(area_ui, &response, "viewport:frame_rate");
                clicked = response.clicked();
            }
            let fill = if interactive && response.hovered() { t.dialog_bg } else { t.overlay };
            let painter = area_ui.painter();
            painter.rect_filled(box_rect, t.radius_sm, fill);
            painter.rect_stroke(box_rect, t.radius_sm, t.control_border_stroke(t.border), StrokeKind::Inside);
            let text_pos = pos2(box_rect.right() - 8.0 - galley.size().x, box_rect.center().y - galley.size().y * 0.5);
            painter.galley(text_pos, galley, t.text);
        });

    if clicked {
        *details = !*details;
    }
    if *details {
        paint_details(&ctx, order, interactive, rect, readout, meta, state);
    }
}

/// Paint the expanded frame-time graph, 9-bucket histogram and telemetry rows directly above
/// `readout`, flush right. Omitted silently when `view` lacks room.
fn paint_details(ctx: &Context, order: Order, interactive: bool, view: Rect, readout: Rect, meta: FrameMeta<'_>, state: &FrameRate) {
    let t = solidcraft_theme::Tokens::get();
    let pad = 8.0;
    let row = 16.0;
    let label_h = 12.0;
    let graph_h = 56.0;
    let hist_h = 40.0;
    let (backend, adapter) = meta.renderer.split_once(" · ").unwrap_or((if meta.renderer.is_empty() { "CPU" } else { meta.renderer }, ""));
    let lines = if adapter.is_empty() { 3.0 } else { 3.8 };
    let width = 300.0_f32.min(readout.right() - view.left() - MARGIN);
    let height = pad * 2.0 + row + 6.0 + graph_h + 10.0 + hist_h + label_h + 10.0 + lines * row;
    if width < 160.0 || height > readout.top() - view.top() - MARGIN - 6.0 {
        return;
    }
    let panel = Rect::from_min_max(pos2(readout.right() - width, readout.top() - 6.0 - height), pos2(readout.right(), readout.top() - 6.0));
    let mono = FontId::monospace(t.font_small);
    let small = FontId::monospace((t.font_small - 1.5).max(8.0));

    egui::Area::new(egui::Id::unique("pcbcraft_frame_rate_details"))
        .order(order)
        .fixed_pos(panel.min)
        .default_size(panel.size())
        .movable(false)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |area_ui| {
            let (panel_rect, _) = area_ui.allocate_exact_size(panel.size(), Sense::hover());
            if interactive {
                crate::automation::region(area_ui, "viewport:frame_details", panel_rect, true);
            }
            let painter = area_ui.painter();
            painter.rect_filled(panel_rect, t.radius_sm, t.overlay);
            painter.rect_stroke(panel_rect, t.radius_sm, t.control_border_stroke(t.border), StrokeKind::Inside);

            let inner = panel_rect.shrink(pad);
            let mut y = inner.top();

            let heading = match state.slowest() {
                Some((low_ms, worst)) => format!("1% low {:.0} FPS · worst {worst:.1} ms", 1000.0 / low_ms.max(0.01)),
                None => "Collecting frames…".to_owned(),
            };
            painter.text(pos2(inner.left(), y), Align2::LEFT_TOP, heading, mono.clone(), t.text);
            y += row + 6.0;

            let graph = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), graph_h));
            paint_graph(painter, graph, state, &t, &small);
            y += graph_h + 10.0;

            let hist = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), hist_h));
            paint_histogram(painter, hist, state, &t, &small);
            y += hist_h + label_h + 10.0;

            let phys = view.size() * ctx.pixels_per_point();
            let paint_row = |y: f32, key: &str, value: String| {
                painter.text(pos2(inner.left(), y), Align2::LEFT_TOP, key, mono.clone(), t.text_dim);
                painter.text(pos2(inner.right(), y), Align2::RIGHT_TOP, value, mono.clone(), t.text);
            };
            paint_row(y, "Viewport", format!("{:.0}×{:.0}", phys.x, phys.y));
            y += row;
            paint_row(y, "Frame CPU", format!("{:.1} ms", meta.frame_cpu_ms));
            y += row;
            paint_row(y, "Renderer", backend.to_owned());
            y += row;
            if !adapter.is_empty() {
                let room = (inner.width() / 6.0).max(1.0) as usize;
                let truncated = truncate_chars(adapter, room);
                painter.text(pos2(inner.right(), y - 2.0), Align2::RIGHT_TOP, truncated, small, t.text_dim);
            }
        });
}

/// Draw the 240-frame bar graph (newest on the right) with 60 FPS and 30 FPS dashed budget lines.
fn paint_graph(painter: &egui::Painter, graph: Rect, state: &FrameRate, t: &solidcraft_theme::Tokens, small: &FontId) {
    let top_ms = state.samples().map(|sample| sample.ms).fold(34.0_f32, f32::max).min(200.0);
    let step = graph.width() / HISTORY as f32;
    let count = state.samples().len();
    for (index, sample) in state.samples().enumerate() {
        let height = ((sample.ms / top_ms).clamp(0.0, 1.0) * graph.height()).max(1.0);
        let left = graph.right() - (count - index) as f32 * step;
        let bar = Rect::from_min_max(pos2(left, graph.bottom() - height), pos2(left + (step - 0.5).max(1.0), graph.bottom()));
        painter.rect_filled(bar, 0.0, budget_colour(t, sample.ms));
    }
    let line_stroke = Stroke::new(1.0, t.text_dim.gamma_multiply(0.45));
    for (target, label) in [(16.7_f32, "60 FPS"), (33.3_f32, "30 FPS")] {
        if target < top_ms {
            let line_y = graph.bottom() - (target / top_ms) * graph.height();
            painter.extend(egui::Shape::dashed_line(&[pos2(graph.left(), line_y), pos2(graph.right(), line_y)], line_stroke, 3.0, 3.0));
            painter.text(pos2(graph.left() + 2.0, line_y - 1.0), Align2::LEFT_BOTTOM, label, small.clone(), t.text_dim);
        }
    }
    painter.text(pos2(graph.right() - 2.0, graph.top()), Align2::RIGHT_TOP, format!("↑ {top_ms:.0} ms"), small.clone(), t.text_dim);
}

/// Draw the 9-bucket frame-time distribution histogram with percentage readouts and bucket bounds.
fn paint_histogram(painter: &egui::Painter, hist: Rect, state: &FrameRate, t: &solidcraft_theme::Tokens, small: &FontId) {
    let counts = state.histogram();
    let total = counts.iter().sum::<u32>().max(1) as f32;
    let peak = counts.iter().copied().max().unwrap_or(1).max(1) as f32;
    let column_w = hist.width() / BUCKETS.len() as f32;
    for (index, &count) in counts.iter().enumerate() {
        let left = hist.left() + index as f32 * column_w + 1.0;
        let right = left + (column_w - 2.0).max(1.0);
        let center_x = (left + right) * 0.5;
        if count > 0 {
            let height = ((count as f32 / peak) * (hist.height() - 12.0)).max(2.0);
            let bar = Rect::from_min_max(pos2(left, hist.bottom() - height), pos2(right, hist.bottom()));
            painter.rect_filled(bar, 1.0, budget_colour(t, BUCKETS[index].min(100.0)));
            let pct = 100.0 * count as f32 / total;
            let pct_label = if pct < 1.0 { "<1%".to_owned() } else { format!("{pct:.0}%") };
            painter.text(pos2(center_x, bar.top() - 1.0), Align2::CENTER_BOTTOM, pct_label, small.clone(), t.text_dim);
        }
        painter.text(pos2(center_x, hist.bottom() + 2.0), Align2::CENTER_TOP, BUCKET_LABELS[index], small.clone(), t.text_dim);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drive one headless frame of [`paint`] with a controlled `predicted_dt` / `unstable_dt` and
    /// return the viewport's scheduled repaint delay along with any published automation targets.
    fn run_frame(
        ctx: &Context,
        time: f64,
        dt: f32,
        view: Rect,
        enabled: bool,
        details: &mut bool,
        state: &mut FrameRate,
    ) -> (Duration, Vec<crate::automation::Target>) {
        let input = egui::RawInput { screen_rect: Some(view), time: Some(time), predicted_dt: dt, ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            crate::automation::begin(ui.ctx(), true);
            paint(ui, view, &[], &[], enabled, details, FrameMeta { frame_cpu_ms: 4.2, renderer: "Vulkan · Test GPU" }, state);
        });
        output.textures_delta.clear();
        let out_delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        let targets = crate::automation::targets(ctx);
        (out_delay, targets)
    }

    /// Run initial warm-up passes so egui's font atlas and floating `Area` sizing settle before
    /// asserting repaint delays or published automation targets. Returns the last pass timestamp.
    fn warm_up(ctx: &Context, view: Rect, details: &mut bool, state: &mut FrameRate) -> f64 {
        let mut time = 0.0;
        for _ in 0..4 {
            time += 1.0 / 60.0;
            let _ = run_frame(ctx, time, 1.0 / 60.0, view, true, details, state);
        }
        time
    }

    #[test]
    fn steady_rate_averages_cleanly() {
        let mut fr = FrameRate::default();
        assert!(fr.label().is_none());
        for _ in 0..100 {
            assert!(fr.record(1.0 / 60.0));
        }
        assert_eq!(fr.label().as_deref(), Some("60 FPS · 16.7 ms"));
        for _ in 0..100 {
            assert!(fr.record(1.0 / 120.0));
        }
        let fast = fr.fps().unwrap();
        assert!(fast > 110.0, "expected ~120 FPS, got {fast}");
        for _ in 0..80 {
            assert!(fr.record(1.0 / 30.0));
        }
        let dropped = fr.fps().unwrap();
        assert!(dropped < 35.0, "expected EWMA to track 120 -> 30 drop, got {dropped}");
    }

    #[test]
    fn hostile_and_idle_dts_do_not_corrupt_the_readout() {
        let mut fr = FrameRate::default();
        assert!(fr.record(1.0 / 60.0));
        for hostile in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(!fr.record(hostile), "hostile dt {hostile} must be ignored");
        }
        assert_eq!(fr.label().as_deref(), Some("60 FPS · 16.7 ms"));
        assert!(!fr.record(IDLE_AFTER + 0.01));
        assert!(fr.fps().is_none());
        assert_eq!(fr.label().as_deref(), Some("0 FPS"));
        // First short frame after an idle gap stays provisional on "0 FPS" so a lone
        // maintenance frame cannot stick on a non-zero FPS readout without waking.
        assert!(!fr.record(1.0 / 60.0));
        assert!(fr.fps().is_none());
        assert_eq!(fr.label().as_deref(), Some("0 FPS"));
        // A second consecutive short frame confirms resumed activity.
        assert!(fr.record(1.0 / 60.0));
        assert_eq!(fr.label().as_deref(), Some("60 FPS · 16.7 ms"));
    }

    #[test]
    fn idle_readout_requests_no_further_repaints() {
        let ctx = Context::default();
        crate::theme::apply(&ctx, true);
        let view = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let mut state = FrameRate::default();
        let mut details = false;
        let t = warm_up(&ctx, view, &mut details, &mut state);

        let t1 = t + 1.0 / 60.0;
        let (delay, _) = run_frame(&ctx, t1, 1.0 / 60.0, view, true, &mut details, &mut state);
        assert!(delay > Duration::from_secs(1) && delay < Duration::from_secs(2), "active frame should arm one 1.1s idle check, got {delay:?}");

        let (idle_delay, _) = run_frame(&ctx, t1 + 1.5, 1.5, view, true, &mut details, &mut state);
        assert_eq!(state.label().as_deref(), Some("0 FPS"));
        assert!(idle_delay > Duration::from_secs(3600), "idle frame must not arm any repaint, got {idle_delay:?}");
    }

    #[test]
    fn multi_pass_zero_dt_and_post_idle_maintenance_frame_request_no_wake() {
        let ctx = Context::default();
        crate::theme::apply(&ctx, true);
        let view = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let mut state = FrameRate::default();
        let mut details = false;
        let t = warm_up(&ctx, view, &mut details, &mut state);

        // Prime an active frame, then simulate a multi-pass frame at the exact same timestamp (dt == 0).
        let t1 = t + 1.0 / 60.0;
        let _ = run_frame(&ctx, t1, 1.0 / 60.0, view, true, &mut details, &mut state);
        let (zero_dt_delay, _) = run_frame(&ctx, t1, 0.0, view, true, &mut details, &mut state);
        assert!(zero_dt_delay > Duration::from_secs(3600), "zero-dt pass must not arm a wake, got {zero_dt_delay:?}");

        // Transition to idle, then emit one post-idle maintenance frame: must keep "0 FPS" and stay silent.
        let t2 = t1 + 2.0;
        let (idle_delay, _) = run_frame(&ctx, t2, 2.0, view, true, &mut details, &mut state);
        assert_eq!(state.label().as_deref(), Some("0 FPS"));
        assert!(idle_delay > Duration::from_secs(3600), "idle frame must stay silent, got {idle_delay:?}");
        let t3 = t2 + 0.016;
        let (maint_delay, _) = run_frame(&ctx, t3, 0.016, view, true, &mut details, &mut state);
        assert_eq!(state.label().as_deref(), Some("0 FPS"), "single post-idle maintenance frame must keep 0 FPS label");
        assert!(state.fps().is_none(), "single post-idle maintenance frame must stay provisional");
        assert!(maint_delay > Duration::from_secs(3600), "single post-idle frame must not arm a wake, got {maint_delay:?}");

        // A zero-dt pass right after the provisional frame must also stay on "0 FPS" and silent.
        let (maint_zero_delay, _) = run_frame(&ctx, t3, 0.0, view, true, &mut details, &mut state);
        assert_eq!(state.label().as_deref(), Some("0 FPS"));
        assert!(maint_zero_delay > Duration::from_secs(3600), "zero-dt after maintenance frame must stay silent, got {maint_zero_delay:?}");

        // A second consecutive active frame means genuine motion, updates the label, and re-arms the single idle check.
        let (active_delay, _) = run_frame(&ctx, t3 + 0.016, 0.016, view, true, &mut details, &mut state);
        assert!(state.fps().is_some(), "second consecutive active frame resumes FPS readout");
        assert_ne!(state.label().as_deref(), Some("0 FPS"));
        assert!(active_delay > Duration::from_secs(1) && active_delay < Duration::from_secs(2), "expected 1.1s wake, got {active_delay:?}");
    }

    #[test]
    fn box_width_stays_fixed_across_rate_changes() {
        let view = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let mut details = false;
        let mut widths = Vec::new();
        for dt in [1.0 / 9.0, 1.0 / 60.0, 1.0 / 125.0] {
            let ctx = Context::default();
            crate::theme::apply(&ctx, true);
            let mut state = FrameRate::default();
            let mut time = 0.0;
            let mut targets = Vec::new();
            for _ in 0..4 {
                time += dt;
                (_, targets) = run_frame(&ctx, time, dt as f32, view, true, &mut details, &mut state);
            }
            let readout = targets.iter().find(|target| target.name == "viewport:frame_rate").expect("readout published");
            widths.push(readout.rect.width());
        }
        // Also compare against the idle "0 FPS" readout.
        let ctx = Context::default();
        crate::theme::apply(&ctx, true);
        let mut state = FrameRate::default();
        let t = warm_up(&ctx, view, &mut details, &mut state);
        let (_, targets) = run_frame(&ctx, t + 2.0, 2.0, view, true, &mut details, &mut state);
        assert_eq!(state.label().as_deref(), Some("0 FPS"));
        let readout = targets.iter().find(|target| target.name == "viewport:frame_rate").expect("idle readout published");
        widths.push(readout.rect.width());

        for width in &widths[1..] {
            assert!((width - widths[0]).abs() < 0.01, "box width jumped across labels: {widths:?}");
        }
    }

    #[test]
    fn history_caps_at_240_and_reports_one_percent_low_and_histogram() {
        let mut fr = FrameRate::default();
        for i in 0..300 {
            let ms = if i == 299 {
                120.0
            } else if i == 298 {
                60.0
            } else {
                16.0
            };
            fr.push(Sample { ms });
        }
        assert_eq!(fr.samples().len(), HISTORY);
        let (one_percent, worst) = fr.slowest().unwrap();
        assert_eq!(worst, 120.0);
        // 240 / 100 == 2 slowest frames: 120 ms and 60 ms -> 90 ms mean.
        assert!((one_percent - 90.0).abs() < 0.01, "expected 90 ms 1% low, got {one_percent}");
        let hist = fr.histogram();
        assert_eq!(hist.iter().sum::<u32>() as usize, HISTORY);
        assert_eq!(hist[3], 238, "16 ms belongs in the <= 17 ms bucket");
        assert_eq!(hist[7], 1, "60 ms belongs in the <= 100 ms bucket");
        assert_eq!(hist[8], 1, "120 ms belongs in the > 100 ms bucket");
    }

    #[test]
    fn readout_slides_beside_panes_and_lifts_above_nav_bars() {
        let view = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0));
        let readout = Rect::from_min_size(pos2(820.0, 660.0), vec2(168.0, 28.0));
        let right_pane = Rect::from_min_max(pos2(760.0, 40.0), pos2(990.0, 690.0));
        let moved = beside_panes(readout, view, &[Rect::NOTHING, right_pane]);
        assert!((moved.right() - (right_pane.left() - MARGIN)).abs() < 0.01);

        // A pane wider than the viewport clamps cleanly to the left margin instead of escaping.
        let huge = Rect::from_min_max(pos2(0.0, 0.0), pos2(990.0, 690.0));
        let clamped = beside_panes(readout, view, &[huge]);
        assert!((clamped.left() - (view.left() + MARGIN)).abs() < 0.01);

        // An intersecting bottom navigation bar lifts the readout by NAV_BAR_GAP.
        let nav = Rect::from_min_max(pos2(800.0, 650.0), pos2(960.0, 690.0));
        let lifted = above_nav_bars(readout, view, &[nav]);
        assert!((lifted.bottom() - (nav.top() - NAV_BAR_GAP)).abs() < 0.01);
    }

    #[test]
    fn place_readout_stays_clear_of_cards_above_nav_bars_and_hides_when_fully_blocked() {
        let view = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0));
        let size = vec2(168.0, 28.0);
        let nav = Rect::from_min_max(pos2(800.0, 650.0), pos2(960.0, 690.0));

        // Card sitting directly above the navigation bar (within 34 px): lifting above the bar
        // would collide with the card, so placement slides left of the card at the lifted row.
        let card_above_nav = Rect::from_min_max(pos2(760.0, 400.0), pos2(990.0, 635.0));
        let placed = place_readout(size, view, &[card_above_nav], &[nav]).expect("clear slot beside card above nav");
        assert!(!placed.intersects(card_above_nav), "readout must not overlap card above nav: {placed:?}");
        assert!(!placed.intersects(nav.expand(4.0)), "readout must not overlap nav bar: {placed:?}");
        assert!((placed.bottom() - (nav.top() - NAV_BAR_GAP)).abs() < 0.01);
        assert!((placed.right() - (card_above_nav.left() - MARGIN)).abs() < 0.01);

        // Full-width card covering everything above the nav bar, while the bottom row to the left
        // of the nav bar is clear: falls back to sliding left of the nav bar on the bottom row.
        let full_upper_card = Rect::from_min_max(pos2(0.0, 0.0), pos2(990.0, 635.0));
        let bottom_fallback = place_readout(size, view, &[full_upper_card], &[nav]).expect("clear slot left of nav");
        assert!(!bottom_fallback.intersects(full_upper_card));
        assert!(!bottom_fallback.intersects(nav.expand(4.0)));

        // Full-width card above a full-width nav bar with room higher up: lifts above the card.
        let wide_card = Rect::from_min_max(pos2(0.0, 400.0), pos2(990.0, 635.0));
        let wide_nav = Rect::from_min_max(pos2(0.0, 650.0), pos2(990.0, 690.0));
        let above_card = place_readout(size, view, &[wide_card], &[wide_nav]).expect("clear slot above wide card");
        assert!(!above_card.intersects(wide_card));
        assert!(!above_card.intersects(wide_nav.expand(4.0)));
        assert!((above_card.bottom() - (wide_card.top() - MARGIN)).abs() < 0.01);

        // Full-height left sidebar + partial bottom card + tall right card: lifts above the
        // partial bottom card rather than getting stuck against the full-height sidebar.
        let left_sidebar = Rect::from_min_max(pos2(0.0, 0.0), pos2(200.0, 700.0));
        let bottom_middle = Rect::from_min_max(pos2(200.0, 650.0), pos2(760.0, 690.0));
        let right_card = Rect::from_min_max(pos2(760.0, 500.0), pos2(990.0, 690.0));
        let above_bottom = place_readout(size, view, &[left_sidebar, bottom_middle, right_card], &[]).expect("clear slot above bottom_middle");
        for pane in [left_sidebar, bottom_middle, right_card] {
            assert!(!above_bottom.intersects(pane), "readout overlapped {pane:?}: {above_bottom:?}");
        }

        // Completely covered viewport: no clear position exists, so placement returns None and
        // `paint` omits both the readout and details areas rather than overlapping a card.
        let full_cover = Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, 700.0));
        assert!(place_readout(size, view, &[full_cover], &[nav]).is_none());

        // A view narrower than the readout cannot hold it: no placement, even with no obstacles.
        let narrow = Rect::from_min_max(pos2(0.0, 0.0), pos2(150.0, 120.0));
        assert!(place_readout(size, narrow, &[], &[]).is_none());
        // A view that holds the readout but not both margins still places it inside the view.
        let tight = Rect::from_min_max(pos2(0.0, 0.0), pos2(180.0, 120.0));
        let tight_placed = place_readout(size, tight, &[], &[]).expect("readout fits inside tight view");
        assert!(tight.contains_rect(tight_placed), "{tight_placed:?} inside {tight:?}");
        // An ordinary view keeps the bottom-right placement.
        let open = place_readout(size, view, &[], &[]).expect("clear bottom-right slot");
        assert_eq!(open, Rect::from_min_size(pos2(1000.0 - MARGIN - 168.0, 700.0 - MARGIN - 28.0), size));

        let ctx = Context::default();
        crate::theme::apply(&ctx, true);
        let mut state = FrameRate::default();
        let mut details = true;
        let t = warm_up(&ctx, view, &mut details, &mut state);
        let input = egui::RawInput { screen_rect: Some(view), time: Some(t + 1.0 / 60.0), predicted_dt: 1.0 / 60.0, ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            crate::automation::begin(ui.ctx(), true);
            paint(ui, view, &[full_cover], &[nav], true, &mut details, FrameMeta { frame_cpu_ms: 4.2, renderer: "CPU" }, &mut state);
        });
        output.textures_delta.clear();
        let targets = crate::automation::targets(&ctx);
        assert!(targets.is_empty(), "fully covered viewport must omit readout and details, got {targets:?}");
    }

    #[test]
    fn details_popover_renders_in_dark_and_light_and_omits_on_tiny_viewport() {
        for dark in [true, false] {
            let ctx = Context::default();
            crate::theme::apply(&ctx, dark);
            let view = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
            let mut state = FrameRate::default();
            let mut details = true;
            let t = warm_up(&ctx, view, &mut details, &mut state);
            let (_, targets) = run_frame(&ctx, t + 1.0 / 60.0, 1.0 / 60.0, view, true, &mut details, &mut state);
            assert!(targets.iter().any(|target| target.name == "viewport:frame_rate"), "dark={dark}");
            assert!(targets.iter().any(|target| target.name == "viewport:frame_details"), "dark={dark}");

            // A viewport too short for the graph omits the details panel without panicking.
            let tiny = Rect::from_min_size(pos2(0.0, 0.0), vec2(240.0, 120.0));
            let (_, tiny_targets) = run_frame(&ctx, t + 2.0 / 60.0, 1.0 / 60.0, tiny, true, &mut details, &mut state);
            assert!(tiny_targets.iter().any(|target| target.name == "viewport:frame_rate"));
            assert!(!tiny_targets.iter().any(|target| target.name == "viewport:frame_details"));

            // Disabling resets state and publishes nothing.
            let (disabled_delay, disabled_targets) = run_frame(&ctx, t + 3.0 / 60.0, 1.0 / 60.0, view, false, &mut details, &mut state);
            assert!(state.label().is_none() && state.samples().len() == 0);
            assert!(disabled_targets.is_empty());
            assert!(disabled_delay > Duration::from_secs(3600));
        }
    }
}
