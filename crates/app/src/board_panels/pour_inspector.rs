//! Read-only Pour Inspector table panel with keyboard stepping and canvas highlight.
//!
//! Reads per-zone fill metrics directly from [`pcbcraft_engine::board::fill::summarize_fill`]
//! (the same source of truth used by `pcb.inspect_zone_fill`) without mutating board documents,
//! revision, undo history or selection state.
use crate::{board_appearance, board_net_choice::net_choices, editor_view::ViewId};
use egui::{Color32, Event, Id, Key, Pos2, Rect, Ui, pos2};
use pcbcraft_chrome::{controls, pour_inspector as chrome, shell, workspace};
use pcbcraft_engine::{
    board::{
        drawing::Drawing,
        fill::{Fill, ZoneFill, ZoneMetrics, pour_center, summarize_fill},
        setup::LayerPurpose,
        view::{BoardTarget, BoardView},
    },
    schematic::Point,
};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

const MAX_OVERVIEW_FILL_VERTICES: usize = 60_000;
const OVERVIEW_CIRCLE_SEGMENTS: usize = 64;
const MM_PER_NM: f64 = 1e-6;

fn nm_point_to_mm(point: Point) -> Pos2 {
    pos2((point.x_nm as f64 * MM_PER_NM) as f32, (point.y_nm as f64 * MM_PER_NM) as f32)
}

fn nm_xy_to_mm(xy: [f64; 2]) -> Pos2 {
    pos2((xy[0] * MM_PER_NM) as f32, (xy[1] * MM_PER_NM) as f32)
}

fn extract_outline_loop(drawing: &Drawing) -> Option<chrome::OutlineLoop> {
    if drawing.is_anchored() || drawing.text.is_some() || drawing.code.is_some() {
        return None;
    }
    if let Some((center, radius_nm)) = pcbcraft_engine::board::circular_guide::drawing_geometry(drawing) {
        if !radius_nm.is_finite() || radius_nm <= 0.0 {
            return None;
        }
        let cx = center.x_nm as f64;
        let cy = center.y_nm as f64;
        let points = (0..OVERVIEW_CIRCLE_SEGMENTS)
            .map(|i| {
                let angle = std::f64::consts::TAU * i as f64 / OVERVIEW_CIRCLE_SEGMENTS as f64;
                nm_xy_to_mm([cx + radius_nm * angle.cos(), cy + radius_nm * angle.sin()])
            })
            .collect();
        return Some(chrome::OutlineLoop { points, closed: true });
    }
    if let Some(arc) = drawing.single_arc() {
        let segments = arc.display_segments(500.0).clamp(8, OVERVIEW_CIRCLE_SEGMENTS);
        let points: Vec<Pos2> = arc.sample_segments(segments).into_iter().map(nm_point_to_mm).collect();
        return (points.len() >= 2).then_some(chrome::OutlineLoop { points, closed: false });
    }
    if drawing.points.len() < 2 {
        return None;
    }
    if drawing.arcs.is_empty() {
        let points: Vec<Pos2> = drawing.points.iter().copied().map(nm_point_to_mm).collect();
        return Some(chrome::OutlineLoop { points, closed: drawing.closed });
    }
    let edge_count = if drawing.closed { drawing.points.len() } else { drawing.points.len() - 1 };
    let mut points = Vec::new();
    for edge in 0..edge_count {
        if let Some(arc_def) = drawing.arcs.iter().find(|arc| arc.edge == edge)
            && let Ok(arc) = drawing.arc_geometry(arc_def)
        {
            let segments = arc.display_segments(500.0).clamp(4, 32);
            let sampled = arc.sample_segments(segments);
            if sampled.len() >= 2 {
                points.extend(sampled[..sampled.len() - 1].iter().copied().map(nm_point_to_mm));
                continue;
            }
        }
        points.push(nm_point_to_mm(drawing.points[edge]));
    }
    if !drawing.closed
        && let Some(&last) = drawing.points.last()
    {
        points.push(nm_point_to_mm(last));
    }
    (points.len() >= 2).then_some(chrome::OutlineLoop { points, closed: drawing.closed })
}

struct OverviewCache {
    bounds: Rect,
    outlines: Vec<chrome::OutlineLoop>,
    pour_keys: Vec<PourKey>,
    pours: Vec<chrome::OverviewPour>,
}

fn build_overview_cache(view: BoardView<'_>, fill: Option<&Fill>) -> OverviewCache {
    let outline_layers: BTreeSet<Uuid> =
        view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id).collect();
    let mut outlines = Vec::new();
    let mut bounds = Rect::NOTHING;
    for drawing in view.drawings() {
        if !outline_layers.contains(&drawing.layer) {
            continue;
        }
        if let Some(contour) = extract_outline_loop(&drawing) {
            for &pt in &contour.points {
                bounds.extend_with(pt);
            }
            outlines.push(contour);
        }
    }

    struct OverviewEntry {
        stack_index: usize,
        priority: Reverse<u16>,
        key: PourKey,
        outer: Vec<Pos2>,
        holes: Vec<Vec<Pos2>>,
    }

    let copper_layers: Vec<_> = view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper).collect();
    let mut entries: Vec<OverviewEntry> = Vec::new();
    for zone in view.zones() {
        let outer: Vec<Pos2> = zone.points.iter().copied().map(nm_point_to_mm).collect();
        let holes: Vec<Vec<Pos2>> = zone.holes.iter().map(|ring| ring.iter().copied().map(nm_point_to_mm).collect()).collect();
        for &pt in &outer {
            bounds.extend_with(pt);
        }
        for (stack_index, layer) in copper_layers.iter().enumerate() {
            if !zone.on_layer(layer.id) {
                continue;
            }
            entries.push(OverviewEntry {
                stack_index,
                priority: Reverse(zone.options.priority),
                key: PourKey { zone: zone.id, layer: layer.id },
                outer: outer.clone(),
                holes: holes.clone(),
            });
        }
    }
    entries.sort_by_key(|entry| (entry.stack_index, entry.priority, entry.key.zone));

    let fill_map: BTreeMap<PourKey, &ZoneFill> =
        fill.map(|f| f.zones.iter().map(|z| (PourKey { zone: z.id, layer: z.layer }, z)).collect()).unwrap_or_default();
    let total_fill_vertices: usize = entries
        .iter()
        .filter_map(|entry| fill_map.get(&entry.key))
        .flat_map(|zone| zone.islands.iter())
        .map(|island| island.mesh.vertices_nm.len())
        .sum();
    let per_pour_cap = if total_fill_vertices <= MAX_OVERVIEW_FILL_VERTICES { usize::MAX } else { MAX_OVERVIEW_FILL_VERTICES / entries.len().max(1) };

    let mut pour_keys = Vec::with_capacity(entries.len());
    let mut pours = Vec::with_capacity(entries.len());
    for entry in entries {
        let mut islands = Vec::new();
        if let Some(filled_zone) = fill_map.get(&entry.key) {
            let zone_vertices: usize = filled_zone.islands.iter().map(|i| i.mesh.vertices_nm.len()).sum();
            if zone_vertices <= per_pour_cap {
                for island in &filled_zone.islands {
                    let vertices: Vec<Pos2> = island.mesh.vertices_nm.iter().copied().map(nm_xy_to_mm).collect();
                    let triangles = island.mesh.triangles.clone();
                    if !vertices.is_empty() && !triangles.is_empty() {
                        islands.push(chrome::FillMesh { vertices, triangles });
                    }
                }
            }
        }
        pour_keys.push(entry.key);
        pours.push(chrome::OverviewPour { outer: entry.outer, holes: entry.holes, islands });
    }

    OverviewCache { bounds, outlines, pour_keys, pours }
}

/// Identifies one poured zone instance on a specific copper layer.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct PourKey {
    pub(crate) zone: Uuid,
    pub(crate) layer: Uuid,
}

/// One displayed row in the Pour Inspector table.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PourRow {
    pub(crate) key: PourKey,
    pub(crate) net_id: Uuid,
    pub(crate) net: String,
    pub(crate) layer: String,
    pub(crate) layer_color: Color32,
    pub(crate) priority: u16,
    pub(crate) pieces: Option<usize>,
    pub(crate) coverage_percent: Option<f64>,
    pub(crate) stitching_vias: Option<usize>,
}

/// Observed state of derived copper fill for the currently inspected board.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FillState {
    Unfilled,
    Pending,
    Ready,
    Unavailable(String),
}

/// Cached read-only net labels, per-zone fill metrics and board overview geometry so
/// planar area, stitching-via and outline projections only run when the board target,
/// authored revision or ready fill changes.
struct Cache {
    target: BoardTarget,
    revision: u64,
    fill_enabled: bool,
    fill: Option<Arc<Fill>>,
    fill_state: FillState,
    net_names: BTreeMap<Uuid, String>,
    metrics: BTreeMap<PourKey, ZoneMetrics>,
    overview: OverviewCache,
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PourInspectorCache")
            .field("target", &self.target)
            .field("revision", &self.revision)
            .field("fill_state", &self.fill_state)
            .field("metrics_len", &self.metrics.len())
            .field("overview_pours", &self.overview.pours.len())
            .finish()
    }
}

/// View-scoped Pour Inspector panel state (purely local; never persisted or recorded in undo).
#[derive(Debug)]
pub(crate) struct State {
    pub(crate) open: bool,
    pub(crate) collapsed: bool,
    pub(crate) rect: Rect,
    pub(crate) overview_rect: Rect,
    pub(crate) highlighted: Option<PourKey>,
    pub(crate) rows: Vec<PourRow>,
    cache: Option<Cache>,
}

impl Default for State {
    fn default() -> Self {
        Self { open: false, collapsed: false, rect: Rect::NOTHING, overview_rect: Rect::NOTHING, highlighted: None, rows: Vec::new(), cache: None }
    }
}

impl State {
    /// Toggle panel visibility. Closing clears the temporary canvas highlight.
    pub(crate) fn set_open(&mut self, open: bool) {
        self.open = open;
        if !open {
            self.highlighted = None;
            self.rect = Rect::NOTHING;
            self.overview_rect = Rect::NOTHING;
        }
    }

