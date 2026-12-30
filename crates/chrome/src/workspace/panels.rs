//! Movable contextual cards share the workspace frame and Parts' edge-docking gestures.
use super::{FLOATING_GAP, FLOATING_HEADER, FLOATING_RADIUS};
use crate::{MenuItem, Tokens, menu};
use egui::{Id, Pos2, Rect, Response, Stroke, StrokeKind, Ui, pos2, vec2};

/// Hosts below this width stack a full-width inspector beneath Browser.
pub const COMPACT_HOST_WIDTH: f32 = 600.0;
/// Preferred space for the lower-right filter card before its body needs scrolling.
pub const FILTER_DOCK_HEIGHT: f32 = 280.0;
const DEFAULT_FLOATING_HEIGHT: f32 = 440.0;

/// Keep contextual card widths consistent with the shared inspector and floating workspace cards.
pub fn card_width(canvas: Rect, wide_compact: bool) -> f32 {
    if wide_compact { if canvas.width() < COMPACT_HOST_WIDTH { canvas.width() } else { 260.0 } } else { (canvas.width() * 0.4).min(260.0) }
}

/// A card's edge anchor. Floating coordinates are relative to its current host's canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Position {
    Left,
    #[default]
    Right,
    Floating,
}

/// Serializable placement excludes live dragging, focus and authored project state.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelState {
    /// Left/right docking or an independently floating card.
    pub position: Position,
    /// Legacy Browser placement for layouts saved before Browser had a dock index.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dock_last: bool,
    /// Saved order of contextual cards within a project view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dock_index: Option<u8>,
    /// Floating offset from the canvas origin, in logical points.
    pub at: Option<[f32; 2]>,
    /// Optional floating dimensions; omitted by older local layout records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<[f32; 2]>,
}

impl PanelState {
    /// Reject non-finite or unbounded coordinates and nonpositive dimensions before restoring a layout.
    pub fn valid(&self) -> bool {
        self.at.is_none_or(|at| at.iter().all(|value| value.is_finite() && value.abs() <= 100_000.0))
            && self.size.is_none_or(|size| size.iter().all(|value| value.is_finite() && *value > 0.0 && *value <= 100_000.0))
    }
}

#[derive(Debug)]
struct Drag {
    pointer: Pos2,
    at: Pos2,
    before: PanelState,
}

#[derive(Debug)]
struct Resize {
    lower: bool,
    lower_height: Option<f32>,
    pointer: Pos2,
    size: egui::Vec2,
    before: PanelState,
    horizontal: bool,
    leading: bool,
}

/// Lay the cards out again after one changed the height it wants. The next frame shares the
/// column with the new height; this frame is drawn as it was laid out, so a click in it lands
/// on what it was aimed at.
fn relayout(ctx: &egui::Context) {
    ctx.request_repaint();
}

