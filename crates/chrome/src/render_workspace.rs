//! Shared presentation for the board render workspace.
use egui::{Color32, Context, Id, Pos2, Rect, Ui};
use solidcraft_ui_kit::view_compass::{self, Compass, ViewAxes};
use std::{collections::BTreeSet, fmt::Debug, hash::Hash};

use crate::workspace::{self, TreeIcon, TreeRow, tree_row};

pub use view_compass::{Drag, ViewAction};

/// The independent controls on a render-layer row.
pub enum LayerAction<K> {
    /// The substrate has no layer key.
    Toggle(Option<K>),
    EditColor(K),
}

/// Show independent substrate and layer visibility in a right-anchored workspace card.
/// Returns the bounds, collapse toggle, and action selected on a row.
pub fn layers_card<K: Copy + Ord + Hash + Debug>(
    ui: &Ui,
    id: Id,
    area: Rect,
    collapsed: bool,
    visible_layers: &BTreeSet<K>,
    layers: &[(K, &str, Color32)],
    substrate_visible: bool,
) -> (Rect, bool, Option<LayerAction<K>>) {
    let mut choice = None;
    let (rect, toggle) = workspace::floating_card_aligned(ui, id, "Layers", area, collapsed, true, |ui| {
        if layer_row(ui, id.with("substrate"), "Board substrate", TreeIcon::Board, substrate_visible).0 {
            choice = Some(LayerAction::Toggle(None));
        }
        for &(key, name, color) in layers {
            let visible = visible_layers.contains(&key);
            let (toggle_layer, edit_color) = layer_row(ui, id.with(key), name, TreeIcon::Layer { color, active: false, editable: true }, visible);
            if edit_color {
                choice = Some(LayerAction::EditColor(key));
            } else if toggle_layer {
                choice = Some(LayerAction::Toggle(Some(key)));
            }
        }
    });
    (rect, toggle, choice)
}

/// Toggle from the eye or row body. The swatch opens the color picker independently.
fn layer_row(ui: &mut Ui, id: Id, name: &str, icon: TreeIcon, visible: bool) -> (bool, bool) {
    ui.push_id(id, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let eye = crate::board::layer_visibility(ui, name, visible).clicked();
                let row = tree_row(
                    ui,
                    id,
                    &TreeRow { depth: 0, fold: None, icon: Some(icon), label: name, accessibility_label: Some(name), tip: name, selected: false },
                );
                (row.clicked || eye, row.icon_clicked)
            })
            .inner
        })
        .inner
    })
    .inner
}

/// Geometry categories controlled by the 3D workspace's visibility filters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Visibility {
    pub substrate: bool,
    pub tracks: bool,
    pub pours: bool,
    pub smd: bool,
    pub through_hole: bool,
    pub vias: bool,
    pub plating: bool,
    pub components: bool,
}

impl Visibility {
    pub const ALL: Self =
        Self { substrate: true, tracks: true, pours: true, smd: true, through_hole: true, vias: true, plating: true, components: true };
}

impl Default for Visibility {
    /// Show the assembled board and all geometry categories on open.
    fn default() -> Self {
        Self::ALL
    }
}

/// Render the view's category toggles in the same collapsible card as the workspace layers.
pub fn visibility_card(ui: &Ui, id: Id, area: Rect, collapsed: bool, visibility: &mut Visibility, use_layout_copper: &mut bool) -> (Rect, bool) {
    workspace::floating_card_aligned(ui, id, "Visibility filters", area, collapsed, true, |ui| {
        for (value, label) in [
            (&mut visibility.tracks, "Tracks"),
            (&mut visibility.pours, "Copper pours"),
            (&mut visibility.smd, "Surface-mount pads"),
            (&mut visibility.through_hole, "Through-hole pads"),
            (&mut visibility.vias, "Vias"),
            (&mut visibility.plating, "Plating"),
            (&mut visibility.components, "Components"),
        ] {
            crate::controls::checkbox(ui, value, label);
        }
        ui.separator();
        crate::controls::checkbox(ui, use_layout_copper, "Use layout colors for copper");
    })
}