    /// The currently highlighted pour while the panel is open, or `None` when closed.
    pub(crate) fn active_highlight(&self) -> Option<PourKey> {
        self.open.then_some(self.highlighted).flatten()
    }

    /// Move the highlight to the next (`forward = true`) or previous (`forward = false`) pour,
    /// wrapping around the table. Returns `true` when the highlighted pour changed.
    pub(crate) fn step(&mut self, forward: bool) -> bool {
        let len = self.rows.len();
        if len == 0 {
            let changed = self.highlighted.take().is_some();
            return changed;
        }
        let next = match self.highlighted.and_then(|key| self.rows.iter().position(|row| row.key == key)) {
            None => {
                if forward {
                    0
                } else {
                    len - 1
                }
            }
            Some(index) => {
                if forward {
                    (index + 1) % len
                } else {
                    (index + len - 1) % len
                }
            }
        };
        let target = Some(self.rows[next].key);
        let changed = self.highlighted != target;
        self.highlighted = target;
        changed
    }

    /// Refresh cached fill metrics and rebuild display rows from the current board snapshot.
    /// Never mutates project state or schedules fill work.
    pub(crate) fn refresh(&mut self, view: BoardView<'_>, revision: u64, appearance: &board_appearance::Appearance) -> FillState {
        let fill_enabled = view.zone_fill_enabled();
        let filled = view.filled_zones();
        let ready_fill = match &filled {
            Some(Ok(fill)) if fill_enabled => Some(fill.clone()),
            _ => None,
        };
        let same_cache = self.cache.as_ref().is_some_and(|cache| {
            cache.target == view.target
                && cache.revision == revision
                && cache.fill_enabled == fill_enabled
                && match (&cache.fill, &ready_fill) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => matches!((&cache.fill_state, &filled), (FillState::Unfilled, _) | (FillState::Pending, None)),
                    _ => false,
                }
        });
        if !same_cache {
            let mut net_names = BTreeMap::new();
            if let Ok(rows) = view.inspect_zone_nets() {
                for choice in net_choices(&rows) {
                    if let Some(id) = choice.id {
                        net_names.insert(id, choice.label);
                    }
                }
            }
            let (fill_state, metrics) = if !fill_enabled {
                (FillState::Unfilled, BTreeMap::new())
            } else {
                match &filled {
                    None => (FillState::Pending, BTreeMap::new()),
                    Some(Err(message)) => (FillState::Unavailable(message.clone()), BTreeMap::new()),
                    Some(Ok(fill)) => match summarize_fill(view, fill) {
                        Ok(list) => {
                            let map = list.into_iter().map(|item| (PourKey { zone: item.id, layer: item.layer }, item)).collect();
                            (FillState::Ready, map)
                        }
                        Err(message) => (FillState::Unavailable(message), BTreeMap::new()),
                    },
                }
            };
            let overview = build_overview_cache(view, ready_fill.as_deref());
            self.cache = Some(Cache { target: view.target, revision, fill_enabled, fill: ready_fill, fill_state, net_names, metrics, overview });
        }

        let cache = match self.cache.as_ref() {
            Some(cache) => cache,
            None => return FillState::Pending,
        };
        let copper_layers: Vec<_> = view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper).collect();
        let mut rows: Vec<(usize, PourRow)> = Vec::new();
        for zone in view.zones() {
            let net = cache.net_names.get(&zone.net).cloned().unwrap_or_else(|| board_appearance::unnamed_net(zone.net));
            for (stack_index, layer) in copper_layers.iter().enumerate() {
                if !zone.on_layer(layer.id) {
                    continue;
                }
                let key = PourKey { zone: zone.id, layer: layer.id };
                let metrics = cache.metrics.get(&key);
                rows.push((
                    stack_index,
                    PourRow {
                        key,
                        net_id: zone.net,
                        net: net.clone(),
                        layer: layer.name.clone(),
                        layer_color: appearance.color(view, layer),
                        priority: zone.options.priority,
                        pieces: metrics.map(|m| m.islands),
                        coverage_percent: metrics.map(|m| m.coverage_percent),
                        stitching_vias: metrics.map(|m| m.stitching_vias),
                    },
                ));
            }
        }
        rows.sort_by_key(|(stack_index, row)| (*stack_index, Reverse(row.priority), row.key.zone));
        self.rows = rows.into_iter().map(|(_, row)| row).collect();
        if let Some(current) = self.highlighted
            && !self.rows.iter().any(|row| row.key == current)
        {
            self.highlighted = None;
        }
        cache.fill_state.clone()
    }

    /// Render the Pour Inspector through its own panel, docked in `dock` or floating over
    /// `canvas`, and handle Up/Down arrow-key pour stepping.
    /// Consuming Up/Down here runs before the board pane's nudge handler, so stepping never
    /// nudges selected footprints or copper and never mutates the board.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        panel: &mut workspace::panels::Panel,
        canvas: Rect,
        dock: Rect,
        view_id: ViewId,
        view: BoardView<'_>,
        revision: u64,
        appearance: &board_appearance::Appearance,
        viewport: Option<Rect>,
        mirrored: bool,
        enabled: bool,
    ) -> (Rect, Option<Point>) {
        if !self.open {
            self.rect = Rect::NOTHING;
            self.overview_rect = Rect::NOTHING;
            return (Rect::NOTHING, None);
        }
        let fill_state = self.refresh(view, revision, appearance);
        let (rect, request) = self.show_card(ui, panel, canvas, dock, view_id, &fill_state, viewport, mirrored, enabled);
        let center = request.and_then(|key| {
            let zone = view.zones().iter().find(|zone| zone.id == key.zone)?;
            let fill = self.cache.as_ref()?.fill.as_ref();
            let filled = fill.and_then(|fill| fill.zones.iter().find(|z| z.id == key.zone && z.layer == key.layer));
            pour_center(zone, filled)
        });
        (rect, center)
    }

    /// The shared panel owns floating size and docked width. The dock supplies the remaining height.
    /// An enabled, expanded list handles plain Up/Down when no popup or other editor owns the keys.
    /// Either close button clears the inspector and discards pending centering for this frame.
    #[allow(clippy::too_many_arguments)]
    fn show_card(
        &mut self,
        ui: &mut Ui,
        panel: &mut workspace::panels::Panel,
        canvas: Rect,
        dock: Rect,
        view_id: ViewId,
        fill_state: &FillState,
        viewport: Option<Rect>,
        mirrored: bool,
        enabled: bool,
    ) -> (Rect, Option<PourKey>) {
        let row_id = |key: PourKey| Id::unique(("pour_inspector_row", view_id.0, key.zone, key.layer));
        let focused = ui.memory(|memory| memory.focused());
        let row_focused = focused.is_some_and(|id| self.rows.iter().any(|row| row_id(row.key) == id));
        let mut stepped = false;
        if enabled
            && !self.collapsed
            && !self.rows.is_empty()
            && (row_focused || !ui.ctx().egui_wants_keyboard_input())
            && !egui::Popup::is_any_open(ui.ctx())
        {
            let steps = ui.input_mut(consume_vertical_steps);
            if !steps.is_empty() {
                // egui queues navigation before we consume the keys, even on a newly focused row.
                ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
            }
            for forward in steps {
                stepped |= self.step(forward);
            }
        }

        let scope = format!("pour_inspector:{}", view_id.0);
        // The overview and row list grow with the panel; the user sets its size.
        let height = panel.resizable_height(canvas, dock);
        let width = (canvas.width() * 0.4).clamp(240.0, chrome::CARD_WIDTH);
        let mut clicked_row: Option<PourKey> = None;
        let mut close_clicked = false;
        let mut overview_rect = Rect::NOTHING;
        let mut center_request = None;
        let (rect, toggle, header_close) = ui
            .add_enabled_ui(enabled, |ui| {
                let id = Id::unique(("pour_inspector", view_id.0));
                let alias = format!("{scope}:collapse");
                panel.show_resizable_with_alias(ui, id, "Pour Inspector", canvas, dock, self.collapsed, width, Some(&alias), |ui| {
                    if self.rows.is_empty() {
                        ui.label(shell::dim("No copper pours on this board."));
                    } else {
                        match fill_state {
                            FillState::Ready => {}
                            FillState::Pending => {
                                ui.label(shell::dim("Copper fill pending — metrics will update when fill finishes."));
                            }
                            FillState::Unfilled => {
                                ui.label(shell::dim("Copper pours are unfilled. Use Pour copper to calculate fill metrics."));
                            }
                            FillState::Unavailable(message) => {
                                ui.label(shell::error(format!("Fill unavailable: {message}")));
                            }
                        }
                        let mut overview_shown_height = 0.0_f32;
                        if let Some(overview) = self.cache.as_ref().map(|c| &c.overview).filter(|ov| ov.bounds.is_finite()) {
                            let row_colors: BTreeMap<PourKey, Color32> = self.rows.iter().map(|r| (r.key, r.layer_color)).collect();
                            let colors: Vec<Color32> =
                                overview.pour_keys.iter().map(|key| row_colors.get(key).copied().unwrap_or(Color32::TRANSPARENT)).collect();
                            let highlighted_index = self.highlighted.and_then(|key| overview.pour_keys.iter().position(|k| *k == key));
                            let highlighted_row = self.highlighted.and_then(|key| self.rows.iter().find(|r| r.key == key));
                            let highlighted_label = highlighted_row.map(|r| (r.net.as_str(), r.layer.as_str(), r.layer_color));
                            let accessible = match highlighted_row {
                                Some(row) => format!("Board overview: highlighting {} on {}", row.net, row.layer),
                                None => "Board overview: no pour selected".to_owned(),
                            };
                            // A taller panel gives the overview more room, up to its own width,
                            // while leaving space for the table below.
                            let overview_height = (height * 0.4).min(ui.available_width()).min(height - 240.0).max(84.0);
                            let ov_data = chrome::Overview {
                                bounds: overview.bounds,
                                outlines: &overview.outlines,
                                pours: &overview.pours,
                                colors: &colors,
                                highlighted: highlighted_index,
                                highlighted_label,
                                viewport,
                                mirrored,
                            };
                            let ov_handle = format!("{scope}:overview");
                            let ov_response = chrome::overview(
                                ui,
                                Id::unique(("pour_inspector_overview", view_id.0)),
                                overview_height,
                                &ov_data,
                                &accessible,
                                Some(&ov_handle),
                            );
                            overview_rect = ov_response.rect;
                            if enabled && ov_response.clicked() {
                                center_request = self.highlighted;
                                ov_response.surrender_focus();
                            }
                            overview_shown_height = overview_height;
                            ui.add_space(4.0);
                        }
                        chrome::header(ui);
                        let mut show_rows = |ui: &mut Ui| {
                            for row in &self.rows {
                                let highlighted = self.highlighted == Some(row.key);
                                let pieces_text = chrome::format_count(row.pieces);
                                let cov_text = row.coverage_percent.map_or_else(|| "—".to_owned(), chrome::format_coverage);
                                let vias_text = chrome::format_count(row.stitching_vias);
                                let accessible = format!(
                                    "Pour {} on {} priority {} pieces {} coverage {} stitching vias {}",
                                    row.net, row.layer, row.priority, pieces_text, cov_text, vias_text
                                );
                                let handle = format!("{scope}:row:{}:{}", row.key.zone, row.key.layer);
                                let response = chrome::row(
                                    ui,
                                    row_id(row.key),
                                    &chrome::Row {
                                        net: &row.net,
                                        layer: &row.layer,
                                        layer_color: row.layer_color,
                                        priority: row.priority,
                                        pieces: row.pieces,
                                        coverage_percent: row.coverage_percent,
                                        stitching_vias: row.stitching_vias,
                                        highlighted,
                                    },
                                    &accessible,
                                    Some(&handle),
                                );
                                if highlighted && stepped {
                                    response.scroll_to_me(None);
                                    if row_focused {
                                        response.request_focus();
                                    }
                                }
                                if response.has_focus() {
                                    let filter = egui::EventFilter { vertical_arrows: true, ..Default::default() };
                                    ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
                                }
                                if response.clicked() {
                                    clicked_row = Some(row.key);
                                }
                            }
                        };
                        let rows_max_height = (height - overview_shown_height - 160.0).max(72.0);
                        let rows_needed = self.rows.len() as f32 * 26.0 + 4.0;
                        if overview_shown_height > 0.0 && rows_needed > rows_max_height {
                            egui::ScrollArea::vertical()
                                .id_salt(("pour_inspector_rows", view_id.0))
                                .max_height(rows_max_height)
                                .min_scrolled_height(0.0)
                                .auto_shrink([false, true])
                                .show(ui, show_rows);
                        } else {
                            show_rows(ui);
                        }
                        ui.add_space(4.0);
                        ui.label(shell::dim("Use Up/Down arrows to step through pours on the canvas."));
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if controls::named_button(ui, true, "Close", format!("{scope}:close")).clicked() {
                            close_clicked = true;
                        }
                    });
                })
            })
            .inner;
        if enabled && toggle {
            self.collapsed = !self.collapsed;
        }
        if enabled && let Some(key) = clicked_row {
            self.highlighted = Some(key);
        }
        if enabled && (close_clicked || header_close) {
            self.set_open(false);
            return (Rect::NOTHING, None);
        }
        self.rect = rect;
        self.overview_rect = if self.collapsed { Rect::NOTHING } else { overview_rect };
        (rect, center_request)
    }
}

