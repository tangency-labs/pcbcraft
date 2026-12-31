//! Shared presentation for the board render workspace.
use egui::{Color32, Context, Id, Pos2, Rect, Ui};
use solidcraft_ui_kit::view_compass::{self, Compass, ViewAxes};
use std::{collections::BTreeSet, fmt::Debug, hash::Hash};

use crate::workspace::{self, TreeIcon, TreeRow, tree_row};

pub use view_compass::{Drag, ViewAction};

/// View-local percentages shared by the filter rows and preview materials.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Opacity {
    pub substrate: u8,
    pub tracks: u8,
    pub pours: u8,
    pub smd: u8,
    pub through_hole: u8,
    pub vias: u8,
    pub plating: u8,
    pub components: u8,
}
impl Default for Opacity {
    fn default() -> Self {
        Self { substrate: 100, tracks: 100, pours: 100, smd: 100, through_hole: 100, vias: 100, plating: 100, components: 100 }
    }
}

/// Both cards affect the same view. A reset leaves the active net and visibility alone.
#[derive(Default)]
pub struct OpacityMenu {
    pub modified: bool,
    pub reset: bool,
}
impl OpacityMenu {
    /// Request a reset across both cards without changing visibility.
    fn show(&mut self, ui: &mut Ui) {
        ui.set_width(crate::Tokens::get().control_height * 7.0);
        if crate::MenuItem::new("Reset all opacity").enabled(self.modified).show(ui) {
            self.reset = true;
            ui.close();
        }
    }
}

/// Edit or reset a visible row’s percentage. Hidden rows keep their value.
fn opacity_field(ui: &mut Ui, name: &str, visible: bool, value: &mut u8) {
    let t = crate::Tokens::get();
    let label = format!("{name} opacity");
    let size = egui::vec2(36., t.control_height);
    let caption = if *value == 100 { String::new() } else { format!("{value}%") };
    let response = ui
        .add_enabled(
            visible,
            egui::Button::new(egui::RichText::new(caption).color(t.accent).size(t.font_label)).frame_when_inactive(false).min_size(size),
        )
        .accessible_name(&label)
        .on_hover_text(format!("{label} · {value}%"));
    crate::automation::publish(ui, &response, format!("button:{label}"));
    if *value == 100 {
        // The shared transparent-background artwork includes a model. A split disk
        // keeps the two tones legible at the size of a tree-row status glyph.
        let center = response.rect.center();
        let ink = if response.hovered() { t.text } else { t.text_dim.gamma_multiply(if visible { 0.72 } else { 0.34 }) };
        let painter = ui.painter();
        painter.circle_stroke(center, 5., egui::Stroke::new(1., ink));
        let mut left = response.rect;
        left.max.x = center.x;
        painter.with_clip_rect(left).circle_filled(center, 5., ink);
    }
    if !visible {
        return;
    }
    egui::Popup::menu(&response)
        .frame(crate::menu::frame())
        .align(egui::RectAlign::BOTTOM_END)
        .align_alternatives(&[egui::RectAlign::TOP_END])
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(t.control_height * 9.);
            ui.label(&label);
            ui.horizontal(|ui| {
                ui.spacing_mut().slider_width = t.control_height * 4.5;
                ui.add(egui::Slider::new(value, 0..=100).suffix("%")).accessible_name(&label);
                if crate::controls::enabled_button(ui, *value != 100, "Reset").clicked() {
                    *value = 100;
                }
            });
        });
}

/// The independent controls on a render-layer row.
pub enum LayerAction<K> {
    /// The substrate has no layer key.
    Toggle(Option<K>),
    EditColor(K),
}

/// Borrow this pane’s visibility and opacity settings for the layer card.
pub struct LayerSettings<'a, K> {
    pub menu: &'a mut OpacityMenu,
    pub visible: &'a BTreeSet<K>,
    pub substrate_visible: bool,
    pub substrate_opacity: &'a mut u8,
    pub opacity: &'a mut std::collections::BTreeMap<K, u8>,
}

/// Show independent substrate and layer visibility in a right-anchored workspace card.
/// Returns the bounds, collapse toggle, and action selected on a row.
/// Row edits update opacity in place. The menu can request a reset across both cards.
pub fn layers_card<K: Copy + Ord + Hash + Debug>(
    ui: &Ui,
    id: Id,
    area: Rect,
    collapsed: bool,
    settings: LayerSettings<'_, K>,
    layers: &[(K, &str, Color32)],
) -> (Rect, bool, Option<LayerAction<K>>) {
    let mut choice = None;
    let (rect, toggle) = workspace::floating_card_menu(
        ui,
        id,
        "Layers",
        area,
        collapsed,
        |ui| settings.menu.show(ui),
        |ui| {
            if layer_row(ui, id.with("substrate"), "Board substrate", TreeIcon::Board, settings.substrate_visible, settings.substrate_opacity).0 {
                choice = Some(LayerAction::Toggle(None));
            }

            for &(key, name, color) in layers {
                let mut value = settings.opacity.get(&key).copied().unwrap_or(100);
                let visible = settings.visible.contains(&key);
                let (toggle_layer, edit_color) =
                    layer_row(ui, id.with(key), name, TreeIcon::Layer { color, active: false, editable: true }, visible, &mut value);
                if value == 100 {
                    settings.opacity.remove(&key);
                } else {
                    settings.opacity.insert(key, value);
                }
                if edit_color {
                    choice = Some(LayerAction::EditColor(key));
                } else if toggle_layer {
                    choice = Some(LayerAction::Toggle(Some(key)));
                }
            }
        },
    );
    (rect, toggle, choice)
}