/// Show a left-anchored Browser whenever a project has a board.
pub fn boards_card<K: Copy + Eq + Hash + Debug>(
    ui: &Ui,
    id: Id,
    area: Rect,
    collapsed: bool,
    boards: &[(K, &str)],
    selected: Option<K>,
) -> (Rect, bool, Option<K>) {
    if boards.is_empty() {
        return (Rect::NOTHING, false, None);
    }
    let mut choice = None;
    let (rect, toggle) = workspace::floating_card_with_id(ui, id, "Browser", area, collapsed, |ui| {
        choice = board_rows(ui, boards, selected);
    });
    (rect, toggle, choice)
}

/// Render one selectable workspace row with a stable identity.
fn view_row(ui: &mut Ui, id: Id, label: &str, icon: TreeIcon, selected: bool) -> bool {
    tree_row(ui, id, &TreeRow { depth: 0, fold: None, icon: Some(icon), label, accessibility_label: Some(label), tip: label, selected }).clicked
}

/// Share the board glyph and selection behavior between the Browser and Browse dialog.
fn board_rows<K: Copy + Eq + Hash + Debug>(ui: &mut Ui, boards: &[(K, &str)], selected: Option<K>) -> Option<K> {
    let mut choice = None;
    for &(id, name) in boards {
        if view_row(ui, ui.make_persistent_id(("render_board", id)), name, TreeIcon::Board, Some(id) == selected) {
            choice = Some(id);
        }
    }
    choice
}

/// Draw and handle the shared compass, keeping its dragging separate from canvas input.
pub fn compass(ui: &mut Ui, rect: Rect, axes: [[f64; 3]; 3], drag: &mut Drag) -> (Option<ViewAction>, Option<view_compass::OrbitStep>) {
    if !ui.is_enabled() {
        *drag = Drag::default();
    }
    let centre = rect.center();
    let may_start = ui.is_enabled() && ui.rect_contains_pointer(rect);
    let orbit = view_compass::orbit(ui, drag, may_start, |p| rect.contains(p));
    let [right, up, back] = axes;
    let action = view_compass::show(
        ui,
        &Compass {
            clip: rect,
            centre,
            axes: ViewAxes { right, up, back },
            hover: may_start.then(|| ui.input(|input| input.pointer.hover_pos())).flatten(),
            orbiting: orbit.orbiting,
            snap_hint: false,
            home_label: "Isometric view".into(),
            turn_around_label: Some("Flip board view".into()),
        },
    );
    (action, orbit.step)
}

/// Draw the normal Browser's board glyphs and rows inside the shared form surface.
pub fn browse_boards<K: Copy + Eq + Hash + Debug>(ctx: &Context, boards: &[(K, &str)], selected: &mut Option<K>) -> crate::catalog::FormAction {
    let can_open = boards.iter().any(|(id, _)| Some(*id) == *selected);
    crate::catalog::property_form_enabled(ctx, "browse_render_board", "Browse Boards", 360.0, "Open", can_open, |ui| {
        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
            if boards.is_empty() {
                ui.label("This project has no PCB.");
            }
            if let Some(choice) = board_rows(ui, boards, *selected) {
                *selected = Some(choice);
                ctx.request_repaint();
            }
        });
    })
}

/// Place the compass at the upper right, clipped to the pane bounds.
pub fn compass_rect(canvas: Rect) -> Rect {
    let size = 122.0;
    Rect::from_min_size(Pos2::new(canvas.right() - size - 8.0, canvas.top() + 8.0), egui::vec2(size, size)).intersect(canvas)
}