/// Remove every Pour Inspector-owned unmodified vertical arrow press from `input` in event order
/// and return its step direction (`true` for Down, `false` for Up). Modified arrow chords
/// (`Shift`, `Alt`, `Ctrl`/`Cmd`, and combinations), unrelated events, and key releases stay in
/// `input.events`.
fn consume_vertical_steps(input: &mut egui::InputState) -> Vec<bool> {
    let mut steps = Vec::new();
    input.events.retain(|event| {
        if let Event::Key { key: key @ (Key::ArrowDown | Key::ArrowUp), pressed: true, modifiers, .. } = *event
            && modifiers.is_none()
        {
            steps.push(key == Key::ArrowDown);
            return false;
        }
        true
    });
    steps
}

impl crate::PcbApp {
    /// Draw the active board's Pour Inspector in its dock or floating within the canvas.
    pub(crate) fn pour_inspector_panel(&mut self, ui: &mut Ui, canvas: Rect, dock: Rect) -> Rect {
        let enabled = ui.is_enabled()
            && matches!(self.dialog, crate::Dialog::None)
            && !self.parts.is_modal()
            && !self.project_action_pending()
            && !self.files.busy();
        let Some(project) = self.session.snapshot() else {
            return Rect::NOTHING;
        };
        let revision = self.session.revision();
        let view_id = self.views.active.id();
        let Some(board) = self.views.active.board.target.and_then(|target| project.board_view(target)) else {
            return Rect::NOTHING;
        };
        let viewport = self.views.active.camera.visible_bounds_nm().map(|[min, max]| Rect::from_min_max(nm_point_to_mm(min), nm_point_to_mm(max)));
        let mirrored = self.views.active.camera.mirrored();
        let view = &mut self.views.active;
        let panel = &mut view.panels[crate::workspace_panels::POURS];
        // The overview grows with the panel, so it takes its share of the column rather than
        // asking for the height it has now.
        panel.want_full_height();
        let (rect, center) =
            view.board.pour_inspector.show(ui, panel, canvas, dock, view_id, board, revision, &self.board_appearance, viewport, mirrored, enabled);
        if let Some(point) = center {
            view.camera.request_center(point);
            ui.ctx().request_repaint();
        }
        rect
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::PcbApp;
    use egui::{Modifiers, accesskit::Toggled};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use pcbcraft_engine::{
        ADD_DRAWING, ADD_TRACKS, ADD_VIA, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL,
        board::{
            fill::{INSPECT_FILL, REFILL_ZONES},
            setup::LayerPurpose,
            update::INITIALIZE_BASELINE,
            zones::{ADD_ZONE, Connection, Options},
        },
        persistence::encode_documents,
        schematic::Point,
    };
    use serde_json::json;

    fn dummy_row(index: u128) -> PourRow {
        PourRow {
            key: PourKey { zone: Uuid::from_u128(index), layer: Uuid::from_u128(100) },
            net_id: Uuid::from_u128(200 + index),
            net: format!("NET_{index}"),
            layer: "Top".to_owned(),
            layer_color: Color32::RED,
            priority: index as u16,
            pieces: Some(1),
            coverage_percent: Some(100.0),
            stitching_vias: Some(0),
        }
    }

    fn inspector_card() -> Harness<'static, State> {
        let state = State { open: true, rows: (1..=30).map(dummy_row).collect(), ..Default::default() };
        Harness::builder().with_context_setup(pcbcraft_chrome::install).with_max_steps(64).with_size(egui::vec2(600.0, 300.0)).build_ui_state(
            |ui, state: &mut State| {
                let area = ui.available_rect_before_wrap();
                let mut panel = workspace::panels::Panel::new(workspace::panels::Position::Right);
                panel.want_full_height();
                state.show_card(ui, &mut panel, area, area, ViewId(1), &FillState::Ready, None, false, true);
            },
            state,
        )
    }