/// Toggle from the eye or row body. The swatch opens the color picker independently.
fn layer_row(ui: &mut Ui, id: Id, name: &str, icon: TreeIcon, visible: bool, value: &mut u8) -> (bool, bool) {
    ui.push_id(id, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let eye = crate::board::layer_visibility(ui, name, visible).clicked();
                opacity_field(ui, name, visible, value);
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

/// Edit category opacity in place and forward reset requests to the pane.
/// Render the view's category toggles in the same collapsible card as the workspace layers.
#[allow(clippy::too_many_arguments)]
pub fn visibility_card(
    ui: &Ui,
    id: Id,
    area: Rect,
    collapsed: bool,
    visibility: &mut Visibility,
    use_layout_copper: &mut bool,
    opacity: &mut Opacity,
    menu: &mut OpacityMenu,
) -> (Rect, bool) {
    workspace::floating_card_menu(
        ui,
        id,
        "Visibility filters",
        area,
        collapsed,
        |ui| menu.show(ui),
        |ui| {
            for (value, percent, label) in [
                (&mut visibility.tracks, &mut opacity.tracks, "Tracks"),
                (&mut visibility.pours, &mut opacity.pours, "Copper pours"),
                (&mut visibility.smd, &mut opacity.smd, "Surface-mount pads"),
                (&mut visibility.through_hole, &mut opacity.through_hole, "Through-hole pads"),
                (&mut visibility.vias, &mut opacity.vias, "Vias"),
                (&mut visibility.plating, &mut opacity.plating, "Plating"),
                (&mut visibility.components, &mut opacity.components, "Components"),
            ] {
                ui.horizontal(|ui| {
                    crate::controls::checkbox(ui, value, label);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| opacity_field(ui, label, *value, percent));
                });
            }
            ui.separator();
            crate::controls::checkbox(ui, use_layout_copper, "Use layout colors for copper");
        },
    )
}

/// Show a left-anchored Browser whenever a project has a board.
/// Invoke the inspector callback inside the expanded card for the active board.
pub fn boards_card<K: Copy + Eq + Hash + Debug>(
    ui: &Ui,
    id: Id,
    area: Rect,
    collapsed: bool,
    boards: &[(K, &str)],
    selected: Option<K>,
    inspector: impl FnOnce(&mut Ui),
) -> (Rect, bool, Option<K>) {
    if boards.is_empty() {
        return (Rect::NOTHING, false, None);
    }
    let mut choice = None;
    let (rect, toggle) = workspace::floating_card_with_id(ui, id, "Browser", area, collapsed, |ui| {
        choice = board_rows(ui, boards, selected);
        inspector(ui);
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
/// Long notices truncate to fit narrow panes while exposing the complete text on hover.
pub fn render_notice(ui: &mut Ui, canvas: Rect, message: &str, busy: bool) {
    let t = crate::Tokens::get();
    let font = egui::FontId::proportional(t.font_body);
    let text_width = ui.painter().layout_no_wrap(message.to_owned(), font.clone(), t.text).size().x;
    let max_width = (canvas.width() - 16.0).max(0.0);
    let width = (text_width + if busy { 44.0 } else { 20.0 }).min(max_width);
    if width <= 0.0 {
        return;
    }
    let rect = Rect::from_center_size(egui::pos2(canvas.center().x, (canvas.bottom() - 28.0).max(canvas.center().y)), egui::vec2(width, 30.0));
    let mut notice = ui.new_child(egui::UiBuilder::new().id_salt("render_notice").max_rect(rect).layout(egui::Layout::top_down(egui::Align::Center)));
    notice.set_clip_rect(ui.clip_rect().intersect(canvas));
    let response = egui::Frame::new()
        .fill(t.panel)
        .stroke(egui::Stroke::new(1.0, t.border))
        .corner_radius(t.radius_lg)
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(&mut notice, |ui| {
            ui.horizontal(|ui| {
                if busy {
                    ui.add(egui::Spinner::new().size(14.0).color(t.text_dim));
                }
                ui.add(
                    egui::Label::new(egui::RichText::new(message).font(font).color(t.text))
                        .selectable(false)
                        .truncate()
                        .show_tooltip_when_elided(false),
                );
            });
        })
        .response;
    notice.interact(response.rect, notice.scope_id().with("hover"), egui::Sense::hover()).on_hover_text(message);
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

/// Live target of the Models panel's check button.
pub const CHECK_MODELS_HANDLE: &str = "render_models:check";
/// Live target of the Models panel's collapse header. Its close button is `panel:Models:close`.
pub const MODELS_HEADER_HANDLE: &str = "render_models:collapse";

/// Height the Models panel needs for its header, so the host can keep it clear of other cards.
pub fn models_panel_min_height(ctx: &egui::Context) -> f32 {
    workspace::panel_min_height(workspace::PanelStyle::compact(ctx))
}

/// What the user asked of the Models panel this frame.
pub struct ModelsPanelResponse {
    /// The panel's bounds, or nothing when it did not fit.
    pub rect: Rect,
    /// The header was clicked to collapse or expand the body.
    pub toggle: bool,
    /// The close button was clicked.
    pub close: bool,
    /// The check button was clicked.
    pub check: bool,
}

/// Show the board's 3D model coverage in a closable, left-anchored workspace panel: a count per
/// state, each footprint without a usable body with its state and reason, and a check button
/// published as [`CHECK_MODELS_HANDLE`]. The button is disabled while a check runs. The caller
/// owns whether the panel is shown; closing it only reports the click.
pub fn models_panel(ui: &Ui, id: Id, area: Rect, collapsed: bool, coverage: &ModelCoverage<'_>) -> ModelsPanelResponse {
    let mut check = false;
    let width = (area.width() * 0.4).min(260.0);
    let (rect, toggle, close) = workspace::named_floating_card_width(ui, id, "Models", area, collapsed, false, width, MODELS_HEADER_HANDLE, |ui| {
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
    ModelsPanelResponse { rect, toggle, close, check }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    /// A narrow render pane truncates a multi-entity STEP refusal pill to stay inside its width
    /// while hovering the pill paints the complete diagnostic text in an unclipped tooltip.
    #[test]
    fn narrow_render_notice_truncates_pill_and_exposes_full_diagnostic_on_hover() {
        let message =
            "STEP preview refused 4 item(s): #10: unsupported surface; #20: open shell gap; #30: invalid face loop; #40: UNKNOWN_SURFACE entity";
        let ctx = egui::Context::default();
        crate::install(&ctx);
        ctx.global_style_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        let canvas = Rect::from_min_size(Pos2::new(20.0, 20.0), egui::vec2(220.0, 260.0));
        let render = |frame: u32, pointer: Option<Pos2>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 360.0))),
                time: Some(f64::from(frame) * 0.1),
                events: pointer.map(egui::Event::PointerMoved).into_iter().collect(),
                focused: true,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    render_notice(ui, canvas, message, false);
                });
            });
            output.textures_delta.clear();
            output
        };

        let initial = render(0, None);
        fn collect_texts<'a>(shape: &'a egui::Shape, out: &mut Vec<(&'a str, bool, f32)>) {
            match shape {
                egui::Shape::Text(glyphs) => out.push((glyphs.galley.text(), glyphs.galley.elided, glyphs.galley.rect.width())),
                egui::Shape::Vec(shapes) => {
                    for child in shapes {
                        collect_texts(child, out);
                    }
                }
                _ => {}
            }
        }
        fn collect_rects(shape: &egui::Shape, out: &mut Vec<Rect>) {
            match shape {
                egui::Shape::Rect(rect) => out.push(rect.rect),
                egui::Shape::Vec(shapes) => {
                    for child in shapes {
                        collect_rects(child, out);
                    }
                }
                _ => {}
            }
        }
        let mut rects = Vec::new();
        for clipped in &initial.shapes {
            collect_rects(&clipped.shape, &mut rects);
        }
        let pill_rect = rects
            .into_iter()
            .find(|rect| rect.height() >= 20.0 && rect.width() <= canvas.width() && canvas.contains_rect(*rect))
            .expect("render notice pill should stay within narrow canvas");
        assert!(pill_rect.width() <= canvas.width(), "pill width {} exceeded canvas {}", pill_rect.width(), canvas.width());
        let mut initial_texts = Vec::new();
        for clipped in &initial.shapes {
            collect_texts(&clipped.shape, &mut initial_texts);
        }
        assert!(
            initial_texts.iter().any(|(text, elided, width)| *text == message && *elided && *width <= canvas.width()),
            "narrow pill should elide long diagnostic within canvas width: {initial_texts:?}"
        );
        assert!(
            initial_texts.iter().all(|(text, elided, _)| *text != message || *elided),
            "unhovered narrow pill should not paint an unelided full tooltip: {initial_texts:?}"
        );

        let pointer = Some(pill_rect.center());
        render(1, pointer);
        let hovered = render(2, pointer);
        let mut hovered_texts = Vec::new();
        for clipped in &hovered.shapes {
            collect_texts(&clipped.shape, &mut hovered_texts);
        }
        assert!(
            hovered_texts.iter().any(|(text, elided, _)| *text == message && !*elided),
            "hovering narrow notice should expose full unelided diagnostic: {hovered_texts:?}"
        );
    }
}