/// Show the active render step over the canvas using the app's panel surface and spinner.
pub fn render_notice(ui: &mut Ui, canvas: Rect, message: &str, busy: bool) {
    let t = crate::Tokens::get();
    let font = egui::FontId::proportional(t.font_body);
    let text_width = ui.painter().layout_no_wrap(message.to_owned(), font.clone(), t.text).size().x;
    let width = (text_width + if busy { 44.0 } else { 20.0 }).min(canvas.width());
    let rect = Rect::from_center_size(egui::pos2(canvas.center().x, (canvas.bottom() - 28.0).max(canvas.center().y)), egui::vec2(width, 30.0));
    let mut notice = ui.new_child(egui::UiBuilder::new().id_salt("render_notice").max_rect(rect).layout(egui::Layout::top_down(egui::Align::Center)));
    notice.set_clip_rect(ui.clip_rect().intersect(canvas));
    egui::Frame::new()
        .fill(t.panel)
        .stroke(egui::Stroke::new(1.0, t.border))
        .corner_radius(t.radius_lg)
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(&mut notice, |ui| {
            ui.horizontal(|ui| {
                if busy {
                    ui.add(egui::Spinner::new().size(14.0).color(t.text_dim));
                }
                ui.label(egui::RichText::new(message).font(font).color(t.text));
            });
        });
}

/// What the 3D workspace's Models card knows about the board's model states.
pub enum ModelCoverage<'a> {
    /// No check has run for the shown board yet.
    Unchecked,
    /// A check is running: models read so far, out of the distinct models to read.
    Checking { completed: usize, total: usize },
    /// The latest completed check. `stale` when the project changed since it ran.
    Checked { counts: &'a [(&'a str, usize)], rows: &'a [ModelRow<'a>], stale: bool },
    /// The check could not run or did not finish.
    Failed(&'a str),
}

/// One placed footprint whose model is not `bound`, as the Models card lists it.
pub struct ModelRow<'a> {
    pub reference: &'a str,
    pub state: &'a str,
    pub reason: Option<&'a str>,
}

/// Live target of the Models card's check button.
pub const CHECK_MODELS_HANDLE: &str = "render_models:check";

/// Show the board's 3D model coverage in a left-anchored workspace card: a count per state, each
/// footprint without a usable body with its state and reason, and a check button published as
/// [`CHECK_MODELS_HANDLE`]. Returns the bounds, the collapse toggle and whether a check was asked
/// for. The button is disabled while a check runs.
pub fn models_card(ui: &Ui, id: Id, area: Rect, collapsed: bool, coverage: &ModelCoverage<'_>) -> (Rect, bool, bool) {
    let mut check = false;
    let (rect, toggle) = workspace::floating_card_with_id(ui, id, "Models", area, collapsed, |ui| {
        let dim = crate::Tokens::get().text_dim;
        let label = match coverage {
            ModelCoverage::Unchecked | ModelCoverage::Failed(_) => "Check models",
            ModelCoverage::Checking { .. } => "Checking…",
            ModelCoverage::Checked { .. } => "Check again",
        };
        let running = matches!(coverage, ModelCoverage::Checking { .. });
        check = crate::controls::named_button(ui, !running, label, CHECK_MODELS_HANDLE).clicked();
        match coverage {
            ModelCoverage::Unchecked => {
                ui.label(egui::RichText::new("Reads each bound model and its STEP file.").color(dim));
            }
            ModelCoverage::Checking { completed, total } => {
                ui.label(egui::RichText::new(format!("{completed} of {total} models read")).color(dim));
            }
            ModelCoverage::Failed(message) => {
                ui.label(egui::RichText::new(*message).color(crate::Tokens::get().error));
            }
            ModelCoverage::Checked { counts, rows, stale } => {
                if *stale {
                    ui.label(egui::RichText::new("The board changed since this check.").color(dim));
                }
                for (state, count) in *counts {
                    ui.horizontal(|ui| {
                        ui.label(state.replace('_', " "));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(count.to_string()));
                    });
                }
                if !rows.is_empty() {
                    ui.separator();
                }
                for row in *rows {
                    let response = ui.label(format!("{}  {}", row.reference, row.state.replace('_', " ")));
                    if let Some(reason) = row.reason {
                        response.on_hover_text(reason);
                    }
                }
            }
        }
    });
    (rect, toggle, check)
}
