//! The navigation bar at the bottom of each schematic and PCB canvas (#773), drawn with the
//! shared toolkit's bar: its layout, slot buttons, tooltips and More overflow. PCBcraft's bar is
//! fixed, so the toolkit's Customise/Hide/Reset/Remove context menu, which needs stored
//! preferences and a customiser, is left out. The host owns the camera each command moves.
use egui::{Id, Rect, RectAlign, Response, Tooltip, Ui, pos2};
use solidcraft_ui_kit::nav_bar_layout;
pub use solidcraft_ui_kit::nav_bar_layout::BarLayout;
use solidcraft_ui_kit::navigation_bar::{self, Catalogue, NavigationBar, Slot};
use solidcraft_ui_kit::{Container, NAV_POPUP_GAP, NAV_TOOLTIP_DELAY, NavigationButton, NavigationEdge, NavigationKind, NavigationMenuRow, Surface};

/// What a click on the bar asks the canvas to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    ZoomOut,
    ZoomIn,
    Fit,
    ZoomToSelection,
}

macro_rules! slot {
    ($id:literal, $icon:literal) => {
        Slot {
            id: $id,
            kind: NavigationKind::Action,
            icon: $icon,
            label: $id,
            description: $id,
            command: None,
            needs_orbit: false,
            needs_pick: false,
            value_icons: &[],
        }
    };
}

/// The bar's buttons, left to right.
const SLOTS: &[Slot] = &[slot!("zoom_out", "zoom_out"), slot!("zoom_in", "zoom_in"), slot!("fit", "fit"), slot!("zoom_selection", "zoom_selection")];

static CATALOGUE: Catalogue =
    Catalogue { slots: SLOTS, default_bar: &["zoom_out", "zoom_in", "fit", "zoom_selection"], value_menus: &[], icon_menus: &[], strong: &[] };

/// The command, label and shortcut of slot `id`.
fn describe(id: &str, sheet: bool) -> (Command, &'static str, Option<&'static str>) {
    match id {
        "zoom_out" => (Command::ZoomOut, "Zoom out", sheet.then_some("-")),
        "zoom_in" => (Command::ZoomIn, "Zoom in", sheet.then_some("+")),
        "fit" => (Command::Fit, "Fit", None),
        _ => (Command::ZoomToSelection, "Zoom to selection", None),
    }
}

/// Anchor the themed tooltip beyond its trigger, with a hint when the canvas has no selection.
fn tooltip(response: &Response, along: Rect, edge: NavigationEdge, label: &str, shortcut: Option<&str>, missing_selection: bool) {
    let ctx = &response.ctx;
    let delay_id = response.id.with("nav_tooltip_delay");
    let disabled_hover = missing_selection && response.contains_pointer() && !ctx.input(|input| input.pointer.any_down());
    if !(response.hovered() || disabled_hover) {
        ctx.data_mut(|data| data.remove::<f64>(delay_id));
        return;
    }
    let now = ctx.input(|input| input.time);
    let began = ctx.data_mut(|data| *data.get_temp_mut_or_insert_with(delay_id, || now));
    let remaining = NAV_TOOLTIP_DELAY - (now - began);
    if remaining > 0.0 {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(remaining.min(NAV_TOOLTIP_DELAY)));
        return;
    }
    let t = solidcraft_theme::Tokens::get();
    let (y, align) = match edge {
        NavigationEdge::Bottom => (along.top(), RectAlign::TOP),
        NavigationEdge::Top => (along.bottom(), RectAlign::BOTTOM),
    };
    let mut tip = Tooltip::for_widget(response).gap(NAV_POPUP_GAP);
    tip.popup = tip.popup.anchor(pos2(response.rect.center().x, y)).align(align).frame(Container::new(ctx, Surface::Toast).tooltip_frame(ctx));
    Container::show_tooltip(response.id, tip, |ui| {
        ui.horizontal(|ui| {
            ui.label(label);
            if let Some(key) = shortcut {
                egui::Frame::NONE
                    .stroke(t.primary_border(t.dialog_border))
                    .corner_radius(t.radius_sm)
                    .inner_margin(egui::Margin::symmetric(t.space_4 as i8, 0))
                    .show(ui, |ui| ui.monospace(key));
            }
        });
        if missing_selection {
            ui.label("Select items first");
        }
    });
}