/// How a card takes its size from its slot and the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardKind<'a> {
    /// Fixed width; docked cards fill the slot's height, floating ones fit their content.
    Contextual,
    Dismissible,
    /// The user resizes it: floating in both directions, docked in width only.
    Resizable(Option<&'a str>),
    Browser(&'a str),
    /// Fills an exact workspace column when docked; resizable when floating.
    Slot,
}

/// Runtime card placement; cloning preserves layout but never transfers an active pointer drag.
#[derive(Debug, Default)]
pub struct Panel {
    state: PanelState,
    explicit: bool,
    lower: bool,
    lower_height: Option<f32>,
    collapsed_height: Option<f32>,
    drag: Option<Drag>,
    dropped: bool,
    column: bool,
    insertion: Option<(Position, f32, bool)>,
    resize: Option<Resize>,
    /// The dock height the card's content asked for when last shown, for sharing a column.
    wanted: Option<f32>,
    /// Whether the card takes an even share of its column instead of measuring its content.
    full_height: bool,
}

impl Clone for Panel {
    /// A copied view starts from the current placement and measured height without taking the
    /// source's drag or resize.
    fn clone(&self) -> Self {
        Self {
            explicit: self.explicit,
            lower_height: self.lower_height,
            collapsed_height: self.collapsed_height,
            wanted: self.wanted,
            full_height: self.full_height,
            ..Self::from_state(self.state)
        }
    }
}

impl Panel {
    /// Start at an edge without a machine-specific absolute window position.
    pub fn new(position: Position) -> Self {
        Self { state: PanelState { position, dock_last: false, dock_index: None, at: None, size: None }, ..Self::default() }
    }

    /// Restore placement after the caller validates its local arrangement record.
    pub fn from_state(state: PanelState) -> Self {
        Self { state, explicit: true, ..Self::default() }
    }

    /// Checkpoints taken during a gesture must restore its last committed placement.
    pub fn saved_state(&self) -> PanelState {
        if let Some(drag) = &self.drag {
            return drag.before;
        }
        self.resize.as_ref().map_or(self.state, |resize| resize.before)
    }

    /// Inspect the anchor used by the caller's stacking layout.
    pub fn position(&self) -> Position {
        self.state.position
    }

    /// Apply the same validated position change for a menu action or live-editor request.
    pub fn set_position(&mut self, position: Position, at: Option<[f32; 2]>) -> bool {
        let next = PanelState {
            position,
            dock_last: false,
            dock_index: self.state.dock_index,
            at: if position == Position::Floating { at } else { None },
            size: self.state.size,
        };
        if !next.valid() {
            return false;
        }
        self.state = next;
        self.explicit = true;
        self.drag = None;
        self.resize = None;
        true
    }

    /// Whether a header move or floating edge resize is currently captured.
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some() || self.resize.is_some()
    }

    /// Escape or focus loss restores placement and dimensions from before a header or edge drag.
    pub fn cancel_drag(&mut self) -> bool {
        if let Some(resize) = self.resize.take() {
            self.state = resize.before;
            self.lower_height = resize.lower_height;
            true
        } else if let Some(drag) = self.drag.take() {
            self.state = drag.before;
            true
        } else {
            false
        }
    }

    /// Floating workspace cards reuse the toolkit's accessible edge sashes. Changes
    /// are bounded to this host and cancel through the same lifecycle as header dragging.
    /// A floating card resizes from its left, right and bottom edges; a docked card resizes
    /// only its width, except for a lower panel whose top sash resizes the entire dock strip.
    fn resize_edges(&mut self, ui: &mut Ui, id: Id, title: &str, rect: Rect, canvas: Rect, dock: Rect) {
        let t = Tokens::get();
        // Hit-test the visible frame, but measure lower resizes from the strip including both style gaps.
        let mut current = rect.size();
        if self.lower {
            current.y = dock.height();
        }
        let bounds = canvas.shrink(FLOATING_GAP);
        let min = vec2(240.0, 180.0).min(bounds.size());
        let max = bounds.size();
        let edges: &[(bool, bool)] = match self.state.position {
            Position::Floating => &[(false, true), (false, false), (true, false)],
            Position::Right if self.lower => &[(true, true)],
            Position::Right => &[(false, true)],
            Position::Left => &[(false, false)],
        };
        for &(horizontal, leading) in edges {
            let bounds = if horizontal && leading {
                Rect::from_min_max(rect.left_top(), rect.right_top() + vec2(0., t.space_6))
            } else if horizontal {
                Rect::from_min_max(rect.left_bottom() - vec2(0.0, t.space_6), rect.right_bottom())
            } else if leading {
                Rect::from_min_max(
                    pos2(rect.left(), rect.top() + FLOATING_HEADER + t.space_24),
                    pos2(rect.left() + t.space_6, rect.bottom() - t.space_6),
                )
            } else {
                Rect::from_min_max(
                    pos2(rect.right() - t.space_6, rect.top() + FLOATING_HEADER + t.space_24),
                    rect.right_bottom() - vec2(0.0, t.space_6),
                )
            };
            let label = format!(
                "Resize {title} {}",
                if horizontal {
                    "height"
                } else if leading {
                    "width from left"
                } else {
                    "width"
                }
            );
            let response = solidcraft_ui_kit::panel_host_sash(
                ui,
                id.with(("resize", horizontal, leading)),
                bounds,
                bounds,
                &label,
                if horizontal { solidcraft_ui_kit::SashAxis::Horizontal } else { solidcraft_ui_kit::SashAxis::Vertical },
                if horizontal { current.y } else { current.x },
                true,
            );
            if response.clicked() || response.drag_started() {
                response.request_focus();
            }
            if response.drag_started()
                && let Some(pointer) = ui.input(|i| i.pointer.press_origin())
            {
                self.resize = Some(Resize {
                    lower: self.lower,
                    lower_height: self.lower_height,
                    pointer,
                    size: current,
                    before: self.state,
                    horizontal,
                    leading,
                });
            }
            let mut next = None;
            if (response.dragged() || response.drag_stopped())
                && let Some(resize) = &self.resize
                && resize.horizontal == horizontal
                && resize.leading == leading
                && let Some(pointer) = response.interact_pointer_pos()
            {
                let delta = pointer - resize.pointer;
                next = Some(
                    resize.size
                        + if horizontal {
                            vec2(0.0, if leading { -delta.y } else { delta.y })
                        } else {
                            vec2(delta.x * if leading { -1.0 } else { 1.0 }, 0.0)
                        },
                );
            }
            if response.has_focus() {
                let delta = ui.input_mut(|i| {
                    let (less, more) =
                        if horizontal { (egui::Key::ArrowUp, egui::Key::ArrowDown) } else { (egui::Key::ArrowLeft, egui::Key::ArrowRight) };
                    (i.consume_key(egui::Modifiers::NONE, more) as i8 - i.consume_key(egui::Modifiers::NONE, less) as i8) as f32 * t.space_16
                });
                if delta != 0.0 {
                    next = Some(
                        current
                            + if horizontal {
                                vec2(0.0, if leading { -delta } else { delta })
                            } else {
                                vec2(delta * if leading { -1.0 } else { 1.0 }, 0.0)
                            },
                    );
                }
            }
            if let Some(size) = next {
                let mut size = size.clamp(min, max);
                if self.lower {
                    self.lower_height = Some(size.y);
                    ui.ctx().request_repaint();
                } else {
                    // A docked sash changes only width. The column owns the current height.
                    if self.state.position != Position::Floating {
                        size.y = self.state.size.map_or(DEFAULT_FLOATING_HEIGHT, |size| size[1]);
                    }
                    if self.state.size != Some([size.x, size.y]) {
                        self.state.size = Some([size.x, size.y]);
                        if leading && self.state.position == Position::Floating {
                            self.state.at = Some([rect.right() - size.x - canvas.left(), rect.top() - canvas.top()]);
                        }
                        ui.ctx().request_repaint();
                    }
                }
            }
            if response.drag_stopped() && self.resize.take().is_some() {
                ui.ctx().request_repaint();
            }
        }
    }

    /// Use the card edge as well as the pointer when docking into a project column.
    fn snap(&self, canvas: Rect, pointer: Pos2, width: f32) -> Position {
        let bounds = canvas.shrink(FLOATING_GAP);
        if pointer.y < bounds.top() || pointer.y > bounds.bottom() {
            Position::Floating
        } else if pointer.x <= bounds.left() + 44.0 {
            Position::Left
        } else if pointer.x >= bounds.right() - 44.0 {
            Position::Right
        } else if self.column
            && let Some([x, _]) = self.state.at
        {
            let left = canvas.left() + x - bounds.left();
            let right = bounds.right() - (canvas.left() + x + width);
            if left.min(right) > 44. {
                Position::Floating
            } else if left < right {
                Position::Left
            } else {
                Position::Right
            }
        } else {
            Position::Floating
        }
    }

    /// Drag deltas are measured from the initial press; release chooses an edge or leaves a float.
    fn drag_header(&mut self, response: &Response, rect: Rect, canvas: Rect) {
        if response.drag_started()
            && let Some(pointer) = response.ctx.input(|i| i.pointer.press_origin())
        {
            self.drag = Some(Drag { pointer, at: rect.min, before: self.state });
        }
        if (response.dragged() || response.drag_stopped())
            && let Some(drag) = &self.drag
            && let Some(pointer) = response.interact_pointer_pos()
        {
            self.state.position = Position::Floating;
            self.state.dock_last = false;
            let at = drag.at + (pointer - drag.pointer) - canvas.min.to_vec2();
            self.state.at = Some([at.x, at.y]);
        }
        if response.drag_stopped() && self.drag.take().is_some() {
            self.explicit = true;
            if !response.ctx.input(|i| i.modifiers.shift)
                && let Some(pointer) = response.interact_pointer_pos()
            {
                let position = self.snap(canvas, pointer, rect.width());
                self.dropped = position == Position::Floating;
                if position != Position::Floating {
                    if self.column {
                        // Preserve the same sibling geometry as the preview until the host resolves the drop.
                        self.insertion = Some((position, pointer.y, true));
                    } else {
                        self.set_position(position, None);
                    }
                }
            }
            response.ctx.request_repaint();
        }
    }

    /// Let a project view resolve the insertion point after measuring all its cards.
    pub fn begin_column(&mut self, active: bool) {
        self.column = active;
        self.insertion = None;
    }

    /// Side, pointer height and whether this is the release frame.
    pub fn insertion(&self) -> Option<(Position, f32, bool)> {
        self.insertion
    }

    /// Persist only the relative order, independent of the window dimensions.
    pub fn set_dock_index(&mut self, index: u8) {
        self.state.dock_index = Some(index);
    }

    /// Mark the boundary between cards instead of shading everything in the column.
    pub fn insertion_marker(ui: &Ui, canvas: Rect, side: Position, y: f32, width: f32) {
        let gap = super::edge_gap(ui.ctx());
        let left = if side == Position::Left { canvas.left() + gap } else { canvas.right() - gap - width };
        let y = y.clamp(canvas.top() + 2., (canvas.bottom() - 2.).max(canvas.top() + 2.));
        let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::unique("dock_insertion")));
        painter.line_segment([pos2(left, y), pos2(left + width, y)], Stroke::new(3., Tokens::get().accent));
    }

    /// Resolve only the current header drop, after the host has drawn the other cards.
    /// Programmatic placement, resizing and Shift-drag keep their explicit coordinates.
    pub fn settle_drop(&mut self, canvas: Rect, rect: Rect, others: impl Iterator<Item = Rect>) {
        if std::mem::take(&mut self.dropped)
            && rect.is_positive()
            && self.state.position == Position::Floating
            && let Some([x, y]) = self.state.at
        {
            let requested = Rect::from_min_size(canvas.min + vec2(x, y), rect.size());
            let at = super::placement::floating_drop(canvas, requested, others) - canvas.min;
            self.state.at = Some([at.x, at.y]);
        }
    }

    /// Render a card inside its dock slot or clamp its floating header to the host. Content
    /// scrolls within the available body; the returned rectangle participates in Fit and hit exclusion.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &Ui,
        id: Id,
        title: &str,
        canvas: Rect,
        dock: Rect,
        collapsed: bool,
        width: f32,
        add: impl FnOnce(&mut Ui),
    ) -> (Rect, bool) {
        let (rect, toggle, _) = self.show_card(ui, id, title, canvas, dock, collapsed, width, 0., CardKind::Contextual, &[], |_| {}, |ui, _| add(ui));
        (rect, toggle)
    }

    /// Returns the card bounds and independent collapse and close requests.
    #[allow(clippy::too_many_arguments)]
    pub fn show_dismissible(
        &mut self,
        ui: &Ui,
        id: Id,
        title: &str,
        canvas: Rect,
        dock: Rect,
        collapsed: bool,
        width: f32,
        add: impl FnOnce(&mut Ui),
    ) -> (Rect, bool, bool) {
        self.show_card(ui, id, title, canvas, dock, collapsed, width, 0.0, CardKind::Dismissible, &[], |_| {}, |ui, _| add(ui))
    }

    /// Show a contextual card the user can resize. Floating, it keeps its own width and height
    /// and offers edge sashes, Expand and Reset size, like a workspace column; docked, it
    /// keeps its own width, adjusted from the edge facing the canvas, and fills its dock
    /// slot's height. `width` is the size used until the user resizes the card.
    #[allow(clippy::too_many_arguments)]
    pub fn show_resizable(
        &mut self,
        ui: &Ui,
        id: Id,
        title: &str,
        canvas: Rect,
        dock: Rect,
        collapsed: bool,
        width: f32,
        add: impl FnOnce(&mut Ui),
    ) -> (Rect, bool, bool) {
        self.show_resizable_with_alias(ui, id, title, canvas, dock, collapsed, width, None, add)
    }

    /// Publish an existing view-specific collapse handle alongside the shared panel handle.
    #[allow(clippy::too_many_arguments)]
    pub fn show_resizable_with_alias(
        &mut self,
        ui: &Ui,
        id: Id,
        title: &str,
        canvas: Rect,
        dock: Rect,
        collapsed: bool,
        width: f32,
        collapse_alias: Option<&str>,
        add: impl FnOnce(&mut Ui),
    ) -> (Rect, bool, bool) {
        self.show_card(ui, id, title, canvas, dock, collapsed, width, 0.0, CardKind::Resizable(collapse_alias), &[], |_| {}, |ui, _| add(ui))
    }

    /// Reserve the whole lower strip before laying out competing columns.
    /// An active resize keeps its starting orientation until release or cancellation so the
    /// live sash stays alive through responsive breakpoints.
    pub fn lower_strip(&self, canvas: Rect, width: f32, collapsed: bool) -> Option<f32> {
        let lower = match &self.resize {
            Some(resize) => resize.lower,
            None => !self.explicit && self.position() == Position::Right && canvas.width() < self.state.size.map_or(width, |s| s[0]) + 340.,
        };
        if !lower {
            return None;
        }
        Some(if collapsed {
            let header = super::card_header_height();
            // A wrapped summary has no scroll area. Reserve its measured height, even on short canvases.
            (self.collapsed_height.unwrap_or(header).max(header) + 2. * FLOATING_GAP).min(canvas.height().max(0.))
        } else {
            self.lower_height.unwrap_or(320.).min(canvas.height() * 0.6)
        })
    }

    /// A responsive inspector uses a bottom sash until the user chooses an anchor.
    /// Keep bottom height independent of dock width across workspace resizes.
    #[allow(clippy::too_many_arguments)]
    pub fn show_responsive(
        &mut self,
        ui: &Ui,
        id: Id,
        title: &str,
        canvas: Rect,
        mut dock: Rect,
        collapsed: bool,
        width: f32,
        alias: &str,
        summary: Option<String>,
        collapsed_summary: &[String],
        add: impl FnOnce(&mut Ui, f32),
    ) -> (Rect, bool, bool) {
        let strip = self.lower_strip(canvas, width, collapsed);
        self.lower = strip.is_some();
        if let Some(height) = strip {
            dock.min.y = dock.bottom() - height;
        }
        self.show_card(
            ui,
            id,
            title,
            canvas,
            dock,
            collapsed,
            width,
            0.0,
            CardKind::Resizable(Some(alias)),
            collapsed_summary,
            |ui| {
                if let Some(summary) = summary {
                    ui.label(summary);
                }
            },
            add,
        )
    }

    /// Browser keeps its view-specific collapse handle alongside the standard panel controls.
    #[allow(clippy::too_many_arguments)]
    pub fn show_browser(
        &mut self,
        ui: &Ui,
        id: Id,
        view: u64,
        canvas: Rect,
        dock: Rect,
        collapsed: bool,
        add: impl FnOnce(&mut Ui),
    ) -> (Rect, bool, bool) {
        self.show_card(
            ui,
            id,
            "Browser",
            canvas,
            dock,
            collapsed,
            card_width(canvas, false),
            0.0,
            CardKind::Browser(&format!("browser:{view}:collapse")),
            &[],
            |_| {},
            |ui, _| add(ui),
        )
    }

    /// The dock height this card needs to show all of its content, as measured when it was last
    /// shown: its header alone while collapsed. `None` until it has been shown with room for
    /// its body, or when it should take whatever its column offers.
    pub fn wanted_height(&self) -> Option<f32> {
        self.wanted
    }

    /// Ask for as much of the column as it can share, for content that grows with the card
    /// rather than having a natural height. Collapsed, it still needs only its header.
    pub fn want_full_height(&mut self) {
        self.full_height = true;
    }

    /// The height a resizable card will have when it is next shown with these areas, before
    /// collapse: its own height when floating, or its dock slot's height when docked. Content
    /// that should grow with the card, such as a board overview, sizes itself from this.
    pub fn resizable_height(&self, canvas: Rect, dock: Rect) -> f32 {
        if self.state.position == Position::Floating {
            let room = (canvas.height() - 2.0 * FLOATING_GAP).max(1.0);
            self.state.size.map_or(DEFAULT_FLOATING_HEIGHT, |size| size[1]).clamp(180.0_f32.min(room), room)
        } else {
            dock.height()
        }
    }

    /// Keep a card's actions above its scrolling body so revealing content cannot hide them.
    /// The toolbar shares collapse, docking and input blocking with the existing card shell.
    /// Below its declared minimum height, actions join the scrolling content to stay in bounds.
    #[allow(clippy::too_many_arguments)]
    pub fn show_with_toolbar(
        &mut self,
        ui: &Ui,
        id: Id,
        title: &str,
        canvas: Rect,
        dock: Rect,
        collapsed: bool,
        width: f32,
        toolbar_min_height: f32,
        toolbar: impl FnOnce(&mut Ui),
        add: impl FnOnce(&mut Ui),
    ) -> (Rect, bool, bool) {
        self.show_card(ui, id, title, canvas, dock, collapsed, width, toolbar_min_height, CardKind::Dismissible, &[], toolbar, |ui, _| add(ui))
    }

    /// Use an exact, reserved dock slot for a workspace column. Floating remains opt-in
    /// through the same header drag and position menu as contextual canvas cards.
    /// Floating slots offer shared resize sashes, full-host expansion and default-size reset.
    #[allow(clippy::too_many_arguments)]
    pub fn show_in_slot(
        &mut self,
        ui: &Ui,
        id: Id,
        title: &str,
        canvas: Rect,
        dock: Rect,
        collapsed: bool,
        add: impl FnOnce(&mut Ui),
    ) -> (Rect, bool) {
        let (rect, toggle, _) = self.show_card(ui, id, title, canvas, dock, collapsed, dock.width(), 0.0, CardKind::Slot, &[], |_| {}, |ui, _| add(ui));
        (rect, toggle)
    }

    /// Preserve contextual-card spacing while allowing filled workspace columns to align
    /// exactly with their neighbors. The selected frame's header height bounds the vertical
    /// clamp; the same drag state and controls serve both layouts.
    #[allow(clippy::too_many_arguments)]
    fn show_card(
        &mut self,
        ui: &Ui,
        id: Id,
        title: &str,
        canvas: Rect,
        dock: Rect,
        collapsed: bool,
        width: f32,
        toolbar_min_height: f32,
        kind: CardKind<'_>,
        collapsed_summary: &[String],
        toolbar: impl FnOnce(&mut Ui),
        add: impl FnOnce(&mut Ui, f32),
    ) -> (Rect, bool, bool) {
        self.dropped = false;
        let slot = kind == CardKind::Slot;
        let browser = matches!(kind, CardKind::Browser(_));
        let inspector = browser || matches!(kind, CardKind::Resizable(_));
        let resizable = inspector || slot;
        let dismissible = inspector || kind == CardKind::Dismissible;
        let mut close = false;
        let cancel = !ui.is_enabled()
            || ui.ctx().input(|i| i.key_pressed(egui::Key::Escape) || i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(false))));
        if (cancel || (collapsed && self.resize.is_some())) && self.cancel_drag() {
            ui.ctx().request_repaint();
        }
        let floating = self.state.position == Position::Floating;
        let area = if floating { canvas } else { dock };
        let fill_slot = slot && !floating;
        let compact = !floating && super::PanelStyle::compact(ui.ctx());
        let gap = if fill_slot || compact { 0.0 } else { FLOATING_GAP };
        if area.height() < super::panel_min_height(compact) || !area.is_positive() {
            if self.cancel_drag() {
                ui.ctx().request_repaint();
            }
            // A card squeezed out of its column can't measure itself, so it asks for an even
            // share again rather than keeping a height that would keep it hidden.
            if !floating && !collapsed && self.wanted.take().is_some() {
                relayout(ui.ctx());
            }
            return (Rect::NOTHING, false, false);
        }
        // Floating slot and resizable cards keep their own size; docked resizable cards keep
        // their own width. Docked slot cards always take the column's width.
        let own_width = (resizable && floating) || inspector;
        let requested = if resizable && floating {
            self.state.size.unwrap_or([width, DEFAULT_FLOATING_HEIGHT])
        } else if inspector {
            [self.state.size.map_or(width, |size| size[0]), DEFAULT_FLOATING_HEIGHT]
        } else {
            [width, DEFAULT_FLOATING_HEIGHT]
        };
        // A dock can be narrower than the canvas. Fit this frame without changing the saved size.
        let room = (area.size().min(canvas.size()) - vec2(2.0 * gap, 2.0 * gap)).max(vec2(1.0, 1.0));
        let width = if self.lower {
            room.x
        } else if own_width {
            requested[0].clamp(240.0_f32.min(room.x), room.x)
        } else {
            requested[0].min(room.x)
        };
        let height = if resizable && floating {
            requested[1].clamp(180.0_f32.min(room.y), room.y)
        } else if floating {
            requested[1].min(room.y)
        } else {
            area.height() - 2.0 * gap
        };
        let frame = super::panel_frame(ui.ctx(), floating);
        let margins = frame.total_margin().sum();
        let body_height = (height - margins.y - FLOATING_HEADER - Tokens::get().space_8).max(0.0);
        let bounds = canvas.shrink(gap);
        let desired = if floating {
            self.state.at.map(|[x, y]| canvas.min + vec2(x, y)).unwrap_or(bounds.min + vec2(32.0, 32.0))
        } else {
            pos2(if self.state.position == Position::Left { area.left() + gap } else { area.right() - width - gap }, area.top() + gap)
        };
        let header_height = if compact { margins.y + FLOATING_HEADER } else { super::card_header_height() };
        let visible_height = if resizable && floating && !collapsed {
            height
        } else if collapsed && let Some(collapsed_height) = self.collapsed_height {
            collapsed_height.max(header_height)
        } else {
            header_height
        };
        let at = pos2(
            desired.x.clamp(bounds.left(), (bounds.right() - width).max(bounds.left())),
            desired.y.clamp(bounds.top(), (bounds.bottom() - visible_height).max(bounds.top())),
        );
        let body_height = body_height.min((bounds.bottom() - at.y - margins.y - FLOATING_HEADER - Tokens::get().space_8).max(0.0));
        let t = Tokens::get();
        let scope = format!("panel:{title}");
        let collapsed_strip = self.lower && collapsed && !floating;
        let shown = egui::Area::new(id)
            .enabled(ui.is_enabled())
            .order(egui::Order::Middle)
            .fixed_pos(at)
            .movable(false)
            .constrain(false)
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                // Measure the whole summary, but keep its paint inside this frame's reservation
                // until relayout catches up with a new summary or a change in wrapping.
                if collapsed_strip {
                    ui.shrink_clip_rect(area);
                }
                if !collapsed {
                    ui.set_max_height(height);
                }
                let frame = frame.show(ui, |ui| {
                    ui.set_width(width - margins.x);
                    let fill = slot || (resizable && floating) || self.lower;
                    if fill && !collapsed {
                        ui.set_min_height((height - margins.y).max(0.0));
                    }
                    ui.spacing_mut().item_spacing.y = t.space_2;
                    let mut collapse = false;
                    ui.horizontal(|ui| {
                        let header_width = (width - margins.x).min(ui.available_width());
                        let spacing = ui.spacing().item_spacing.x;
                        let close_width = if dismissible { FLOATING_HEADER + spacing } else { 0.0 };
                        let remaining = (header_width - 44.0 - 2.0 * spacing - close_width).max(1.0);
                        let (id, header) = ui.allocate_space(vec2(remaining, FLOATING_HEADER));
                        let response = super::panel_header_control(ui, id, header, title, true);
                        crate::automation::publish(ui, &response, format!("{scope}:drag"));
                        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), format!("Move {title}")));
                        self.drag_header(&response, Rect::from_min_size(at, vec2(width, height)), canvas);
                        response.on_hover_cursor(egui::CursorIcon::Grab);
                        let (more_id, more_rect) = ui.allocate_space(vec2(22.0, FLOATING_HEADER));
                        let more_label = format!("{title} position");
                        let more = solidcraft_ui_kit::panel_host_control(
                            ui,
                            more_id,
                            more_rect,
                            solidcraft_ui_kit::HostChrome {
                                label: &more_label,
                                icon: Some("dots"),
                                icon_only: true,
                                attention: false,
                                selected: false,
                                enabled: ui.is_enabled(),
                                drag: false,
                                title: false,
                                grip_only: false,
                                rtl: false,
                            },
                        );
                        crate::automation::publish(ui, &more, format!("{scope}:position"));
                        egui::Popup::menu(&more).frame(menu::frame()).show(|ui| {
                            for (position, label, key) in [
                                (Position::Floating, "Float", "float"),
                                (Position::Left, "Dock left", "left"),
                                (Position::Right, "Dock right", "right"),
                            ] {
                                if MenuItem::new(label).named(&format!("{scope}:position:{key}")).choice(self.state.position == position).show(ui) {
                                    let offset = at - canvas.min;
                                    self.set_position(position, Some([offset.x, offset.y]));
                                    ui.close();
                                    ui.ctx().request_repaint();
                                }
                            }
                            if (resizable && floating) || (inspector && (self.state.size.is_some() || self.lower_height.is_some())) {
                                menu::separator(ui);
                                if floating && MenuItem::new(&format!("Expand {title}")).named(&format!("{scope}:expand")).show(ui) {
                                    self.state.size = Some([bounds.width(), bounds.height()]);
                                    self.state.at = Some([FLOATING_GAP, FLOATING_GAP]);
                                    ui.ctx().request_repaint();
                                }
                                if MenuItem::new(&format!("Reset {title} size")).named(&format!("{scope}:reset_size")).show(ui) {
                                    self.state.size = None;
                                    self.lower_height = None;
                                    ui.ctx().request_repaint();
                                }
                            }
                        });
                        let (id, rect) = ui.allocate_space(vec2(22.0, FLOATING_HEADER));
                        let label = format!("{} {title}", if collapsed { "Expand" } else { "Collapse" });
                        let response = solidcraft_ui_kit::panel_host_disclosure(ui, id, rect, &label, ui.is_enabled(), collapsed, true);
                        crate::automation::publish(ui, &response, format!("{scope}:collapse"));
                        if let CardKind::Resizable(Some(alias)) | CardKind::Browser(alias) = kind {
                            crate::automation::publish(ui, &response, alias.to_owned());
                        }
                        collapse = response.clicked();
                        if dismissible {
                            let (_, rect) = ui.allocate_space(vec2(FLOATING_HEADER, FLOATING_HEADER));
                            close = super::panel_close(ui, title, rect);
                        }
                    });
                    // How much taller the body would need to be to show everything.
                    let mut hidden = None;
                    if collapsed && let Some(fallback) = collapsed_summary.last() {
                        let inner_width = (width - margins.x).max(1.0);
                        let font = egui::TextStyle::Body.resolve(ui.style());
                        let chosen = collapsed_summary
                            .iter()
                            .find(|text| ui.painter().layout_no_wrap((*text).clone(), font.clone(), t.text).size().x <= inner_width)
                            .unwrap_or(fallback);
                        ui.add(egui::Label::new(chosen).wrap());
                    } else if !collapsed && body_height > 0.0 {
                        ui.separator();
                        let scrolled = if body_height < toolbar_min_height {
                            let area = egui::ScrollArea::vertical().max_height(body_height).min_scrolled_height(0.0).auto_shrink([false, !fill]);
                            super::show_beside_scrollbar(ui, area, |ui| {
                                toolbar(ui);
                                add(ui, body_height);
                            })
                        } else {
                            let start = ui.next_widget_position().y;
                            toolbar(ui);
                            let toolbar_height = (ui.next_widget_position().y - start).max(0.0);
                            let max_body = (body_height - toolbar_height).max(0.0);
                            let area = egui::ScrollArea::vertical()
                                .max_height(max_body)
                                .min_scrolled_height(0.0)
                                .auto_shrink([false, !fill]);
                            super::show_beside_scrollbar(ui, area, |ui| add(ui, max_body))
                        };
                        // Content that fits needs no more than the card's drawn height.
                        hidden = Some((scrolled.content_size.y - scrolled.inner_rect.height()).max(0.0));
                    }
                    (collapse, hidden)
                });
                let (collapse, hidden) = frame.inner;
                let sizing = ui.is_sizing_pass();
                let shown = frame.response.rect.height();
                if collapsed {
                    let measured = (!collapsed_summary.is_empty()).then(|| shown.ceil());
                    if !sizing && self.collapsed_height != measured {
                        self.collapsed_height = measured;
                        relayout(ui.ctx());
                    }
                }
                // Docked cards report the slot height that would show their whole body, so a
                // shared column can give spare room to the cards that need it. Cards that fill
                // their slot take whatever the column offers.
                if !floating && !slot {
                    let slot_wanted = |height: f32| Some((height + 2.0 * gap).ceil().max(super::panel_min_height(compact)));
                    let wanted = if collapsed {
                        slot_wanted(shown)
                    } else if self.full_height {
                        None
                    } else {
                        match hidden {
                            // No room for the body: ask for an even share and measure next frame,
                            // rather than keeping a height that would hide the body for good.
                            None => None,
                            // The body overflows: ask for the rest.
                            Some(hidden) if hidden > 0.5 => slot_wanted(shown + hidden),
                            // Shorter than its room: this is the card's natural height.
                            Some(_) if shown < height - 1.0 => slot_wanted(shown),
                            // Exactly filling its room, as cards that scroll inside do, tells
                            // nothing new: keep the last answer, so they keep sharing evenly.
                            Some(_) => self.wanted,
                        }
                    };
                    // A sizing pass lays the card out invisibly at no particular height.
                    if !sizing && self.wanted != wanted {
                        self.wanted = wanted;
                        relayout(ui.ctx());
                    }
                }
                if resizable && !collapsed && (floating || !slot) {
                    self.resize_edges(ui, id, title, frame.response.rect, canvas, dock);
                }
                if compact {
                    let right = self.state.position == Position::Right;
                    super::paint_dividers(ui.painter(), frame.response.rect, super::Dividers::edge_card(frame.response.rect, area, right));
                }
                collapse
            });
        if self.drag.is_some()
            && !ui.ctx().input(|i| i.modifiers.shift)
            && let Some(pointer) = ui.ctx().input(|i| i.pointer.interact_pos())
        {
            let side = self.snap(canvas, pointer, width);
            if side != Position::Floating && self.column {
                self.insertion = Some((side, pointer.y, false));
            } else if side != Position::Floating {
                // Preview the docked gap the release will produce, not the dragged card's own.
                let docked_gap = if slot || super::PanelStyle::compact(ui.ctx()) { 0.0 } else { FLOATING_GAP };
                let bounds = canvas.shrink(docked_gap);
                let target = Rect::from_min_size(
                    pos2(if side == Position::Left { bounds.left() } else { bounds.right() - width }, bounds.top()),
                    vec2(width, bounds.height()),
                );
                let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, id.with("dock_preview")));
                p.rect_filled(target, FLOATING_RADIUS, t.accent_soft.gamma_multiply(0.7));
                p.rect_stroke(target, FLOATING_RADIUS, Stroke::new(2.0, t.accent), StrokeKind::Inside);
            }
        }
        if close {
            self.cancel_drag();
        }
        let rect = if collapsed_strip { shown.response.rect.intersect(area) } else { shown.response.rect };
        (rect, shown.inner, close)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::PanelStyle;

    #[test]
    fn responsive_inspector_switches_edges_without_losing_resize_or_explicit_placement() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let mut panel = Panel::new(Position::Right);
        let draw = |panel: &mut Panel, width, collapsed| {
            let canvas = Rect::from_min_size(pos2(40., 80.), vec2(width, 700.));
            let mut rect = Rect::NOTHING;
            for _ in 0..3 {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    PanelStyle::Compact.publish(ui.ctx());
                    rect = panel.show_responsive(ui, Id::unique("embedded"), "DRC", canvas, canvas, collapsed, 344., "collapse", None, &[], |_, _| {}).0;
                });
                output.textures_delta.clear();
            }
            rect
        };
        assert_eq!(draw(&mut panel, 1100., false).width(), 344.);
        let lower = draw(&mut panel, 520., false);
        assert_eq!(lower.width(), 520.);
        assert_eq!(lower.bottom(), 780.);
        panel.lower_height = Some(240.);
        assert!(draw(&mut panel, 520., true).height() < 240.);
        assert_eq!(draw(&mut panel, 520., false).height(), 240.);
        assert!(panel.set_position(Position::Right, None));
        assert_eq!(draw(&mut panel, 520., false).width(), 344.);
        assert!(panel.set_position(Position::Left, None));
        assert_eq!(draw(&mut panel, 520., false).left(), 40.);
    }

    /// Dragging the responsive right card across its lower-strip breakpoint must keep the
    /// width sash alive through reversal or release, clear resize state on release, and only
    /// then evaluate the responsive default so a later Escape cannot revert the resize.
    #[test]
    fn responsive_width_drag_survives_breakpoint_and_clears_on_release() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let canvas = Rect::from_min_size(pos2(0., 0.), vec2(800., 700.));
        let mut panel = Panel::new(Position::Right);
        let step = |panel: &mut Panel, events: Vec<egui::Event>| {
            let mut rect = Rect::NOTHING;
            let raw = egui::RawInput { screen_rect: Some(canvas), events, ..egui::RawInput::default() };
            let mut output = ctx.run_ui(raw, |ui| {
                PanelStyle::Compact.publish(ui.ctx());
                rect = panel
                    .show_responsive(ui, Id::unique("responsive_drag"), "DRC", canvas, canvas, false, 344., "collapse", None, &[], |ui, _| {
                        ui.allocate_space(vec2(100., 240.));
                    })
                    .0;
            });
            output.textures_delta.clear();
            rect
        };
        let press = |at: Pos2| {
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
            ]
        };
        let move_to = |at: Pos2| vec![egui::Event::PointerMoved(at)];
        let release = |at: Pos2| {
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
            ]
        };
        let escape =
            || vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }];

        let mut rect = Rect::NOTHING;
        for _ in 0..3 {
            rect = step(&mut panel, Vec::new());
        }
        assert!((rect.width() - 344.).abs() <= 1., "{rect:?}");
        assert!(rect.height() >= 200., "{rect:?}");
        assert!(panel.lower_strip(canvas, 344., false).is_none());
        assert!(!panel.is_dragging());

        // 1. Drag from 344 to 480 (800 < 480 + 340), hold for another frame, then drag back to 320 and release.
        let start = pos2(rect.left() + 2., rect.center().y);
        let wide = pos2(start.x - 136., start.y);
        let narrow = pos2(start.x + 24., start.y);
        step(&mut panel, press(start));
        step(&mut panel, move_to(wide));
        rect = step(&mut panel, move_to(wide));
        assert!(panel.is_dragging(), "width sash stays active past the breakpoint");
        assert!(panel.lower_strip(canvas, 344., false).is_none(), "must not flip to lower strip mid-drag");
        assert!((rect.width() - 480.).abs() <= 2., "expected ~480 wide while dragging: {rect:?}");
        // Hold another frame past the breakpoint, then shrink back.
        rect = step(&mut panel, move_to(wide));
        assert!(panel.is_dragging());
        assert!((rect.width() - 480.).abs() <= 2., "{rect:?}");
        step(&mut panel, move_to(narrow));
        rect = step(&mut panel, move_to(narrow));
        assert!(panel.is_dragging());
        assert!((rect.width() - 320.).abs() <= 2., "dragging back must shrink width: {rect:?}");
        step(&mut panel, release(narrow));
        rect = step(&mut panel, Vec::new());
        assert!(!panel.is_dragging(), "release clears resize state");
        assert!(panel.lower_strip(canvas, 344., false).is_none());
        assert!((rect.width() - 320.).abs() <= 2., "{rect:?}");
        step(&mut panel, escape());
        rect = step(&mut panel, Vec::new());
        assert!((rect.width() - 320.).abs() <= 2., "Escape after release must not revert width: {rect:?}");

        // 2. Drag past the breakpoint to 480, hold, and release beyond it.
        let start = pos2(rect.left() + 2., rect.center().y);
        let beyond = pos2(start.x - 160., start.y);
        step(&mut panel, press(start));
        step(&mut panel, move_to(beyond));
        rect = step(&mut panel, move_to(beyond));
        assert!(panel.is_dragging());
        assert!(panel.lower_strip(canvas, 344., false).is_none());
        assert!((rect.width() - 480.).abs() <= 2., "{rect:?}");
        step(&mut panel, release(beyond));
        assert!(!panel.is_dragging(), "release beyond breakpoint must observe drag_stopped");
        rect = step(&mut panel, Vec::new());
        assert!(panel.lower_strip(canvas, 344., false).is_some(), "responsive default evaluates after release");
        assert!((rect.width() - 800.).abs() <= 1., "card reflows to lower strip after release: {rect:?}");
        let committed_width = panel.saved_state().size.expect("committed width")[0];
        assert!((committed_width - 480.).abs() <= 2., "{committed_width}");

        // Escape after release must not roll back the committed resize.
        step(&mut panel, escape());
        rect = step(&mut panel, Vec::new());
        assert!(!panel.is_dragging());
        assert!(panel.lower_strip(canvas, 344., false).is_some());
        assert!((rect.width() - 800.).abs() <= 1., "{rect:?}");
        assert!((panel.saved_state().size.unwrap()[0] - committed_width).abs() <= 0.5);
    }

    /// The contextual renderer must not lift a bottom-aligned Compact header above its short dock.
    #[test]
    fn compact_contextual_card_stays_inside_a_short_bottom_dock() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let canvas = Rect::from_min_max(pos2(0., 0.), pos2(600., 1000.));
        let dock = Rect::from_min_max(pos2(0., 960.), pos2(600., 1000.));
        for slot in [false, true] {
            let mut panel = Panel::new(Position::Right);
            let before = panel.saved_state();
            let mut rect = Rect::NOTHING;
            for _ in 0..3 {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    PanelStyle::Compact.publish(ui.ctx());
                    rect = if slot {
                        panel.show_in_slot(ui, Id::unique("short contextual slot"), "Card", canvas, dock, false, |_| {}).0
                    } else {
                        panel.show(ui, Id::unique("short contextual card"), "Card", canvas, dock, false, 240., |_| {}).0
                    };
                });
                output.textures_delta.clear();
            }
            assert!(rect.is_positive(), "{rect:?}");
            assert!(rect.top() >= dock.top() - 0.5 && rect.bottom() <= dock.bottom() + 0.5, "{rect:?} must stay in {dock:?}");
            assert_eq!(panel.saved_state(), before);
        }
    }

    /// Content that scrolls ends before the scrollbar instead of running under it, in every card
    /// that scrolls its own body; content that fits still gets the card's full width.
    #[test]
    fn a_scrolling_body_leaves_room_for_its_scrollbar() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        // The scrollbar's space opens gradually; measure it fully open.
        ctx.all_styles_mut(|style| style.animation_time = 0.);
        let area = Rect::from_min_size(pos2(0., 0.), vec2(600., 400.));
        let id = Id::unique("scrolling card");
        type Show = fn(&Ui, Id, Rect, &mut dyn FnMut(&mut Ui));
        let cards: [(&str, Show); 4] = [
            ("contextual", |ui, id, area, add| {
                Panel::new(Position::Right).show(ui, id, "Card", area, area, false, 260., add);
            }),
            ("slot", |ui, id, area, add| {
                Panel::new(Position::Right).show_in_slot(ui, id, "Card", area, area, false, add);
            }),
            ("short with toolbar", |ui, id, area, add| {
                Panel::new(Position::Right).show_with_toolbar(ui, id, "Card", area, area, false, 260., 1000., |_| {}, add);
            }),
            ("edge", |ui, id, area, add| {
                super::super::floating_card_width(ui, id, "Card", area, false, true, 260., add);
            }),
        ];
        for panel_style in [PanelStyle::Compact, PanelStyle::Floating] {
            for (index, (name, show)) in cards.iter().enumerate() {
                let field_width = |content_height: f32| {
                    let mut field = 0.;
                    for _ in 0..4 {
                        let output = ctx.run_ui(egui::RawInput { screen_rect: Some(area), ..Default::default() }, |ui| {
                            panel_style.publish(ui.ctx());
                            show(ui, id.with(index), area, &mut |ui| {
                                field = ui.allocate_space(vec2(ui.available_width(), content_height)).1.intersect(ui.clip_rect()).width();
                                let inner = ui.spacing().scroll;
                                assert_eq!(inner, ui.ctx().global_style().spacing.scroll, "scroll areas inside the body keep the theme's style");
                            });
                        });
                        output.drop_without_applying_deltas();
                    }
                    field
                };
                let (fits, scrolls) = (field_width(20.), field_width(2000.));
                let style = ctx.global_style().spacing.scroll;
                let bar = style.bar_width + style.bar_outer_margin;
                assert!(
                    bar > 0. && (fits - scrolls - bar).abs() <= 0.5,
                    "{panel_style:?} {name}: {fits} wide, {scrolls} beside a {bar} wide scrollbar"
                );
            }
        }
    }

    #[test]
    fn power_tree_width_fits_the_dock_without_losing_the_floating_size() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let canvas = Rect::from_min_size(pos2(0., 0.), vec2(1200., 900.));
        let dock = Rect::from_min_size(pos2(400., 100.), vec2(320., 700.));
        for style in [PanelStyle::Compact, PanelStyle::Floating] {
            let mut panel = Panel::new(Position::Left);
            panel.state.size = Some([560., 520.]);
            for position in [Position::Left, Position::Right, Position::Floating] {
                panel.set_position(position, None);
                let mut rect = Rect::NOTHING;
                for _ in 0..3 {
                    let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                        style.publish(ui.ctx());
                        rect = panel.show_resizable(ui, Id::unique("tree"), "Power Tree", canvas, dock, false, 560., |_| {}).0;
                    });
                    output.drop_without_applying_deltas();
                }
                assert_eq!(panel.saved_state().size, Some([560., 520.]));
                if position == Position::Floating {
                    assert!((rect.width() - 560.).abs() <= 1., "{rect:?}");
                } else {
                    assert!(rect.is_positive() && dock.expand(0.5).contains_rect(rect), "{style:?} {position:?} {rect:?}");
                }
            }
        }
    }

    /// A resizable card keeps its own width when docked and its own size when floating,
    /// and a docked one offers only the width sash that faces the canvas.
    #[test]
    fn resizable_card_takes_its_size_from_state() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        ctx.enable_accesskit();
        let canvas = Rect::from_min_max(pos2(0., 0.), pos2(1200., 900.));
        let dock = Rect::from_min_max(pos2(0., 100.), pos2(1200., 700.));
        let show = |panel: &mut Panel, collapsed| {
            let (mut rect, mut labels) = (Rect::NOTHING, Vec::new());
            for _ in 0..3 {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    PanelStyle::Compact.publish(ui.ctx());
                    rect = panel
                        .show_resizable(ui, Id::unique("resizable card"), "Card", canvas, dock, collapsed, 260., |ui| {
                            ui.label("body");
                        })
                        .0;
                });
                labels = output
                    .platform_output
                    .accesskit_update
                    .take()
                    .map(|update| update.nodes.into_iter().filter_map(|(_, node)| node.label().map(str::to_owned)).collect())
                    .unwrap_or_default();
                output.textures_delta.clear();
            }
            (rect, labels)
        };
        let has = |labels: &[String], label: &str| labels.iter().any(|l| l == label);

        let mut panel = Panel::new(Position::Right);
        let (rect, labels) = show(&mut panel, false);
        assert!((rect.width() - 260.).abs() <= 1., "the default width applies until resized: {rect:?}");
        assert!(rect.top() >= dock.top() - 0.5 && rect.bottom() <= dock.bottom() + 0.5, "{rect:?} stays in {dock:?}");
        assert!(has(&labels, "Resize Card width from left"), "{labels:?}");
        assert!(!has(&labels, "Resize Card height") && !has(&labels, "Resize Card width"), "{labels:?}");

        panel = Panel::from_state(PanelState { dock_last: false, dock_index: None, position: Position::Right, at: None, size: Some([400., 300.]) });
        let (rect, _) = show(&mut panel, false);
        assert!((rect.width() - 400.).abs() <= 1., "a docked card keeps its own width: {rect:?}");
        assert!((rect.right() - dock.right()).abs() <= FLOATING_GAP + 0.5, "{rect:?} stays on the right edge");

        panel = Panel::from_state(PanelState {
            dock_last: false,
            dock_index: None,
            position: Position::Floating,
            at: Some([100., 50.]),
            size: Some([420., 500.]),
        });
        let (rect, labels) = show(&mut panel, false);
        assert!((rect.width() - 420.).abs() <= 1. && (rect.height() - 500.).abs() <= 1., "floating keeps its size: {rect:?}");
        assert!((panel.resizable_height(canvas, dock) - 500.).abs() <= 0.5);
        for label in ["Resize Card width from left", "Resize Card width", "Resize Card height"] {
            assert!(has(&labels, label), "{label} in {labels:?}");
        }
        panel.set_position(Position::Floating, Some([100., 700.]));
        let (header, _) = show(&mut panel, true);
        assert!((header.top() - 700.).abs() <= 1., "{header:?}");
        let (expanded, _) = show(&mut panel, false);
        assert!(expanded.bottom() <= canvas.bottom() && (expanded.height() - 500.).abs() <= 1., "{expanded:?}");
    }

    #[test]
    fn responsive_lower_strip_reset_size_clears_lower_height() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        ctx.enable_accesskit();
        let canvas = Rect::from_min_size(pos2(0., 0.), vec2(520., 700.));
        let mut panel = Panel::new(Position::Right);
        panel.lower_height = Some(260.);
        let step = |panel: &mut Panel, events: Vec<egui::Event>| {
            let mut rect = Rect::NOTHING;
            let raw = egui::RawInput { screen_rect: Some(canvas), events, ..egui::RawInput::default() };
            let mut output = ctx.run_ui(raw, |ui| {
                PanelStyle::Compact.publish(ui.ctx());
                rect = panel
                    .show_responsive(ui, Id::unique("lower_reset"), "DRC", canvas, canvas, false, 344., "collapse", None, &[], |ui, _| {
                        ui.label("body");
                    })
                    .0;
            });
            let nodes: Vec<(String, Rect)> = output
                .platform_output
                .accesskit_update
                .take()
                .map(|update| {
                    update
                        .nodes
                        .into_iter()
                        .filter_map(|(_, node)| {
                            let label = node.label()?.to_owned();
                            let b = node.bounds()?;
                            Some((label, Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32))))
                        })
                        .collect()
                })
                .unwrap_or_default();
            output.textures_delta.clear();
            (rect, nodes)
        };
        let click = |at: Pos2| {
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
            ]
        };

        let (mut rect, mut nodes) = (Rect::NOTHING, Vec::new());
        for _ in 0..3 {
            (rect, nodes) = step(&mut panel, Vec::new());
        }
        assert!((rect.height() - 260.).abs() <= 1., "{rect:?}");

        let pos_btn = nodes.iter().find(|(l, _)| l == "DRC position").expect("position button").1.center();
        let (_, _) = step(&mut panel, click(pos_btn));
        let (_, nodes) = step(&mut panel, Vec::new());
        let reset_btn = nodes.iter().find(|(l, _)| l == "Reset DRC size").expect("Reset DRC size menu item").1.center();
        step(&mut panel, click(reset_btn));
        let (reset_rect, _) = step(&mut panel, Vec::new());
        assert_eq!(panel.lower_height, None);
        assert!((reset_rect.height() - 320.).abs() <= 1., "expected lower strip to return to default height: {reset_rect:?}");
    }

    /// A wrapped summary can exceed 40% of a short pane. It must not cover the board above
    /// the reserved strip or paint into the next pane while its new height is being measured.
    #[test]
    fn responsive_collapsed_summary_stays_in_short_lower_strip() {
        for style in [PanelStyle::Compact, PanelStyle::Floating] {
            let ctx = egui::Context::default();
            crate::install(&ctx);
            let mut panel = Panel::new(Position::Right);
            let id = Id::unique("short");
            let summary = ["Check canceled · Not passed · incomplete · 0 matches · 15 total · 12 errors · 3 warnings".to_owned()];
            for width in [600., 240.] {
                let canvas = Rect::from_min_size(pos2(40., 80.), vec2(width, 160.));
                let mut visible = false;
                for _ in 0..3 {
                    let mut strip = canvas;
                    let mut rect = Rect::NOTHING;
                    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                        style.publish(ui.ctx());
                        strip.min.y = canvas.bottom() - panel.lower_strip(canvas, 344., true).unwrap();
                        rect = panel.show_responsive(ui, id, "DRC", canvas, canvas, true, 344., "collapse", None, &summary, |_, _| {}).0;
                    });
                    output.textures_delta.clear();
                    assert!(rect.is_positive() && strip.contains_rect(rect), "{style:?}: {rect:?} outside {strip:?}");
                    visible = false;
                    for clipped in &output.shapes {
                        if let egui::Shape::Text(text) = &clipped.shape
                            && text.galley.text() == summary[0]
                        {
                            let bounds = Rect::from_min_size(text.pos, text.galley.size());
                            assert!(strip.contains_rect(bounds.intersect(clipped.clip_rect)));
                            visible = !text.galley.elided && clipped.clip_rect.contains_rect(bounds) && rect.contains_rect(bounds);
                        }
                    }
                }
                assert!(visible, "{style:?}: missing settled summary at {width}");
                assert!(panel.lower_strip(canvas, 344., true).unwrap() >= panel.collapsed_height.unwrap() + 2. * FLOATING_GAP);
            }
            assert!(panel.collapsed_height.unwrap() > 160. * 0.4);
        }
    }

    #[test]
    fn responsive_collapsed_summary_picks_width_aware_candidate_and_reserves_lower_strip_height() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let mut panel = Panel::new(Position::Right);
        let candidates = vec![
            "Not passed · incomplete · 0 matches · 15 total · 12 errors · 3 warnings".to_owned(),
            "Not passed · incomplete · 0 matches · 15 total".to_owned(),
            "Not passed · incomplete · 0/15".to_owned(),
        ];
        let draw = |panel: &mut Panel, width: f32, summary: &[String]| {
            let canvas = Rect::from_min_size(pos2(0., 0.), vec2(width, 600.));
            let mut rect = Rect::NOTHING;
            let mut texts = Vec::new();
            for _ in 0..3 {
                let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(canvas), ..egui::RawInput::default() }, |ui| {
                    PanelStyle::Compact.publish(ui.ctx());
                    rect = panel
                        .show_responsive(ui, Id::unique("collapsed_summary"), "DRC", canvas, canvas, true, 344., "collapse", None, summary, |_, _| {})
                        .0;
                });
                output.textures_delta.clear();
                texts = output
                    .shapes
                    .iter()
                    .filter_map(|clipped| match &clipped.shape {
                        egui::Shape::Text(text) => {
                            let bounds = Rect::from_min_size(text.pos, text.galley.size());
                            (!text.galley.elided && clipped.clip_rect.contains_rect(bounds) && rect.contains_rect(bounds))
                                .then(|| text.galley.text().to_owned())
                        }
                        _ => None,
                    })
                    .collect();
            }
            (rect, texts)
        };

        // Narrow lower strip fits compact candidate without elision and grows lower_strip height.
        let (narrow_rect, narrow_texts) = draw(&mut panel, 280., &candidates);
        let narrow_canvas = Rect::from_min_size(pos2(0., 0.), vec2(280., 600.));
        assert!(panel.lower_strip(narrow_canvas, 344., true).unwrap() > super::super::card_header_height() + 2. * FLOATING_GAP);
        assert!(narrow_texts.iter().any(|t| t == "Not passed · incomplete · 0/15"), "expected compact candidate: {narrow_texts:?}");
        assert!(narrow_rect.height() > super::super::card_header_height(), "{narrow_rect:?}");

        // Wide lower strip picks the full candidate without elision.
        let (_, wide_texts) = draw(&mut panel, 620., &candidates);
        assert!(
            wide_texts.iter().any(|t| t == "Not passed · incomplete · 0 matches · 15 total · 12 errors · 3 warnings"),
            "expected full candidate: {wide_texts:?}"
        );

        // Clearing the collapsed summary resets collapsed_height back to header-only height.
        let _ = draw(&mut panel, 280., &[]);
        assert_eq!(panel.collapsed_height, None);
    }
}