    #[test]
    fn pour_inspector_tab_enter_then_down_advances_focused_row() {
        let mut h = inspector_card();
        h.run();
        h.get_by_label_contains("Pour NET_1 on").focus();
        h.run();
        h.key_press(Key::Tab);
        h.run();
        assert!(h.get_by_label_contains("Pour NET_2 on").is_focused());
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().active_highlight(), Some(dummy_row(2).key));
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().active_highlight(), Some(dummy_row(3).key));
        assert!(h.get_by_label_contains("Pour NET_3 on").is_focused());

        h.get_by_label("Close").focus();
        h.run();
        assert!(h.get_by_label("Close").is_focused());
        h.key_press(Key::ArrowUp);
        h.run();
        assert_eq!(h.state().active_highlight(), Some(dummy_row(3).key));
    }

    #[test]
    fn pour_inspector_consecutive_arrows_keep_focus_on_highlight() {
        let mut h = inspector_card();
        h.run();
        h.get_by_label_contains("Pour NET_1 on").focus();
        h.run();
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().active_highlight(), Some(dummy_row(1).key));

        for (key, index) in [(Key::ArrowDown, 2), (Key::ArrowDown, 3), (Key::ArrowUp, 2), (Key::ArrowUp, 1)] {
            for pressed in [true, false] {
                h.input_mut().events.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
            }
            // Advance exactly one frame so the new row has no idle frame to lock focus.
            h.step();
            assert_eq!(h.state().active_highlight(), Some(dummy_row(index).key));
            assert!(h.get_by_label_contains(&format!("Pour NET_{index} on")).is_focused());
        }
    }

    #[test]
    fn pour_inspector_reveals_last_row_once_on_up() {
        let mut h = inspector_card();
        h.run();
        let last = "Pour NET_30 on";
        assert!(h.get_by_label_contains(last).rect().top() > h.state().rect.bottom());
        h.key_press(Key::ArrowUp);
        h.run();
        assert_eq!(h.state().active_highlight(), Some(dummy_row(30).key));
        assert!(h.state().rect.contains(h.get_by_label_contains(last).rect().center()));
        // Wrapping back to the first row must also move the viewport.
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().active_highlight(), Some(dummy_row(1).key));
        assert!(h.state().rect.contains(h.get_by_label_contains("Pour NET_1 on").rect().center()));
        h.key_press(Key::ArrowUp);
        h.run();
        assert!(h.state().rect.contains(h.get_by_label_contains(last).rect().center()));

        h.get_by_label_contains("Pour NET_1 on").scroll_to_me();
        h.run();
        assert!(h.get_by_label_contains(last).rect().top() > h.state().rect.bottom());
        assert_eq!(h.state().active_highlight(), Some(dummy_row(30).key));
    }

    /// Stepping covers empty, single-row, multi-row, None-start, wrap-around and stale keys.
    #[test]
    fn step_handles_all_list_states_and_wraps() {
        let mut state = State::default();
        assert!(!state.step(true));
        assert!(!state.step(false));
        assert_eq!(state.highlighted, None);

        state.rows = vec![dummy_row(1)];
        assert!(state.step(true));
        assert_eq!(state.highlighted, Some(state.rows[0].key));
        assert!(!state.step(true));
        assert!(!state.step(false));

        state.highlighted = None;
        state.rows = vec![dummy_row(1), dummy_row(2), dummy_row(3)];
        assert!(state.step(false));
        assert_eq!(state.highlighted, Some(state.rows[2].key), "Up from None selects last pour");
        assert!(state.step(true));
        assert_eq!(state.highlighted, Some(state.rows[0].key), "Down from last wraps to first");
        assert!(state.step(true));
        assert_eq!(state.highlighted, Some(state.rows[1].key));
        assert!(state.step(false));
        assert_eq!(state.highlighted, Some(state.rows[0].key));
        assert!(state.step(false));
        assert_eq!(state.highlighted, Some(state.rows[2].key), "Up from first wraps to last");

        // Stale highlight recovers cleanly on next step.
        state.highlighted = Some(PourKey { zone: Uuid::from_u128(999), layer: Uuid::from_u128(100) });
        assert!(state.step(true));
        assert_eq!(state.highlighted, Some(state.rows[0].key));
    }

    /// Build a board app fixture with one copper layer holding two pours:
    /// - Pour A (priority 10, 20 x 16 mm = 320 mm^2) split into 3 pieces by a single U-shaped track
    ///   (cut area = 2 * 0.8 * 16 = 25.6 mm^2 -> 92.0% coverage) with 2 stitching vias inside and 1 outside.
    /// - Pour B (priority 5, 14 x 16 mm = 224 mm^2) unsplit (100.0% coverage) with 1 stitching via.
    pub(crate) fn two_pour_three_piece_fixture() -> (Harness<'static, PcbApp>, Uuid, Uuid, Uuid) {
        let mut app = PcbApp::default();
        app.parts.set_repeat(false);
        for view in app.views.all_mut() {
            view.filters_open = false;
        }
        let mut h =
            Harness::builder().with_max_steps(64).with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let edit = |h: &mut Harness<'_, PcbApp>, cmd: &str, mut params: serde_json::Value| {
            params["expected_revision"] = json!(h.state().session.revision());
            h.state_mut().run(cmd, &params);
            assert!(h.state().message.is_none(), "{cmd}: {:?}", h.state().message);
        };
        h.state_mut().run("project.new", &json!({"create_board":true}));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        let mut symbols = Vec::new();
        for i in 0..2_i64 {
            edit(&mut h, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":i * 10_000_000,"y_nm":0}));
            let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
            edit(
                &mut h,
                PLACE_FOOTPRINT,
                json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":5_000_000 + i * 25_000_000,"y_nm":25_000_000}),
            );
            symbols.push(symbol);
        }
        for terminal in ["1", "2"] {
            edit(&mut h, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":terminal},"to":{"symbol":symbols[1],"terminal":terminal}}));
        }
        edit(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
        edit(&mut h, INITIALIZE_BASELINE, json!({}));

        let (top, outline_layer, target_a, target_b) = {
            let p = h.state().session.project().unwrap();
            let v = p.board_view(p.board_target().unwrap()).unwrap();
            let top = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
            let outline = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
            let registry = p.inspect_net_registry().unwrap();
            let nets = registry["nets"].as_array().unwrap();
            assert!(nets.len() >= 2);
            (top, outline, json!({"kind":"derived","anchor":nets[0]["anchor"]}), json!({"kind":"derived","anchor":nets[1]["anchor"]}))
        };
        let board_rect = [[0, 0], [40_000_000, 0], [40_000_000, 30_000_000], [0, 30_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        edit(&mut h, ADD_DRAWING, json!({"layer":outline_layer,"points":board_rect,"closed":true}));

        let pour_a = [[2_000_000, 2_000_000], [22_000_000, 2_000_000], [22_000_000, 18_000_000], [2_000_000, 18_000_000]]
            .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        let options_a = Options { connection: Connection::Solid, priority: 10, clearance_nm: Some(200_000), ..Options::default() };
        edit(&mut h, ADD_ZONE, json!({"layer":top,"target":target_a,"points":pour_a,"options":options_a}));
        let zone_a = {
            let p = h.state().session.project().unwrap();
            p.board_view(p.board_target().unwrap()).unwrap().zones().last().unwrap().id
        };

        let split_track = [[8_000_000, 1_000_000], [8_000_000, 19_000_000], [16_000_000, 19_000_000], [16_000_000, 1_000_000]]
            .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        edit(&mut h, ADD_TRACKS, json!({"layer":top,"points":split_track,"width_nm":400_000}));

        for [x_nm, y_nm] in [[5_000_000, 10_000_000], [12_000_000, 10_000_000], [12_000_000, 22_000_000]] {
            edit(&mut h, ADD_VIA, json!({"at":{"x_nm":x_nm,"y_nm":y_nm},"target":target_a}));
        }

        let pour_b = [[24_000_000, 2_000_000], [38_000_000, 2_000_000], [38_000_000, 18_000_000], [24_000_000, 18_000_000]]
            .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        let options_b = Options { connection: Connection::Solid, priority: 5, clearance_nm: Some(200_000), ..Options::default() };
        edit(&mut h, ADD_ZONE, json!({"layer":top,"target":target_b,"points":pour_b,"options":options_b}));
        let zone_b = {
            let p = h.state().session.project().unwrap();
            p.board_view(p.board_target().unwrap()).unwrap().zones().iter().find(|z| z.id != zone_a).unwrap().id
        };
        edit(&mut h, ADD_VIA, json!({"at":{"x_nm":31_000_000,"y_nm":10_000_000},"target":target_b}));

        assert_eq!(h.state_mut().session.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
        h.run();
        crate::tests::click(&mut h, "Choose workspace");
        crate::tests::click(&mut h, "PCB Layout");
        h.query_all_by_label("Fit board").next().unwrap().click();
        h.run();
        (h, top, zone_a, zone_b)
    }

    /// Collect bounding boxes of Pour Inspector highlight rings painted on the PCB canvas.
    pub(crate) fn painted_pour_highlights(h: &Harness<'_, PcbApp>) -> Vec<Rect> {
        let canvas = h.get_by_label("PCB canvas").rect();
        h.output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Path(path) if clipped.clip_rect == canvas && path.closed && (path.stroke.width - 2.2).abs() < 0.01 => {
                    Some(Rect::from_points(&path.points))
                }
                _ => None,
            })
            .collect()
    }

    /// End-to-end fixture test for Pour Inspector table columns, metrics parity with
    /// `pcb.inspect_zone_fill`, Up/Down arrow-key canvas highlight stepping without nudging
    /// selected footprints, and byte-for-byte unchanged board files.
    #[test]
    fn pour_inspector_displays_metrics_steps_highlights_and_never_mutates_board() {
        let (mut h, top, zone_a, zone_b) = two_pour_three_piece_fixture();
        let revision = h.state().session.revision();
        let undo_before = h.state().session.available("edit.undo");
        let dirty_before = h.state().files.dirty(&h.state().session);
        let docs_before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

        // Single source of truth: read-only engine inspection report.
        let engine_report = h.state_mut().session.execute(INSPECT_FILL, &json!({})).unwrap();
        let engine_zones = engine_report["zone_fill"]["result"]["zones"].as_array().unwrap();
        assert_eq!(engine_zones.len(), 2);

        // Open Pour Inspector via the View -> Panels -> Pours ribbon toggle.
        crate::tests::click_tab(&mut h, "View");
        crate::tests::click_ribbon(&mut h, "Toggle Pour Inspector", "Panels", "Pours");
        assert!(h.state().views.active.board.pour_inspector.open);
        assert!(h.state().views.active.board.pour_inspector.rect.is_positive());
        assert!(painted_pour_highlights(&h).is_empty(), "no pour highlighted before stepping");

        // Verify Pour Inspector table rows match engine metrics and analytic expectations.
        let rows = h.state().views.active.board.pour_inspector.rows.clone();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key, PourKey { zone: zone_a, layer: top });
        assert_eq!(rows[0].priority, 10);
        assert_eq!(rows[0].pieces, Some(3));
        assert_eq!(rows[0].stitching_vias, Some(2));
        let cov_a = rows[0].coverage_percent.unwrap();
        assert!((cov_a - 92.0).abs() <= 0.1, "expected ~92.0% coverage, got {cov_a}");

        assert_eq!(rows[1].key, PourKey { zone: zone_b, layer: top });
        assert_eq!(rows[1].priority, 5);
        assert_eq!(rows[1].pieces, Some(1));
        assert_eq!(rows[1].stitching_vias, Some(1));
        let cov_b = rows[1].coverage_percent.unwrap();
        assert!((cov_b - 100.0).abs() <= 0.1, "expected ~100.0% coverage, got {cov_b}");

        for row in &rows {
            let api_row = engine_zones.iter().find(|z| z["id"] == json!(row.key.zone)).unwrap();
            assert_eq!(api_row["islands"].as_u64().unwrap() as usize, row.pieces.unwrap());
            assert_eq!(api_row["stitching_vias"].as_u64().unwrap() as usize, row.stitching_vias.unwrap());
            assert_eq!(api_row["priority"].as_u64().unwrap() as u16, row.priority);
            assert!((api_row["coverage_percent"].as_f64().unwrap() - row.coverage_percent.unwrap()).abs() < 1e-9);
        }

        // Verify accessible row labels expose the exact formatted column values.
        let label_a =
            format!("Pour {} on {} priority 10 pieces 3 coverage {} stitching vias 2", rows[0].net, rows[0].layer, chrome::format_coverage(cov_a));
        let label_b =
            format!("Pour {} on {} priority 5 pieces 1 coverage {} stitching vias 1", rows[1].net, rows[1].layer, chrome::format_coverage(cov_b));
        assert_eq!(h.get_by_label(&label_a).accesskit_node().toggled(), Some(Toggled::False));
        assert_eq!(h.get_by_label(&label_b).accesskit_node().toggled(), Some(Toggled::False));
        assert!(!h.get_by_label(&label_a).accesskit_node().is_disabled());
        assert!(!h.get_by_label(&label_b).accesskit_node().is_disabled());

        // Select a footprint on the board and hover an uncovered point on the PCB canvas so
        // `board_nudge` is genuinely armed and would move copper unless Pour Inspector consumes
        // Up/Down first.
        let (fp_id, fp_pos_before) = {
            let p = h.state().session.project().unwrap();
            let fp = p.board_view(p.board_target().unwrap()).unwrap().footprints().next().unwrap();
            (fp.id.clone(), fp.position)
        };
        let fp_pos = |h: &Harness<'_, PcbApp>| {
            let p = h.state().session.project().unwrap();
            p.board_view(p.board_target().unwrap()).unwrap().footprints().find(|f| f.id == fp_id).unwrap().position
        };
        h.state_mut().views.active.board.selection.insert(fp_id.clone());
        let canvas_rect = h.get_by_label("PCB canvas").rect();
        let main = h.state().views.main;
        let covered_cards: Vec<Rect> = h
            .state()
            .views
            .hosts
            .get(&main)
            .map(|host| host.workspace_cards.iter().chain(&host.navigation_bars).copied().collect())
            .unwrap_or_default();
        let canvas_point = [
            canvas_rect.center(),
            egui::pos2(canvas_rect.left() + canvas_rect.width() * 0.35, canvas_rect.center().y),
            egui::pos2(canvas_rect.center().x, canvas_rect.bottom() - 96.0),
        ]
        .into_iter()
        .find(|point| canvas_rect.contains(*point) && !covered_cards.iter().any(|card| card.contains(*point)))
        .expect("expected an uncovered point inside PCB canvas");
        assert!(!h.state().views.active.board.pour_inspector.rect.contains(canvas_point));
        h.hover_at(canvas_point);
        h.run();

        // Step Down -> highlights Pour A on canvas.
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));
        assert_eq!(h.get_by_label(&label_a).accesskit_node().toggled(), Some(Toggled::True));
        assert_eq!(h.get_by_label(&label_b).accesskit_node().toggled(), Some(Toggled::False));
        let highlights_a = painted_pour_highlights(&h);
        assert_eq!(highlights_a.len(), 1, "Pour A highlight outline should be painted on the canvas");

        // Step Down -> highlights Pour B on canvas (positioned to the right of Pour A).
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_b, layer: top }));
        assert_eq!(h.get_by_label(&label_a).accesskit_node().toggled(), Some(Toggled::False));
        assert_eq!(h.get_by_label(&label_b).accesskit_node().toggled(), Some(Toggled::True));
        let highlights_b = painted_pour_highlights(&h);
        assert_eq!(highlights_b.len(), 1, "Pour B highlight outline should be painted on the canvas");
        assert!(
            highlights_b[0].center().x > highlights_a[0].center().x,
            "Pour B highlight ({:?}) must paint to the right of Pour A highlight ({:?})",
            highlights_b[0],
            highlights_a[0]
        );

        // Step Up -> returns highlight to Pour A.
        h.key_press(Key::ArrowUp);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));
        assert_eq!(painted_pour_highlights(&h), highlights_a);

        // Step Up from first -> wraps to Pour B.
        h.key_press(Key::ArrowUp);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_b, layer: top }));
        assert_eq!(painted_pour_highlights(&h), highlights_b);

        // Verify the selected footprint did not move while stepping pours with Up/Down.
        assert_eq!(fp_pos(&h), fp_pos_before);

        // Raw single-frame batches: mixed-direction (Down+Up, Up+Down) and multi-press
        // same-direction (Down+Down, Up+Up) must all be consumed in event order without leaking
        // any press to `board_nudge` or coalescing multiple presses into one step.
        let assert_unchanged = |h: &Harness<'_, PcbApp>| {
            assert_eq!(fp_pos(h), fp_pos_before);
            assert_eq!(h.state().session.revision(), revision);
            assert_eq!(h.state().session.available("edit.undo"), undo_before);
            assert_eq!(h.state().files.dirty(&h.state().session), dirty_before);
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), docs_before);
        };
        let send_batch = |h: &mut Harness<'_, PcbApp>, keys: &[(Key, bool)]| {
            for &(key, pressed) in keys {
                h.input_mut().events.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
            }
            h.run();
        };

        // Reset highlight to None so Down+Up (None -> A -> B) and Up+Down (None -> B -> A)
        // produce distinct ordered final rows.
        h.state_mut().views.active.board.pour_inspector.set_open(false);
        h.run();
        h.state_mut().views.active.board.pour_inspector.set_open(true);
        h.hover_at(canvas_point);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), None);

        // Single-frame Down+Up rollover: None -> Pour A -> Pour B, with zero board mutation.
        send_batch(&mut h, &[(Key::ArrowDown, true), (Key::ArrowUp, true), (Key::ArrowDown, false), (Key::ArrowUp, false)]);
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_b, layer: top }));
        assert_eq!(painted_pour_highlights(&h), highlights_b);
        assert_unchanged(&h);

        // Reset highlight to None, then single-frame Up+Down: None -> Pour B -> Pour A.
        h.state_mut().views.active.board.pour_inspector.set_open(false);
        h.run();
        h.state_mut().views.active.board.pour_inspector.set_open(true);
        h.hover_at(canvas_point);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), None);

        send_batch(&mut h, &[(Key::ArrowUp, true), (Key::ArrowUp, false), (Key::ArrowDown, true), (Key::ArrowDown, false)]);
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));
        assert_eq!(painted_pour_highlights(&h), highlights_a);
        assert_unchanged(&h);

        // Single-frame Down+Down from Pour A: A -> B -> A (not coalesced into a single step to B).
        send_batch(&mut h, &[(Key::ArrowDown, true), (Key::ArrowDown, false), (Key::ArrowDown, true), (Key::ArrowDown, false)]);
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));
        assert_eq!(painted_pour_highlights(&h), highlights_a);
        assert_unchanged(&h);

        // Single-frame Down+Down from None: None -> A -> B (not coalesced into a single step to A).
        h.state_mut().views.active.board.pour_inspector.set_open(false);
        h.run();
        h.state_mut().views.active.board.pour_inspector.set_open(true);
        h.hover_at(canvas_point);
        h.run();
        send_batch(&mut h, &[(Key::ArrowDown, true), (Key::ArrowDown, false), (Key::ArrowDown, true), (Key::ArrowDown, false)]);
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_b, layer: top }));
        assert_eq!(painted_pour_highlights(&h), highlights_b);
        assert_unchanged(&h);

        // Single-frame Up+Up from Pour B: B -> A -> B (not coalesced into a single step to A).
        send_batch(&mut h, &[(Key::ArrowUp, true), (Key::ArrowUp, false), (Key::ArrowUp, true), (Key::ArrowUp, false)]);
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_b, layer: top }));
        assert_eq!(painted_pour_highlights(&h), highlights_b);
        assert_unchanged(&h);

        // Modal Parts Catalog disables Pour Inspector rows (including accessible state) and stops
        // Up/Down stepping even while `Dialog::None`.
        let ctx = h.ctx.clone();
        h.state_mut().parts.set_compact(&ctx, false);
        h.run();
        assert!(h.state().parts.is_modal());
        assert!(matches!(h.state().dialog, crate::Dialog::None));
        assert!(h.get_by_label(&label_a).accesskit_node().is_disabled());
        assert!(h.get_by_label(&label_b).accesskit_node().is_disabled());
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_b, layer: top }));
        assert_eq!(fp_pos(&h), fp_pos_before);
        h.state_mut().parts.close(&ctx);
        h.run();
        assert!(!h.state().parts.is_modal());
        assert!(!h.get_by_label(&label_a).accesskit_node().is_disabled());

        // Collapsing Pour Inspector must persist across subsequent frames and stop Up/Down from
        // stepping pours while collapsed.
        h.state_mut().views.active.board.selection.clear();
        h.get_by_label("Collapse Pour Inspector").click();
        h.run();
        h.run();
        assert!(h.state().views.active.board.pour_inspector.collapsed, "collapsed state must persist across frames");
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(
            h.state().views.active.board.pour_inspector.active_highlight(),
            Some(PourKey { zone: zone_b, layer: top }),
            "collapsed Pour Inspector must not step pours on Up/Down"
        );

        // Expanding Pour Inspector must also persist across frames and resume Up/Down stepping.
        h.get_by_label("Expand Pour Inspector").click();
        h.run();
        h.run();
        assert!(!h.state().views.active.board.pour_inspector.collapsed, "expanded state must persist across frames");
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));

        // Close Pour Inspector -> clears highlight on panel and canvas.
        h.get_by_label("Close").click();
        h.run();
        assert!(!h.state().views.active.board.pour_inspector.open);
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), None);
        assert!(painted_pour_highlights(&h).is_empty());

        // Board document, revision, undo history and dirty state are completely unchanged.
        assert_eq!(fp_pos(&h), fp_pos_before);
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(h.state().session.available("edit.undo"), undo_before);
        assert_eq!(h.state().files.dirty(&h.state().session), dirty_before);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), docs_before);

        // While Pour Inspector is expanded, modified vertical shortcuts (Shift+Up for ten-grid
        // nudge, Alt+Down for tenth-grid nudge, and Shift+Alt) must pass through untouched without
        // stepping the highlighted pour.
        let grid_nm = h.state().views.active.camera.snap_nm();
        h.state_mut().views.active.board.pour_inspector.set_open(true);
        h.state_mut().views.active.board.selection.insert(fp_id.clone());
        h.hover_at(canvas_point);
        h.run();
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));
        assert_eq!(fp_pos(&h), fp_pos_before);

        h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowUp);
        h.run();
        let after_shift_up = Point { x_nm: fp_pos_before.x_nm, y_nm: fp_pos_before.y_nm - 10 * grid_nm };
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));
        assert_eq!(fp_pos(&h), after_shift_up, "Shift+Up must invoke board_nudge ten-grid step");

        h.key_press_modifiers(Modifiers::ALT, Key::ArrowDown);
        h.run();
        let after_alt_down = Point { x_nm: after_shift_up.x_nm, y_nm: after_shift_up.y_nm + (grid_nm + 5) / 10 };
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));
        assert_eq!(fp_pos(&h), after_alt_down, "Alt+Down must invoke board_nudge tenth-grid step");

        h.key_press_modifiers(Modifiers::SHIFT | Modifiers::ALT, Key::ArrowDown);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));
        assert_eq!(fp_pos(&h), after_alt_down, "Shift+Alt+Down must neither step pours nor nudge");

        // Confirm `canvas_point` genuinely arms `board_nudge` for plain arrows when Pour Inspector
        // is collapsed: reopening and collapsing Pour Inspector yields ArrowDown to `board_nudge`,
        // moving the selected footprint without stepping the Pour Inspector highlight.
        let pos_before_collapsed_nudge = fp_pos(&h);
        h.state_mut().views.active.board.pour_inspector.set_open(false);
        h.run();
        h.state_mut().views.active.board.pour_inspector.set_open(true);
        h.run();
        h.get_by_label("Collapse Pour Inspector").click();
        h.run();
        h.run();
        assert!(h.state().views.active.board.pour_inspector.collapsed);
        h.state_mut().views.active.board.selection.insert(fp_id.clone());
        h.hover_at(canvas_point);
        h.run();
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), None);
        assert_ne!(fp_pos(&h), pos_before_collapsed_nudge, "collapsed Pour Inspector must yield ArrowDown to board_nudge");
    }

    /// When an enclosing `Ui` is disabled (such as behind a window, arrangement, or rule dialog
    /// where `Dialog::None` may still hold on the inspected host), `pour_inspector_panel` disables
    /// rows and refuses Up/Down stepping.
    #[test]
    fn pour_inspector_respects_disabled_parent_ui() {
        let (mut h, top, zone_a, _zone_b) = two_pour_three_piece_fixture();
        h.state_mut().views.active.board.pour_inspector.set_open(true);
        h.run();
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));
        let row = h.state().views.active.board.pour_inspector.rows[0].clone();
        let label_a = format!(
            "Pour {} on {} priority {} pieces {} coverage {} stitching vias {}",
            row.net,
            row.layer,
            row.priority,
            chrome::format_count(row.pieces),
            chrome::format_coverage(row.coverage_percent.unwrap()),
            chrome::format_count(row.stitching_vias)
        );
        let app = std::mem::take(h.state_mut());
        let mut disabled_harness =
            Harness::builder().with_context_setup(pcbcraft_chrome::install).with_max_steps(16).with_size(egui::vec2(1400.0, 900.0)).build_ui_state(
                |ui, app: &mut PcbApp| {
                    let area = ui.available_rect_before_wrap();
                    ui.add_enabled_ui(false, |ui| {
                        app.pour_inspector_panel(ui, area, area);
                    });
                },
                app,
            );
        disabled_harness.run();
        assert!(matches!(disabled_harness.state().dialog, crate::Dialog::None));
        assert!(!disabled_harness.state().parts.is_modal());
        assert!(disabled_harness.get_by_label(&label_a).accesskit_node().is_disabled());
        disabled_harness.key_press(Key::ArrowDown);
        disabled_harness.run();
        assert_eq!(
            disabled_harness.state().views.active.board.pour_inspector.active_highlight(),
            Some(PourKey { zone: zone_a, layer: top }),
            "disabled parent Ui must stop Up/Down stepping"
        );
    }

    /// Count filled-zone triangles painted on the PCB canvas matching `ink`.
    fn painted_fill_triangles(h: &Harness<'_, PcbApp>, ink: Color32) -> usize {
        let canvas = h.get_by_label("PCB canvas").rect();
        h.output()
            .shapes
            .iter()
            .filter(|shape| shape.clip_rect == canvas)
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh) if !mesh.vertices.is_empty() && mesh.vertices.iter().all(|vertex| vertex.color == ink) => {
                    Some(mesh.indices.len() / 3)
                }
                _ => None,
            })
            .sum()
    }

    /// Stepping onto a pour whose copper layer is hidden temporarily highlights both its outline
    /// and filled copper on the canvas, restores hiding once stepped off or closed, and never
    /// mutates `hidden_layers` or board documents; stale highlight keys never dim visible fills.
    #[test]
    fn pour_inspector_highlights_hidden_layer_pour_without_mutating_visibility() {
        let (mut h, top, zone_a, zone_b) = two_pour_three_piece_fixture();
        let (bottom, target_b) = {
            let p = h.state().session.project().unwrap();
            let v = p.board_view(p.board_target().unwrap()).unwrap();
            let bottom = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.id != top).unwrap().id;
            let registry = p.inspect_net_registry().unwrap();
            let nets = registry["nets"].as_array().unwrap();
            (bottom, json!({"kind":"derived","anchor":nets[1]["anchor"]}))
        };
        let pour_c = [[4_000_000, 20_000_000], [18_000_000, 20_000_000], [18_000_000, 28_000_000], [4_000_000, 28_000_000]]
            .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        let options_c = Options { connection: Connection::Solid, priority: 3, clearance_nm: Some(200_000), ..Options::default() };
        let rev = h.state().session.revision();
        h.state_mut().run(ADD_ZONE, &json!({"layer":bottom,"target":target_b,"points":pour_c,"options":options_c,"expected_revision":rev}));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        let zone_c = {
            let p = h.state().session.project().unwrap();
            p.board_view(p.board_target().unwrap()).unwrap().zones().iter().find(|z| z.id != zone_a && z.id != zone_b).unwrap().id
        };
        assert_eq!(h.state_mut().session.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");

        // Hide the Bottom copper layer while keeping Top active and visible.
        h.state_mut().views.active.board.active_layer = Some(top.to_string());
        h.state_mut().views.active.board.hidden_layers.insert(bottom.to_string());
        h.run();

        let (top_base, bottom_base) = {
            let p = h.state().session.project().unwrap();
            let v = p.board_view(p.board_target().unwrap()).unwrap();
            let top_layer = v.layers().into_iter().find(|l| l.id == top).unwrap();
            let bottom_layer = v.layers().into_iter().find(|l| l.id == bottom).unwrap();
            (h.state().board_appearance.color(v, &top_layer), h.state().board_appearance.color(v, &bottom_layer))
        };
        let top_normal = top_base.gamma_multiply(0.32);
        let top_dimmed = pcbcraft_chrome::board::copper_emphasis(top_base.gamma_multiply(0.32), Some(false));
        let bottom_normal = bottom_base.gamma_multiply(0.32);
        let bottom_highlighted = pcbcraft_chrome::board::copper_emphasis(bottom_base, Some(true)).gamma_multiply(0.58);

        let revision = h.state().session.revision();
        let hidden_before = h.state().views.active.board.hidden_layers.clone();
        let docs_before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

        // Open Pour Inspector: before stepping, Top fills draw normally and hidden Bottom does not.
        h.state_mut().views.active.board.pour_inspector.set_open(true);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.rows.len(), 3);
        assert!(painted_pour_highlights(&h).is_empty());
        assert!(painted_fill_triangles(&h, top_normal) > 0, "visible Top fills must paint normally");
        assert_eq!(painted_fill_triangles(&h, bottom_normal), 0, "hidden Bottom fill must stay hidden");
        assert_eq!(painted_fill_triangles(&h, bottom_highlighted), 0);

        // Step Up from None selects the last row: Pour C on the hidden Bottom layer.
        h.key_press(Key::ArrowUp);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_c, layer: bottom }));
        assert_eq!(painted_pour_highlights(&h).len(), 1, "hidden-layer pour outline must paint when highlighted");
        assert!(painted_fill_triangles(&h, bottom_highlighted) > 0, "hidden-layer pour fill must paint emphasized when highlighted");
        assert!(painted_fill_triangles(&h, top_dimmed) > 0, "visible Top fills must dim while Bottom pour is highlighted");
        assert_eq!(h.state().views.active.board.hidden_layers, hidden_before, "highlighting must not mutate hidden_layers");

        // Step Down wraps to Pour A on Top: hidden Bottom fill disappears again.
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));
        assert_eq!(painted_pour_highlights(&h).len(), 1);
        assert_eq!(painted_fill_triangles(&h, bottom_highlighted), 0, "hidden Bottom fill must hide again once stepped off");
        assert_eq!(painted_fill_triangles(&h, bottom_normal), 0);

        // Stale highlight key (deleted/unknown zone) must neither draw an outline nor dim visible fills.
        h.state_mut().views.active.board.pour_inspector.highlighted = Some(PourKey { zone: Uuid::from_u128(9999), layer: top });
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), None);
        assert!(painted_pour_highlights(&h).is_empty());
        assert!(painted_fill_triangles(&h, top_normal) > 0, "visible Top fills must not dim for a cleared stale highlight");

        // Close Pour Inspector -> everything returns to normal with zero mutation.
        h.state_mut().views.active.board.pour_inspector.set_open(false);
        h.run();
        assert!(painted_pour_highlights(&h).is_empty());
        assert!(painted_fill_triangles(&h, top_normal) > 0);
        assert_eq!(painted_fill_triangles(&h, bottom_highlighted), 0);
        assert_eq!(h.state().views.active.board.hidden_layers, hidden_before);
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), docs_before);
    }

    /// `consume_vertical_steps` removes every unmodified vertical press (including repeats) in
    /// event order while preserving releases, Shift/Alt/Shift+Alt/Ctrl/Cmd vertical chords,
    /// horizontal arrows and non-key events in their original order.
    #[test]
    fn consume_vertical_steps_preserves_releases_and_unrelated_events() {
        let key_event = |key, pressed, repeat, modifiers| Event::Key { key, physical_key: None, pressed, repeat, modifiers };
        let mut input = egui::InputState::default();
        input.events = vec![
            key_event(Key::ArrowUp, true, false, Modifiers::SHIFT),
            key_event(Key::ArrowDown, true, false, Modifiers::NONE),
            key_event(Key::ArrowDown, false, false, Modifiers::NONE),
            key_event(Key::ArrowDown, true, false, Modifiers::ALT),
            key_event(Key::ArrowLeft, true, false, Modifiers::NONE),
            key_event(Key::ArrowUp, true, false, Modifiers::CTRL),
            key_event(Key::ArrowDown, true, false, Modifiers::SHIFT | Modifiers::ALT),
            key_event(Key::ArrowUp, true, false, Modifiers::COMMAND),
            key_event(Key::ArrowUp, true, false, Modifiers::MAC_CMD),
            key_event(Key::ArrowUp, true, true, Modifiers::NONE),
            key_event(Key::ArrowUp, true, false, Modifiers::SHIFT | Modifiers::ALT),
            key_event(Key::ArrowUp, false, false, Modifiers::NONE),
            Event::Text("keep".to_owned()),
        ];
        let steps = consume_vertical_steps(&mut input);
        assert_eq!(steps, vec![true, false]);
        assert_eq!(
            input.events,
            vec![
                key_event(Key::ArrowUp, true, false, Modifiers::SHIFT),
                key_event(Key::ArrowDown, false, false, Modifiers::NONE),
                key_event(Key::ArrowDown, true, false, Modifiers::ALT),
                key_event(Key::ArrowLeft, true, false, Modifiers::NONE),
                key_event(Key::ArrowUp, true, false, Modifiers::CTRL),
                key_event(Key::ArrowDown, true, false, Modifiers::SHIFT | Modifiers::ALT),
                key_event(Key::ArrowUp, true, false, Modifiers::COMMAND),
                key_event(Key::ArrowUp, true, false, Modifiers::MAC_CMD),
                key_event(Key::ArrowUp, true, false, Modifiers::SHIFT | Modifiers::ALT),
                key_event(Key::ArrowUp, false, false, Modifiers::NONE),
                Event::Text("keep".to_owned()),
            ]
        );
    }

    /// Pour Inspector UI rows and accessible labels match `pcb.inspect_zone_fill` for bore-only
    /// negative (0), off-center annulus positive (1) and multi-island single-via deduplication (1).
    #[test]
    fn pour_inspector_stitching_vias_match_engine_for_bore_annulus_and_dedup() {
        let mut app = PcbApp::default();
        app.parts.set_repeat(false);
        for view in app.views.all_mut() {
            view.filters_open = false;
        }
        let mut h =
            Harness::builder().with_max_steps(64).with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let edit = |h: &mut Harness<'_, PcbApp>, cmd: &str, mut params: serde_json::Value| {
            params["expected_revision"] = json!(h.state().session.revision());
            h.state_mut().run(cmd, &params);
            assert!(h.state().message.is_none(), "{cmd}: {:?}", h.state().message);
        };
        h.state_mut().run("project.new", &json!({"create_board":true}));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        let mut symbols = Vec::new();
        for i in 0..2_i64 {
            edit(&mut h, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":i * 10_000_000,"y_nm":0}));
            let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
            edit(
                &mut h,
                PLACE_FOOTPRINT,
                json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":5_000_000 + i * 30_000_000,"y_nm":25_000_000}),
            );
            symbols.push(symbol);
        }
        edit(&mut h, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"}}));
        edit(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
        edit(&mut h, INITIALIZE_BASELINE, json!({}));

        let (outline_layer, top, target) = {
            let p = h.state().session.project().unwrap();
            let v = p.board_view(p.board_target().unwrap()).unwrap();
            let outline = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
            let top = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
            let registry = p.inspect_net_registry().unwrap();
            let target = json!({"kind":"derived","anchor":registry["nets"].as_array().unwrap()[0]["anchor"]});
            (outline, top, target)
        };
        let left_board = [[0, 0], [29_800_000, 0], [29_800_000, 30_000_000], [0, 30_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        let right_board =
            [[30_200_000, 0], [40_000_000, 0], [40_000_000, 30_000_000], [30_200_000, 30_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        edit(&mut h, ADD_DRAWING, json!({"layer":outline_layer,"points":left_board,"closed":true}));
        edit(&mut h, ADD_DRAWING, json!({"layer":outline_layer,"points":right_board,"closed":true}));

        let base_options = Options {
            connection: Connection::Solid,
            remove_unconnected_islands: false,
            min_island_area_nm2: 0,
            min_unconnected_island_area_nm2: 0,
            ..Options::default()
        };

        // 1. Bore-only negative -> 1 piece, 0 stitching vias.
        let bore_pts =
            [[5_700_000, 7_700_000], [6_300_000, 7_700_000], [6_300_000, 8_300_000], [5_700_000, 8_300_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        edit(&mut h, ADD_ZONE, json!({"layer":top,"target":target,"points":bore_pts,"options":Options { priority: 10, ..base_options }}));
        let zone_bore = {
            let p = h.state().session.project().unwrap();
            p.board_view(p.board_target().unwrap()).unwrap().zones().iter().find(|z| z.options.priority == 10).unwrap().id
        };
        edit(&mut h, ADD_VIA, json!({"at":{"x_nm":6_000_000,"y_nm":8_000_000},"target":target,"via_diameter_nm":2_000_000,"via_drill_nm":1_200_000}));

        // 2. Off-center annulus positive -> 1 piece, 1 stitching via.
        let annulus_pts = [[12_750_000, 4_000_000], [18_000_000, 4_000_000], [18_000_000, 12_000_000], [12_750_000, 12_000_000]]
            .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        edit(&mut h, ADD_ZONE, json!({"layer":top,"target":target,"points":annulus_pts,"options":Options { priority: 8, ..base_options }}));
        let zone_annulus = {
            let p = h.state().session.project().unwrap();
            p.board_view(p.board_target().unwrap()).unwrap().zones().iter().find(|z| z.options.priority == 8).unwrap().id
        };
        edit(
            &mut h,
            ADD_VIA,
            json!({"at":{"x_nm":12_000_000,"y_nm":8_000_000},"target":target,"via_diameter_nm":2_000_000,"via_drill_nm":1_200_000}),
        );

        // 3. Multi-island single-via dedup -> 2 pieces, 1 stitching via.
        let dedup_pts = [[22_000_000, 4_000_000], [38_000_000, 4_000_000], [38_000_000, 14_000_000], [22_000_000, 14_000_000]]
            .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        edit(&mut h, ADD_ZONE, json!({"layer":top,"target":target,"points":dedup_pts,"options":Options { priority: 6, ..base_options }}));
        let zone_dedup = {
            let p = h.state().session.project().unwrap();
            p.board_view(p.board_target().unwrap()).unwrap().zones().iter().find(|z| z.options.priority == 6).unwrap().id
        };
        edit(&mut h, ADD_VIA, json!({"at":{"x_nm":30_000_000,"y_nm":9_000_000},"target":target,"via_diameter_nm":2_600_000,"via_drill_nm":400_000}));

        assert_eq!(h.state_mut().session.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
        h.run();
        crate::tests::click(&mut h, "Choose workspace");
        crate::tests::click(&mut h, "PCB Layout");
        h.state_mut().views.active.board.pour_inspector.set_open(true);
        h.run();

        let report = h.state_mut().session.execute(INSPECT_FILL, &json!({})).unwrap();
        let engine_zones = report["zone_fill"]["result"]["zones"].as_array().unwrap();
        let rows = h.state().views.active.board.pour_inspector.rows.clone();
        assert_eq!(rows.len(), 3);
        assert_eq!(engine_zones.len(), 3);

        for (zone, priority, pieces, vias) in [(zone_bore, 10_u16, 1_usize, 0_usize), (zone_annulus, 8, 1, 1), (zone_dedup, 6, 2, 1)] {
            let row = rows.iter().find(|r| r.key == PourKey { zone, layer: top }).unwrap();
            let api = engine_zones.iter().find(|z| z["id"] == json!(zone)).unwrap();
            assert_eq!(row.priority, priority);
            assert_eq!(row.pieces, Some(pieces));
            assert_eq!(row.stitching_vias, Some(vias));
            assert_eq!(api["priority"].as_u64().unwrap() as u16, row.priority);
            assert_eq!(api["islands"].as_u64().unwrap() as usize, row.pieces.unwrap());
            assert_eq!(api["stitching_vias"].as_u64().unwrap() as usize, row.stitching_vias.unwrap());
            assert!((api["coverage_percent"].as_f64().unwrap() - row.coverage_percent.unwrap()).abs() < 1e-9);
            let label = format!(
                "Pour {} on {} priority {} pieces {} coverage {} stitching vias {}",
                row.net,
                row.layer,
                row.priority,
                pieces,
                chrome::format_coverage(row.coverage_percent.unwrap()),
                vias
            );
            assert_eq!(h.get_by_label(&label).accesskit_node().toggled(), Some(Toggled::False));
        }
    }

    /// Collect bounding boxes of highlighted pour outlines painted inside the Pour Inspector overview.
    fn overview_highlight_rects(h: &Harness<'_, PcbApp>) -> Vec<Rect> {
        let ov = h.state().views.active.board.pour_inspector.overview_rect;
        if !ov.is_positive() {
            return Vec::new();
        }
        h.output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Path(path)
                    if ov.contains_rect(clipped.clip_rect.shrink(0.5)) && path.closed && (path.stroke.width - 1.8).abs() < 0.01 =>
                {
                    Some(Rect::from_points(&path.points))
                }
                _ => None,
            })
            .collect()
    }

    /// Count dashed viewport-box segments painted inside the Pour Inspector overview.
    fn overview_viewport_dash_count(h: &Harness<'_, PcbApp>) -> usize {
        let ov = h.state().views.active.board.pour_inspector.overview_rect;
        if !ov.is_positive() {
            return 0;
        }
        h.output()
            .shapes
            .iter()
            .filter(|clipped| ov.contains_rect(clipped.clip_rect.shrink(0.5)))
            .map(|clipped| match &clipped.shape {
                egui::Shape::LineSegment { stroke, .. } if (stroke.width - 1.0).abs() < 0.01 => 1,
                egui::Shape::Vec(list) => {
                    list.iter().filter(|shape| matches!(shape, egui::Shape::LineSegment { stroke, .. } if (stroke.width - 1.0).abs() < 0.01)).count()
                }
                _ => 0,
            })
            .sum()
    }

    /// End-to-end test of the Pour Inspector board overview across both board sides (including
    /// a hidden bottom layer), zoomed-in viewport box, mirrored camera orientation, unfilled
    /// fallback, missing-outline fallback and zero board mutation.
    #[test]
    fn pour_inspector_board_overview_tracks_selected_pour_sides_zoom_and_never_mutates_board() {
        let (mut h, top, zone_a, zone_b) = two_pour_three_piece_fixture();
        let edit = |h: &mut Harness<'_, PcbApp>, cmd: &str, mut params: serde_json::Value| {
            params["expected_revision"] = json!(h.state().session.revision());
            h.state_mut().run(cmd, &params);
            assert!(h.state().message.is_none(), "{cmd}: {:?}", h.state().message);
        };

        // Add a third pour on the Bottom copper layer in the lower-middle region of the board.
        let (bottom, bottom_name, target_a) = {
            let p = h.state().session.project().unwrap();
            let v = p.board_view(p.board_target().unwrap()).unwrap();
            let bottom = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.id != top).unwrap();
            let registry = p.inspect_net_registry().unwrap();
            let target = json!({"kind":"derived","anchor":registry["nets"].as_array().unwrap()[0]["anchor"]});
            (bottom.id, bottom.name, target)
        };
        let pour_c = [[10_000_000, 20_000_000], [30_000_000, 20_000_000], [30_000_000, 28_000_000], [10_000_000, 28_000_000]]
            .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        let options_c = Options { connection: Connection::Solid, priority: 3, clearance_nm: Some(200_000), ..Options::default() };
        edit(&mut h, ADD_ZONE, json!({"layer":bottom,"target":target_a,"points":pour_c,"options":options_c}));
        let zone_c = {
            let p = h.state().session.project().unwrap();
            p.board_view(p.board_target().unwrap()).unwrap().zones().iter().find(|z| z.id != zone_a && z.id != zone_b).unwrap().id
        };
        assert_eq!(h.state_mut().session.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");

        // Hide the Bottom layer so we also verify two-sided overview visibility without mutating hidden_layers.
        h.state_mut().views.active.board.hidden_layers.insert(bottom.to_string());
        let hidden_before = h.state().views.active.board.hidden_layers.clone();
        h.query_all_by_label("Fit board").next().unwrap().click();
        h.run();

        let revision = h.state().session.revision();
        let undo_before = h.state().session.available("edit.undo");
        let dirty_before = h.state().files.dirty(&h.state().session);
        let docs_before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

        // Open Pour Inspector and Fit board to the uncovered canvas: overview renders with no
        // selection and omits the viewport box while the full board fits in view.
        h.state_mut().views.active.board.pour_inspector.set_open(true);
        h.run();
        h.query_all_by_label("Fit board").next().unwrap().click();
        h.run();
        h.run();
        assert!(h.state().views.active.board.pour_inspector.overview_rect.is_positive());
        assert_eq!(h.get_by_label("Board overview: no pour selected").rect(), h.state().views.active.board.pour_inspector.overview_rect);
        assert!(overview_highlight_rects(&h).is_empty());
        assert_eq!(overview_viewport_dash_count(&h), 0, "full-board Fit must not draw a viewport box");

        // Zoom in on the upper-left corner of the board: viewport box must now appear in the overview.
        h.state_mut().views.active.camera.center_on(Point { x_nm: 8_000_000, y_nm: 8_000_000 });
        h.state_mut().views.active.camera.zoom_step(8);
        h.run();
        h.run();
        assert!(overview_viewport_dash_count(&h) > 0, "zoomed-in canvas must show viewport box in overview");

        // Clicking a row updates the map without moving the zoomed canvas.
        let original_center = h.state().views.active.camera.center();
        let zoom = h.state().views.active.camera.zoom();
        h.get_by_label_contains("priority 10 pieces").click();
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));
        let net_a = h.state().views.active.board.pour_inspector.rows[0].net.clone();
        let top_name = h.state().views.active.board.pour_inspector.rows[0].layer.clone();
        assert!(h.query_by_label(&format!("Board overview: highlighting {net_a} on {top_name}")).is_some());
        let ov_a = overview_highlight_rects(&h);
        assert_eq!(ov_a.len(), 1);

        // Step Down -> Pour B (Top, right side): highlight moves right inside the overview.
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_b, layer: top }));
        let ov_b = overview_highlight_rects(&h);
        assert_eq!(ov_b.len(), 1);
        assert!(ov_b[0].center().x > ov_a[0].center().x, "Pour B must appear right of Pour A in overview");

        // Step Down -> Pour C (hidden Bottom layer, lower half): highlight moves down without mutating hidden_layers.
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_c, layer: bottom }));
        assert!(h.query_by_label(&format!("Board overview: highlighting {net_a} on {bottom_name}")).is_some());
        let ov_c = overview_highlight_rects(&h);
        assert_eq!(ov_c.len(), 1);
        assert!(ov_c[0].center().y > ov_a[0].center().y, "Pour C must appear below Pour A in overview");

        assert_eq!(h.state().views.active.camera.center(), original_center);
        assert_eq!(h.state().views.active.camera.zoom(), zoom);
        h.get_by_label(&format!("Board overview: highlighting {net_a} on {bottom_name}")).click();
        h.run();
        let center = h.state().views.active.camera.center();
        assert!(center.x_nm.abs_diff(20_000_000) < 100 && center.y_nm.abs_diff(24_000_000) < 100, "{center:?}");
        assert_eq!(h.state().views.active.camera.zoom(), zoom);
        assert_eq!(h.state().views.active.board.hidden_layers, hidden_before);

        // Mirrored ("Bottom view") camera flips left/right in the overview as well.
        h.state_mut().views.active.camera.set_mirrored(true);
        h.key_press(Key::ArrowDown); // wraps back to Pour A
        h.run();
        let mirrored_a = overview_highlight_rects(&h);
        h.key_press(Key::ArrowDown); // Pour B
        h.run();
        let mirrored_b = overview_highlight_rects(&h);
        assert_eq!(mirrored_a.len(), 1);
        assert_eq!(mirrored_b.len(), 1);
        assert!(mirrored_a[0].center().x > mirrored_b[0].center().x, "mirrored overview must swap left/right");

        // Zero board mutation throughout every overview/navigation/zoom/mirror operation.
        assert_eq!(h.state().views.active.board.hidden_layers, hidden_before);
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(h.state().session.available("edit.undo"), undo_before);
        assert_eq!(h.state().files.dirty(&h.state().session), dirty_before);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), docs_before);

        // Unfilled state still renders the board overview and highlighted pour outline cleanly.
        h.state_mut().views.active.camera.set_mirrored(false);
        h.state_mut().session.execute(pcbcraft_engine::board::fill::UNFILL_ZONES, &json!({})).unwrap();
        h.run();
        assert!(h.state().views.active.board.pour_inspector.overview_rect.is_positive());
        assert_eq!(overview_highlight_rects(&h).len(), 1, "unfilled board still highlights selected pour outline in overview");

        // Deleting all board outline drawings still renders the overview bounded by the pours without panicking.
        let outline_drawings: Vec<_> = {
            let p = h.state().session.project().unwrap();
            let v = p.board_view(p.board_target().unwrap()).unwrap();
            let outline_layers: BTreeSet<_> = v.layers().into_iter().filter(|l| l.purpose == LayerPurpose::Outline).map(|l| l.id).collect();
            v.drawings().into_iter().filter(|d| outline_layers.contains(&d.layer)).map(|d| d.id).collect()
        };
        for drawing in outline_drawings {
            edit(&mut h, pcbcraft_engine::DELETE_DRAWING, json!({"drawing":drawing}));
        }
        h.run();
        assert!(h.state().views.active.board.pour_inspector.overview_rect.is_positive());
        assert_eq!(overview_highlight_rects(&h).len(), 1, "board without outline still highlights pour in overview");
    }

    /// With many rows and a board overview present, the overview stays pinned inside the card
    /// while Up/Down arrow navigation scrolls the row list to reveal wrapped selections.
    #[test]
    fn pour_inspector_overview_keeps_keyboard_scrolling_working_with_many_rows() {
        let rows: Vec<PourRow> = (1..=30).map(dummy_row).collect();
        let pours: Vec<chrome::OverviewPour> = (0..30)
            .map(|i| {
                let x = (i % 6) as f32 * 6.0;
                let y = (i / 6) as f32 * 5.0;
                chrome::OverviewPour {
                    outer: vec![pos2(x, y), pos2(x + 4.0, y), pos2(x + 4.0, y + 3.0), pos2(x, y + 3.0)],
                    holes: Vec::new(),
                    islands: Vec::new(),
                }
            })
            .collect();
        let overview = OverviewCache {
            bounds: Rect::from_min_max(pos2(0.0, 0.0), pos2(34.0, 23.0)),
            outlines: vec![chrome::OutlineLoop { points: vec![pos2(0.0, 0.0), pos2(34.0, 0.0), pos2(34.0, 23.0), pos2(0.0, 23.0)], closed: true }],
            pour_keys: rows.iter().map(|r| r.key).collect(),
            pours,
        };
        let state = State {
            open: true,
            rows,
            cache: Some(Cache {
                target: BoardTarget { project: Uuid::nil(), board: Uuid::nil() },
                revision: 1,
                fill_enabled: false,
                fill: None,
                fill_state: FillState::Ready,
                net_names: BTreeMap::new(),
                metrics: BTreeMap::new(),
                overview,
            }),
            ..Default::default()
        };
        let mut h =
            Harness::builder().with_context_setup(pcbcraft_chrome::install).with_max_steps(64).with_size(egui::vec2(600.0, 420.0)).build_ui_state(
                |ui, state: &mut State| {
                    let area = ui.available_rect_before_wrap();
                    let mut panel = workspace::panels::Panel::new(workspace::panels::Position::Right);
                    panel.want_full_height();
                    state.show_card(ui, &mut panel, area, area, ViewId(1), &FillState::Ready, None, false, true);
                },
                state,
            );
        h.run();
        assert!(h.state().overview_rect.is_positive());
        let ov_top_before = h.state().overview_rect.top();

        // Up reveals row 30 while keeping the board overview pinned at the top of the card.
        h.key_press(Key::ArrowUp);
        h.run();
        assert_eq!(h.state().active_highlight(), Some(dummy_row(30).key));
        assert!(h.state().rect.contains(h.get_by_label_contains("Pour NET_30 on").rect().center()));
        assert!((h.state().overview_rect.top() - ov_top_before).abs() < 1.0, "board overview stays pinned while rows scroll");

        // Down wraps back to row 1 and reveals it.
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().active_highlight(), Some(dummy_row(1).key));
        assert!(h.state().rect.contains(h.get_by_label_contains("Pour NET_1 on").rect().center()));
        assert!((h.state().overview_rect.top() - ov_top_before).abs() < 1.0);
    }
}