/// Where the bar sits at the bottom centre of `content`, the canvas area clear of floating
/// cards, and which buttons fold into More. A canvas without a selection to frame passes
/// `zoom_to_selection: false` and gets no Zoom to selection button. `rect` is `Rect::NOTHING`
/// when not even More fits. The bar is moved onto whole points, since a split or a card can
/// leave `content` with a fractional edge.
pub fn layout(content: Rect, zoom_to_selection: bool) -> BarLayout {
    // The toolkit keeps one catalogue per process; PCBcraft installs only this one.
    navigation_bar::install_catalogue(&CATALOGUE);
    let mut bar = nav_bar_layout::measure(content, &NavigationBar::default(), |slot| zoom_to_selection || slot.id != "zoom_selection", |_| 0.0);
    if bar.rect.is_positive() {
        let shift = bar.rect.min.round() - bar.rect.min;
        bar.rect = bar.rect.translate(shift);
        bar.more = bar.more.translate(shift);
        for (_, rect) in &mut bar.slots {
            *rect = rect.translate(shift);
        }
    }
    bar
}

/// Draw `bar` on its own layer above the canvas named `canvas` and return the command clicked.
/// `id` must differ per pane, and each button, More and each More row is published as the live
/// automation target `{scope}:{slot}` (`{scope}:more` for More). Zoom to selection is disabled
/// without a `selection`, and a `sheet` shows the + and − shortcuts. A disabled button, on the
/// bar or in More, is drawn faded, reports itself as disabled and explains the missing selection on hover.
/// A disabled `ui` blocks the whole bar and closes an open More.
pub fn show(ui: &Ui, id: Id, scope: &str, bar: &BarLayout, canvas: &str, selection: bool, sheet: bool) -> Option<Command> {
    if !bar.rect.is_positive() {
        return None;
    }
    let enabled = |slot: &Slot| slot.id != "zoom_selection" || selection;
    let prefs = NavigationBar::default();
    egui::Area::new(id)
        .enabled(ui.is_enabled())
        .order(egui::Order::Middle)
        .fixed_pos(bar.rect.min)
        .movable(false)
        .constrain(false)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            // The layer must cover the bar so the canvas below gives up the pointer there.
            ui.expand_to_include_rect(bar.rect);
            // More's popup, under the id the toolkit button and `Popup::menu` derive for it.
            let popup = ui.make_persistent_id(("nav_slot", "more")).with("popup");
            // More's popup is a layer of its own that would stay usable while its bar is blocked.
            if !ui.is_enabled() {
                egui::Popup::close_id(ui.ctx(), popup);
            }
            let open = egui::Popup::is_id_open(ui.ctx(), popup);
            ui.set_opacity(solidcraft_ui_kit::navigation_opacity(prefs.idle, open || ui.rect_contains_pointer(bar.rect)));
            solidcraft_ui_kit::navigation_surface(ui, bar.rect, prefs.size, false);
            let mut clicked = None;
            // The toolkit's `nav_bar::paint_slots` only fades a disabled slot, which still hovers,
            // clicks and reads as enabled, so each button is drawn in its own enabled scope.
            for (slot, rect) in &bar.slots {
                let (command, label, key) = describe(slot.id, sheet);
                let response = ui
                    .add_enabled_ui(enabled(slot), |ui| {
                        let button =
                            NavigationButton { id: slot.id, kind: slot.kind, icon: slot.icon, label, selected: false, labels: false, menu: false };
                        solidcraft_ui_kit::navigation_button(ui, *rect, button)
                    })
                    .inner;
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled(slot), format!("{label} ({canvas})")));
                crate::automation::publish_enabled(ui, &response, format!("{scope}:{}", slot.id), enabled(slot));
                tooltip(&response, bar.rect, prefs.edge, label, key, ui.is_enabled() && !enabled(slot));
                if response.clicked() {
                    clicked = Some(command);
                }
            }
            if bar.more.is_positive() {
                let button = NavigationButton {
                    id: "more",
                    kind: NavigationKind::Menu,
                    icon: "dots",
                    label: "More",
                    selected: open,
                    labels: false,
                    menu: false,
                };
                let more = solidcraft_ui_kit::navigation_button(ui, bar.more, button);
                more.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), format!("More ({canvas})")));
                crate::automation::publish(ui, &more, format!("{scope}:more"));
                tooltip(&more, bar.rect, prefs.edge, "More", None, false);
                let inset = 2.0 * (f32::from(solidcraft_ui_kit::NAV_POPUP_PADDING) + solidcraft_ui_kit::NAV_BORDER);
                Container::new(ui.ctx(), Surface::Popup)
                    .menu(&more)
                    .frame(solidcraft_ui_kit::navigation_popup_frame())
                    .align(egui::RectAlign::TOP_END)
                    .gap(solidcraft_ui_kit::NAV_POPUP_GAP)
                    .show(|ui| {
                        ui.set_width(solidcraft_ui_kit::NAV_MORE_WIDTH - inset);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for slot in &bar.overflow {
                            let (command, label, key) = describe(slot.id, sheet);
                            // The row's own disabled flag only stops clicks; the scope also fades it.
                            let response = ui.add_enabled_ui(enabled(slot), |ui| NavigationMenuRow::new(slot.id, label, slot.icon).show(ui)).inner;
                            // The row paints hover but not keyboard focus, so arrow keys outline it here.
                            if response.has_focus() {
                                ui.painter().rect_stroke(
                                    response.rect,
                                    solidcraft_ui_kit::NAV_MENU_RADIUS,
                                    egui::Stroke::new(solidcraft_ui_kit::NAV_FOCUS_WIDTH, solidcraft_theme::Tokens::get().form_primary),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled(slot), format!("{label} ({canvas})")));
                            crate::automation::publish_enabled(ui, &response, format!("{scope}:{}", slot.id), enabled(slot));
                            tooltip(&response, response.rect, NavigationEdge::Bottom, label, key, ui.is_enabled() && !enabled(slot));
                            if response.clicked() {
                                clicked = Some(command);
                                // Keyboard activation does not close the menu by itself.
                                ui.close();
                            }
                        }
                    });
            }
            clicked
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, pos2, vec2};

    /// The zoom masters parse in the installed set instead of falling back to the placeholder.
    #[test]
    fn zoom_masters_parse() {
        crate::ribbon_icons::install();
        for name in ["zoom_in", "zoom_out", "zoom_selection", "fit", "dots"] {
            assert!(solidcraft_ui_kit::icons::installed().has_master(name), "{name}");
        }
    }

    /// A wide canvas holds all four buttons; a narrow one keeps the first and folds the rest into
    /// More, and one too narrow for a single button has no bar.
    #[test]
    fn narrow_canvases_fold_buttons_into_more() {
        let wide = layout(Rect::from_min_size(Pos2::ZERO, vec2(800., 600.)), true);
        let ids: Vec<_> = wide.slots.iter().map(|(slot, _)| slot.id).collect();
        assert_eq!(ids, ["zoom_out", "zoom_in", "fit", "zoom_selection"]);
        assert!(wide.overflow.is_empty() && !wide.more.is_positive());
        assert!(wide.rect.bottom() < 600. && (wide.rect.center().x - 400.).abs() < 0.5, "{:?}", wide.rect);
        let narrow = layout(Rect::from_min_size(Pos2::ZERO, vec2(130., 600.)), true);
        assert_eq!(narrow.slots.len(), 1);
        assert_eq!(narrow.overflow.iter().map(|slot| slot.id).collect::<Vec<_>>(), ["zoom_in", "fit", "zoom_selection"]);
        assert!(narrow.more.is_positive() && narrow.rect.contains_rect(narrow.more));
        assert!(!layout(Rect::from_min_size(Pos2::ZERO, vec2(40., 600.)), true).rect.is_positive());
        // A canvas without a selection to frame leaves Zoom to selection out, on the bar and in More.
        let plain = layout(Rect::from_min_size(Pos2::ZERO, vec2(800., 600.)), false);
        assert_eq!(plain.slots.iter().map(|(slot, _)| slot.id).collect::<Vec<_>>(), ["zoom_out", "zoom_in", "fit"]);
        let folded = layout(Rect::from_min_size(Pos2::ZERO, vec2(130., 600.)), false);
        assert_eq!(folded.overflow.iter().map(|slot| slot.id).collect::<Vec<_>>(), ["zoom_in", "fit"]);
        // A pane with a fractional edge or odd width still gets a bar on whole points, so its
        // edges stay sharp.
        for bar in [
            layout(Rect::from_min_size(pos2(10.3, 0.7), vec2(501.4, 300.)), true),
            layout(Rect::from_min_size(pos2(0.6, 0.), vec2(130., 600.)), true),
        ] {
            for rect in std::iter::once(bar.rect).chain(bar.slots.iter().map(|(_, rect)| *rect)).chain(bar.more.is_positive().then_some(bar.more)) {
                assert_eq!(rect, rect.round(), "{rect:?}");
            }
        }
    }

    type Nodes = Vec<(egui::accesskit::NodeId, egui::accesskit::Node)>;

    /// Run one frame of the bar in an `enabled` or disabled host: its command, the accessible
    /// nodes it published and the shapes it painted.
    fn run(ctx: &egui::Context, bar: &BarLayout, events: Vec<Event>, enabled: bool) -> (Option<Command>, Nodes, Vec<egui::epaint::ClippedShape>) {
        let mut command = None;
        let screen = Rect::from_min_size(Pos2::ZERO, vec2((2.0 * bar.rect.center().x).max(130.), 600.));
        let input = RawInput { screen_rect: Some(screen), events, focused: true, ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            if !enabled {
                ui.disable();
            }
            command = show(ui, egui::Id::unique("bar"), "nav", bar, "Canvas", false, true);
        });
        output.textures_delta.clear();
        (command, output.platform_output.accesskit_update.map(|update| update.nodes).unwrap_or_default(), output.shapes)
    }

    /// Run one frame of the bar, returning its command and the accessible nodes it published.
    fn frame(ctx: &egui::Context, bar: &BarLayout, events: Vec<Event>) -> (Option<Command>, Nodes) {
        let (command, nodes, _) = run(ctx, bar, events, true);
        (command, nodes)
    }

    /// Hover `at` for a frame, then press and release there; the command of the second frame.
    fn click(ctx: &egui::Context, bar: &BarLayout, at: Pos2) -> Option<Command> {
        frame(ctx, bar, vec![Event::PointerMoved(at)]);
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        frame(ctx, bar, vec![button(true), button(false)]).0
    }

    /// The bounds of the node labelled `label` and whether it is disabled; `None` when absent.
    fn rect(nodes: &[(egui::accesskit::NodeId, egui::accesskit::Node)], label: &str) -> Option<(Rect, bool)> {
        nodes.iter().map(|(_, node)| node).find(|node| node.label() == Some(label)).and_then(|node| {
            let b = node.bounds()?;
            Some((Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32)), node.is_disabled()))
        })
    }

    /// More lists the folded buttons: an enabled row runs its command, and Zoom to selection
    /// without a selection is disabled there as on the bar and does nothing when clicked.
    #[test]
    fn more_runs_folded_buttons_and_keeps_disabled_ones_inert() {
        crate::ribbon_icons::install();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let bar = layout(Rect::from_min_size(Pos2::ZERO, vec2(130., 600.)), true);
        frame(&ctx, &bar, Vec::new());
        let open = |ctx: &egui::Context| {
            assert_eq!(click(ctx, &bar, bar.more.center()), None);
            frame(ctx, &bar, Vec::new()).1
        };
        let (selection, disabled) = rect(&open(&ctx), "Zoom to selection (Canvas)").expect("More lists Zoom to selection");
        assert!(disabled);
        assert_eq!(click(&ctx, &bar, selection.center()), None);
        let fit = match rect(&frame(&ctx, &bar, Vec::new()).1, "Fit (Canvas)") {
            Some((fit, _)) => fit,
            None => rect(&open(&ctx), "Fit (Canvas)").expect("More lists Fit").0,
        };
        assert_eq!(click(&ctx, &bar, fit.center()), Some(Command::Fit));
        // A keyboard or assistive activation runs the row and closes More, as a click does.
        let nodes = open(&ctx);
        let (id, _) = nodes.iter().find(|(_, node)| node.label() == Some("Zoom in (Canvas)")).expect("More lists Zoom in");
        let request = egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target_tree: egui::accesskit::TreeId::ROOT,
            target_node: *id,
            data: None,
        };
        assert_eq!(frame(&ctx, &bar, vec![Event::AccessKitActionRequest(request)]).0, Some(Command::ZoomIn));
        assert!(rect(&frame(&ctx, &bar, Vec::new()).1, "Zoom in (Canvas)").is_none(), "More closed");
        // A dialog elsewhere disables the bar; an open More closes rather than staying usable.
        open(&ctx);
        assert!(rect(&run(&ctx, &bar, Vec::new(), false).1, "Fit (Canvas)").is_none(), "More closed while blocked");
        assert!(rect(&frame(&ctx, &bar, Vec::new()).1, "Fit (Canvas)").is_none(), "More stays closed");
    }

    /// Hovering a More row shows its command and shortcut, as SolidCraft's More does.
    #[test]
    fn more_rows_name_their_shortcut_on_hover() {
        crate::ribbon_icons::install();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let bar = layout(Rect::from_min_size(Pos2::ZERO, vec2(130., 600.)), true);
        frame(&ctx, &bar, Vec::new());
        click(&ctx, &bar, bar.more.center());
        let (row, _) = rect(&frame(&ctx, &bar, Vec::new()).1, "Zoom in (Canvas)").expect("More lists Zoom in");
        let shows = |nodes: &Nodes, text: &str| nodes.iter().any(|(_, node)| node.label() == Some(text) || node.value() == Some(text));
        let tip = (0..120).any(|_| {
            let nodes = frame(&ctx, &bar, vec![Event::PointerMoved(row.center())]).1;
            shows(&nodes, "Zoom in") && shows(&nodes, "+")
        });
        assert!(tip, "no tooltip with the shortcut on a More row");
    }

    /// Zoom to selection explains the disabled state on the bar and in More without taking clicks.
    #[test]
    fn disabled_zoom_to_selection_explains_what_it_needs() {
        crate::ribbon_icons::install();
        for width in [130., 320.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let bar = layout(Rect::from_min_size(Pos2::ZERO, vec2(width, 600.)), true);
            frame(&ctx, &bar, Vec::new());
            if bar.more.is_positive() {
                click(&ctx, &bar, bar.more.center());
            }
            let (target, disabled) = rect(&frame(&ctx, &bar, Vec::new()).1, "Zoom to selection (Canvas)").unwrap();
            assert!(disabled);
            frame(&ctx, &bar, vec![Event::PointerMoved(target.center())]);
            let hint_shown = |nodes: &Nodes| {
                nodes.iter().any(|(_, node)| node.label() == Some("Select items first") || node.value() == Some("Select items first"))
            };
            assert!((0..120).any(|_| hint_shown(&frame(&ctx, &bar, Vec::new()).1)), "missing disabled hint at width {width}");
            assert_eq!(click(&ctx, &bar, target.center()), None);
            assert!(!hint_shown(&run(&ctx, &bar, Vec::new(), false).1));
        }
    }

    /// A hovered action uses the standard tooltip surface in both themes, including after a theme switch.
    #[test]
    fn navigation_tooltip_matches_the_active_theme() {
        crate::ribbon_icons::install();
        let ctx = egui::Context::default();
        let bar = layout(Rect::from_min_size(Pos2::ZERO, vec2(130., 600.)), true);
        let (_, button) = &bar.slots[0];
        crate::theme::apply(&ctx, false);
        frame(&ctx, &bar, Vec::new());
        frame(&ctx, &bar, vec![Event::PointerMoved(button.center())]);
        for dark in [false, true] {
            crate::theme::apply(&ctx, dark);
            let fill = Container::new(&ctx, Surface::Toast).tooltip_frame(&ctx).fill;
            let matched = (0..120).any(|_| {
                // The tooltip frame groups its shadow and fill into one shape.
                run(&ctx, &bar, Vec::new(), true)
                    .2
                    .iter()
                    .flat_map(|clipped| match &clipped.shape {
                        egui::Shape::Vec(shapes) => shapes.as_slice(),
                        shape => std::slice::from_ref(shape),
                    })
                    .any(|shape| {
                        matches!(shape, egui::Shape::Rect(shape)
                        if shape.fill == fill && shape.rect.bottom() < bar.rect.top() && shape.rect.x_range().contains(button.center().x))
                    })
            });
            assert!(matched, "the tooltip above Zoom out should use the standard fill (dark = {dark})");
        }
    }

    /// Tabbing into More outlines the focused row, which the toolkit row does not paint itself.
    /// The popup fades in, so the outline is found by its width rather than its colour.
    #[test]
    fn keyboard_focus_in_more_is_outlined() {
        crate::ribbon_icons::install();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let bar = layout(Rect::from_min_size(Pos2::ZERO, vec2(130., 600.)), true);
        frame(&ctx, &bar, Vec::new());
        click(&ctx, &bar, bar.more.center());
        let (row, _) = rect(&frame(&ctx, &bar, Vec::new()).1, "Fit (Canvas)").expect("More lists Fit");
        let tab = Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let outlined = (0..8).any(|_| {
            run(&ctx, &bar, vec![tab.clone()], true).2.iter().any(|clipped| {
                matches!(&clipped.shape, egui::Shape::Rect(shape)
                    if shape.stroke.width == solidcraft_ui_kit::NAV_FOCUS_WIDTH && (shape.rect.min - row.min).length() < 1. && (shape.rect.max - row.max).length() < 1.)
            })
        });
        assert!(outlined, "no focus outline on a More row");
    }
}
