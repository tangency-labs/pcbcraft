//! Craft catalog and property forms share the source manager's header, body and footer rhythm.
use crate::{Tokens, fonts};
use egui::{Align, Layout, Rect, RichText, Sense, Stroke, Ui, UiBuilder, pos2, vec2};
use solidcraft_ui_kit::{self as kit, Window};

/// A shared explicit placement choice keeps compact and expanded catalogs in agreement.
pub fn repeat_placement(ui: &mut Ui, repeat: &mut bool) -> egui::Response {
    crate::controls::checkbox(ui, repeat, "Repeat placement")
}

/// Decisions from a form remain presentation events; callers own documents and validation.
#[derive(Default)]
pub struct FormAction {
    pub close: bool,
    pub primary: bool,
    /// A separate host action, such as placing the saved footprint assignment.
    pub secondary: bool,
    pub libraries: bool,
    pub compact: bool,
    /// The settings form's dismiss button was pressed, rather than its close button or Escape.
    /// `close` is set too, so a host that only closes can ignore it.
    pub dismissed: bool,
}

/// Open the expanded Parts Catalog at 70% of the viewport with a remembered resize corner. Dock switches
/// presentation; Manage libraries remains available independently of placement validity.
/// Inactive hosts paint disabled controls and cannot dispatch actions.
/// Footer action rectangles and shared control responses expose named automation targets.
pub fn parts_form(ctx: &egui::Context, enabled: bool, active: bool, repeat: &mut bool, add: impl FnOnce(&mut Ui)) -> FormAction {
    let t = Tokens::get();
    let id = egui::Id::unique("parts_catalog");
    let frame = kit::navigation_popup_frame().inner_margin(0);
    let mut closed = false;
    let mut compact = false;
    let mut libraries = false;
    let modal = crate::movable_modal::show(ctx, id, frame, |ui| {
        if !active {
            ui.disable();
        }
        let maximum = (ctx.content_rect().size() - vec2(t.space_16, t.space_16) * 2.0).max(egui::Vec2::ZERO);
        let field_style = ui.style().clone();
        // ModalHost supplies the qualified surface and input boundary but has no sizing API.
        // Compose egui's persisted resize region inside it, keeping all form chrome shared.
        egui::Resize::default()
            .id(id.with("size"))
            .default_size(ctx.content_rect().size() * 0.7)
            .min_size(vec2(600.0, 400.0).min(maximum))
            .max_size(maximum)
            .with_stroke(false)
            .resizable(active)
            .show(ui, |ui| {
                kit::scope(ui, |ui| {
                    let size = ui.available_size();
                    let width = size.x;
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let (header, close) = form_header(ui, "Parts Catalog");
                    closed = close;
                    let dock = Rect::from_center_size(
                        header.right_center() - vec2(t.space_24 + t.control_height / 2.0 + t.space_8 + t.space_24, 0.0),
                        vec2(t.space_24 * 2.0, t.control_height),
                    );
                    let dock = kit::button_at(ui, "dock_parts_catalog", dock, "Dock", kit::Button::Normal).accessible_name("Dock Parts Catalog");
                    crate::automation::publish(ui, &dock, "catalog:dock");
                    compact = dock.on_hover_text("Show compact catalog").clicked();
                    let footer_height = t.form_footer_height;
                    let height = (size.y - header.height() - footer_height).max(0.0);
                    let (body, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
                    let mut content = ui.new_child(UiBuilder::new().id_salt("parts_catalog_body").max_rect(body));
                    content.set_clip_rect(ui.clip_rect().intersect(body));
                    content.set_style(field_style);
                    content.spacing_mut().item_spacing = vec2(t.space_8, t.space_8);
                    add(&mut content);
                    // The catalog owns Enter confirmation, including its search and popup focus rules.
                    ui.ctx().input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                    let footer = Rect::from_min_size(ui.cursor().min, vec2(width, footer_height));
                    let action = kit::footer(ui, "Place", "Cancel", enabled, kit::Footer::default());
                    for (handle, slot, enabled) in [("catalog:place", "dialog:ok", enabled), ("catalog:cancel", "dialog:cancel", true)] {
                        if let Some(rect) = solidcraft_ui_registry::rect_of(slot) {
                            crate::automation::region(ui, handle, rect, enabled);
                        }
                    }
                    // The standalone footer has no public leading-content slot. Keep its
                    // surface/actions and compose shared controls in the unused leading band.
                    let place_width =
                        ui.painter().layout_no_wrap("Place".into(), fonts::interface_heading(ui, t.font_label), t.text).size().x + 2. * t.space_16;
                    let cancel_width =
                        ui.painter().layout_no_wrap("Cancel".into(), egui::FontId::proportional(t.font_label), t.text).size().x + 2. * t.space_12;
                    let mut left = footer.shrink2(vec2(t.space_12, t.space_8 + t.space_2));
                    left.max.x -= (place_width.max(t.space_24 * 3.) + cancel_width + t.space_6 + t.space_8).min(left.width());
                    ui.scope_builder(
                        UiBuilder::new().id_salt("catalog_footer_options").max_rect(left).layout(Layout::left_to_right(Align::Center)),
                        |ui| {
                            let response = crate::controls::button(ui, "Manage libraries…");
                            crate::automation::publish(ui, &response, "catalog:libraries");
                            libraries = response.clicked();
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                repeat_placement(ui, repeat);
                            });
                        },
                    );
                    action
                })
            })
    });
    let cancelled = modal.inner == kit::Action::Cancel && !ctx.input(|input| input.key_pressed(egui::Key::Escape));
    if active {
        FormAction {
            close: closed || cancelled || modal.should_close(),
            primary: modal.inner == kit::Action::Ok,
            libraries,
            compact,
            ..Default::default()
        }
    } else {
        FormAction::default()
    }
}

/// Keep the shared property actions visible while fields scroll. The caller handles field
/// submission and validation; Escape and backdrop clicks dismiss the dialog.
pub fn property_form(ctx: &egui::Context, id: &'static str, title: &str, width: f32, primary: &str, add: impl FnOnce(&mut Ui)) -> FormAction {
    property_form_enabled(ctx, id, title, width, primary, true, add)
}

/// The shared property form can disable its fixed primary action while retaining editable fields
/// and cancellation. Validation stays in the host; no separate modal/footer presentation is drawn.
pub fn property_form_enabled(
    ctx: &egui::Context,
    id: &'static str,
    title: &str,
    width: f32,
    primary: &str,
    enabled: bool,
    add: impl FnOnce(&mut Ui),
) -> FormAction {
    let t = Tokens::get();
    let scope = id;
    let id = egui::Id::unique(id);
    let window = Window::new(id, "settings", title).fields().actions(primary, "Cancel", None);
    let frame = kit::navigation_popup_frame().inner_margin(0);
    let modal = crate::movable_modal::show(ctx, id, frame, |ui| {
        ui.set_width(width.min((ctx.content_rect().width() - 2.0 * t.space_16).max(0.0)));
        let field_style = ui.style().clone();
        let result = window.content(
            ui,
            enabled,
            |ui| {
                ui.set_style(field_style);
                add(ui);
            },
            |_| {},
        );
        publish_form_actions(ui, primary, "Cancel", enabled);
        publish_scoped_actions(ui, scope, enabled);
        result
    });
    let (closed, action) = modal.inner;
    // Let the modal route Escape so an open dropdown dismisses before the draft does.
    let cancelled = action == kit::Action::Cancel && !ctx.input(|input| input.key_pressed(egui::Key::Escape));
    FormAction { close: closed || cancelled || modal.should_close(), primary: action == kit::Action::Ok, ..Default::default() }
}

/// Keep footprint browsing bounded by shared modal chrome. Assignment and placement have
/// independent enabled states, with optional placement in the footer's left action slot.
pub fn footprint_form(ctx: &egui::Context, enabled: bool, place: Option<bool>, add: impl FnOnce(&mut Ui)) -> FormAction {
    let t = Tokens::get();
    let id = egui::Id::unique("footprint_assignment");
    let frame = kit::navigation_popup_frame().inner_margin(0);
    let mut closed = false;
    let modal = crate::movable_modal::show(ctx, id, frame, |ui| {
        let width = 1160.0_f32.min((ctx.content_rect().width() - 2.0 * t.space_16).max(0.0));
        ui.set_width(width);
        let field_style = ui.style().clone();
        kit::scope(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let (header, close) = form_header(ui, "Assign Footprint");
            closed = close;
            let footer_height = t.form_footer_height + t.space_4;
            let height = (ctx.content_rect().height() - header.height() - footer_height - t.space_24 * 2.0).clamp(0.0, t.control_height * 24.0);
            let (body, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
            let mut content = ui.new_child(UiBuilder::new().id_salt("assignment_body").max_rect(body));
            content.set_clip_rect(ui.clip_rect().intersect(body));
            content.set_style(field_style);
            add(&mut content);
            ui.ctx().input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            let result = kit::footer(
                ui,
                "Assign",
                "Close",
                enabled,
                kit::Footer {
                    apply: place.map(|_| "Place on board"),
                    nothing_to_apply: place != Some(true),
                    confirm: true,
                    secondary_left: true,
                    ..Default::default()
                },
            );
            for (slot, key, enabled) in
                [("dialog:ok", "assign", Some(enabled)), ("dialog:cancel", "close", Some(true)), ("dialog:apply", "place", place)]
            {
                if let (Some(enabled), Some(rect)) = (enabled, solidcraft_ui_registry::rect_of(slot)) {
                    crate::automation::region(ui, format!("footprint_assignment:{key}"), rect, enabled);
                }
            }
            result
        })
    });
    let cancelled = modal.inner == kit::Action::Cancel && !ctx.input(|input| input.key_pressed(egui::Key::Escape));
    FormAction {
        close: closed || cancelled || modal.should_close(),
        primary: modal.inner == kit::Action::Ok,
        secondary: modal.inner == kit::Action::Apply,
        ..Default::default()
    }
}

/// Draw shared title text and a title-specific close control, keeping the header target
/// distinct from a form's Close footer action. Return the allocated band and dismissal request.
pub(crate) fn form_header(ui: &mut Ui, title: &str) -> (Rect, bool) {
    let t = Tokens::get();
    let (header, _) = ui.allocate_exact_size(vec2(ui.available_width(), kit::header_height()), Sense::hover());
    let close = Rect::from_center_size(header.right_center() - vec2(t.space_24, 0.0), vec2(t.control_height, t.control_height));
    let close_response = kit::icon_button_at(ui, close, "close", &format!("Close {title}"));
    crate::automation::publish(ui, &close_response, format!("button:Close {title}"));
    let closed = close_response.clicked();
    let label = Rect::from_min_max(header.min + vec2(t.space_24, 0.0), pos2(close.left() - t.space_8, header.bottom()));
    kit::paint_text(ui, label, title, fonts::interface_heading(ui, t.font_button), t.text, false);
    ui.interact(label, ui.make_persistent_id("form_title"), Sense::hover())
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), title));
    rule(ui, header.bottom(), header.x_range());
    (header, closed)
}

/// The modal identity of the settings form for `scope`. Each scope keeps its own remembered
/// placement, so moving one settings dialog never moves another.
fn settings_form_id(scope: &str) -> egui::Id {
    egui::Id::unique("board_setup_form").with(scope)
}

/// Keep shared window actions fixed around a bounded page editor. Navigation, validation
/// and page scrolling fit inside the body while the caller controls primary action availability.
/// The footer buttons are live targets `{scope}:primary` and `{scope}:cancel`, beside their
/// generic `button:<label>` names.
pub fn settings_form(ctx: &egui::Context, scope: &str, title: &str, primary: &str, enabled: bool, add: impl FnOnce(&mut Ui)) -> FormAction {
    settings_form_width(ctx, scope, title, Tokens::get().form_card_width * 4., primary, enabled, add)
}

/// Use shared settings chrome with a content-appropriate maximum width; the footer, its
/// `{scope}:primary`/`{scope}:cancel` targets and resize-settling behavior remain identical to
/// the ordinary board setup form.
pub fn settings_form_width(
    ctx: &egui::Context,
    scope: &str,
    title: &str,
    width: f32,
    primary: &str,
    enabled: bool,
    add: impl FnOnce(&mut Ui),
) -> FormAction {
    settings_form_sized(ctx, scope, title, width, None, (primary, "Cancel"), enabled, add)
}

/// The settings form for a page the user may want larger or smaller: dragging its left, right or
/// bottom edge or a bottom corner resizes it within `size.min` and the window, and it reopens at
/// that size for the rest of the session. The grips are the live targets `{scope}:resize:left`,
/// `:right`, `:bottom`, `:bottom_left` and `:bottom_right`.
///
/// `labels` names the primary button and the one that dismisses the form. A form that stays open
/// after Apply can so say Close while nothing is left to cancel; the button keeps its
/// `{scope}:cancel` target whatever it is called.
pub fn settings_form_resizable(
    ctx: &egui::Context,
    scope: &str,
    title: &str,
    size: crate::shell::DialogSize,
    labels: (&str, &str),
    enabled: bool,
    add: impl FnOnce(&mut Ui),
) -> FormAction {
    settings_form_sized(ctx, scope, title, size.default.x, Some(size), labels, enabled, add)
}

/// Draw the settings form at `width` and its usual height or, with `resize`, at the body size its
/// user chose, which [`crate::shell::resized_body`] keeps within the limits and the window.
#[allow(clippy::too_many_arguments)]
fn settings_form_sized(
    ctx: &egui::Context,
    scope: &str,
    title: &str,
    width: f32,
    resize: Option<crate::shell::DialogSize>,
    (primary, dismiss): (&str, &str),
    enabled: bool,
    add: impl FnOnce(&mut Ui),
) -> FormAction {
    let t = Tokens::get();
    let id = settings_form_id(scope);
    // The backing Area positions using its previous size. Schedule one settling frame when
    // viewport bounds or requested form width change, keeping transitions between forms centered.
    let width = width.max(0.);
    let metrics = (ctx.content_rect(), ctx.pixels_per_point(), width);
    let key = id.with(("layout_metrics", ctx.viewport_id()));
    let changed = ctx.data_mut(|data| {
        let changed = data.get_temp::<(Rect, f32, f32)>(key) != Some(metrics);
        data.insert_temp(key, metrics);
        changed
    });
    if changed {
        ctx.request_repaint();
    }
    let frame = kit::navigation_popup_frame().inner_margin(0);
    let mut closed = false;
    let grips = resize.map(|_| format!("{scope}:resize"));
    let modal = crate::movable_modal::show_resizable(ctx, id, frame, grips.as_deref(), |ui, growth| {
        let room = vec2(
            ctx.content_rect().width() - 2.0 * t.space_16,
            ctx.content_rect().height() - kit::header_height() - t.form_footer_height - t.space_24 * 2.0,
        )
        .max(egui::Vec2::ZERO);
        let resized = resize.map(|limits| crate::shell::resized_body(ui, limits, growth, room));
        let width = resized.map_or(width.min(room.x), |body| body.x);
        ui.set_width(width);
        let field_style = ui.style().clone();
        kit::scope(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            kit::panel::header(ui, "settings", title, || closed = true);
            let height = resized.map_or(room.y.min(t.control_height * 20.0), |body| body.y);
            let (body, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
            let mut content = ui.new_child(UiBuilder::new().id_salt("setup_body").max_rect(body));
            content.set_clip_rect(ui.clip_rect().intersect(body));
            content.set_style(field_style);
            add(&mut content);
            ui.ctx().input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            let action = kit::footer(ui, primary, dismiss, enabled, kit::Footer::default());
            publish_form_actions(ui, primary, dismiss, enabled);
            publish_scoped_actions(ui, scope, enabled);
            action
        })
    });
    let cancelled = modal.inner == kit::Action::Cancel && !ctx.input(|input| input.key_pressed(egui::Key::Escape));
    FormAction {
        close: closed || cancelled || modal.should_close(),
        primary: modal.inner == kit::Action::Ok,
        dismissed: cancelled,
        ..Default::default()
    }
}

/// Name the buttons sized and drawn by the shared form footer.
fn publish_form_actions(ui: &Ui, primary: &str, dismiss: &str, enabled: bool) {
    for (label, slot, enabled) in [(primary, "dialog:ok", enabled), (dismiss, "dialog:cancel", true)] {
        if let Some(rect) = solidcraft_ui_registry::rect_of(slot) {
            crate::automation::region(ui, format!("button:{label}"), rect, enabled);
        }
    }
}

/// Name the shared footer's primary and Cancel buttons `{scope}:primary` and `{scope}:cancel`,
/// so a host can address one form's actions when several forms share button labels.
fn publish_scoped_actions(ui: &Ui, scope: &str, enabled: bool) {
    for (slot, handle, enabled) in [("dialog:ok", "primary", enabled), ("dialog:cancel", "cancel", true)] {
        if let Some(rect) = solidcraft_ui_registry::rect_of(slot) {
            crate::automation::region(ui, format!("{scope}:{handle}"), rect, enabled);
        }
    }
}

/// Consistent action surfaces match the library source manager and Preferences.
pub fn button(label: &str, primary: bool) -> impl egui::Widget + '_ {
    crate::settings::action_button(label, primary)
}
/// Draw a shared divider without introducing a second border palette.
fn rule(ui: &Ui, y: f32, x: egui::emath::Rangef) {
    ui.painter().hline(x, y, Stroke::new(1., Tokens::get().dialog_rule));
}

/// Regions of a catalog: collection/library navigation, selectable results and a large preview.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Region {
    Libraries,
    Results,
    Preview,
}

/// Keep desktop catalogs in three panes. Compact hosts move library selection into the caller's
/// toolbar, retaining results beside preview or in two tabs when neither pane would remain useful.
/// The side (Libraries) pane and the preview each have a draggable edge.
pub fn panes(
    ui: &mut Ui,
    side: &mut crate::library_workspace::ColumnWidth,
    preview: &mut crate::library_workspace::ColumnWidth,
    mut add: impl FnMut(&mut Ui, Region),
) {
    let t = Tokens::get();
    let area = ui.available_rect_before_wrap();
    let library = if area.width() >= 900. {
        // The same 180-640 bound `ColumnWidth::set_width` restores; results keep at least 560.
        let edge = area.left() + side.width(180.).clamp(180., (area.width() - 560.).min(640.));
        side.resize(
            ui,
            ui.scope_id().with("catalog_side_width"),
            180.,
            crate::library_workspace::Sash {
                bounds: Rect::from_min_max(pos2(edge - t.space_4, area.top()), pos2(edge + t.space_4, area.bottom())),
                name: "Resize catalog side panel",
                min: 180.,
                max: (area.width() - 560.).min(640.),
                leading: false,
            },
        )
    } else {
        0.
    };
    let content = Rect::from_min_max(pos2(area.left() + library, area.top()), area.max);
    if library > 0. {
        let rect = Rect::from_min_max(area.min, pos2(content.left(), area.bottom()));
        pane(ui, rect, true, |ui| add(ui, Region::Libraries));
    }
    if content.width() < 560. {
        let id = ui.scope_id().with("catalog_pane");
        let mut tab = ui.ctx().data_mut(|d| *d.get_temp_mut_or_default::<usize>(id));
        let tabs = Rect::from_min_size(content.min, vec2(content.width(), t.form_header_height));
        ui.scope_builder(UiBuilder::new().max_rect(tabs.shrink(t.space_8)).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.selectable_value(&mut tab, 0, "Parts");
            ui.selectable_value(&mut tab, 1, "Preview");
        });
        ui.ctx().data_mut(|d| d.insert_temp(id, tab));
        let rect = Rect::from_min_max(pos2(content.left(), tabs.bottom()), content.max);
        pane(ui, rect, false, |ui| add(ui, if tab == 0 { Region::Results } else { Region::Preview }));
    } else {
        let width = preview.width(280.).clamp(240., content.width() - 320.);
        let edge = content.right() - width;
        let width = preview.resize(
            ui,
            ui.scope_id().with("catalog_preview_width"),
            280.,
            crate::library_workspace::Sash {
                bounds: Rect::from_min_max(pos2(edge - t.space_4, content.top()), pos2(edge + t.space_4, content.bottom())),
                name: "Resize catalog preview",
                min: 240.,
                max: content.width() - 320.,
                leading: true,
            },
        );
        let x = content.right() - width;
        pane(ui, Rect::from_min_max(content.min, pos2(x - t.space_4, content.bottom())), false, |ui| add(ui, Region::Results));
        pane(ui, Rect::from_min_max(pos2(x + t.space_4, content.top()), content.max), true, |ui| add(ui, Region::Preview));
    }
}
/// Each pane owns its clipping/scrolling and receives standard Craft spacing.
fn pane(ui: &mut Ui, rect: Rect, tinted: bool, add: impl FnOnce(&mut Ui)) {
    let t = Tokens::get();
    if tinted {
        ui.painter().rect_filled(rect, 0, t.dialog_footer);
    }
    ui.painter().vline(rect.right(), rect.y_range(), Stroke::new(1., t.dialog_rule));
    ui.scope_builder(UiBuilder::new().max_rect(rect.shrink(t.space_16)).layout(Layout::top_down(Align::Min)), |ui| {
        ui.set_clip_rect(ui.clip_rect().intersect(rect));
        ui.spacing_mut().item_spacing = vec2(t.space_8, t.space_8);
        add(ui);
    });
}

/// A contained geometry preview draws on the schematic's opaque sheet, with the paper's shadow,
/// shared rounded corners and margins.
pub fn preview(ui: &mut Ui, paint: impl FnOnce(&egui::Painter, Rect)) {
    let t = Tokens::get();
    let height = 180.0_f32.min((ui.available_height() * 0.6).max(40.));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().extend(crate::paper::card(rect, t.radius_md.into(), t.canvas));
    paint(&ui.painter().with_clip_rect(rect), rect.shrink(t.space_16));
}

/// A selected catalog item's heading uses the same heading family as the source manager.
pub fn title(ui: &mut Ui, text: &str) {
    let response = ui.label(RichText::new(text).font(fonts::interface_heading(ui, Tokens::get().font_intro)));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("Preview {text}")));
}

/// Inset search/filter controls above the catalog panes using the source manager's spacing.
pub fn toolbar(ui: &mut Ui, rows: usize, add: impl FnOnce(&mut Ui)) {
    let t = Tokens::get();
    let height = 2. * t.space_16 + rows as f32 * t.control_height + rows.saturating_sub(1) as f32 * t.space_8;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.scope_builder(UiBuilder::new().max_rect(rect.shrink(t.space_16)), |ui| {
        ui.spacing_mut().item_spacing = vec2(t.space_8, t.space_8);
        add(ui);
    });
    rule(ui, rect.bottom(), rect.x_range());
}

/// Responsive footprint browsing keeps three independent panes on desktop and stacks them in
/// a scrollable body on narrow hosts, with the same selection state in either layout.
pub fn footprint_panes(ui: &mut Ui, mut add: impl FnMut(&mut Ui, Region)) {
    let t = Tokens::get();
    if ui.available_width() >= 900. {
        let rect = ui.available_rect_before_wrap();
        let library = 176.;
        let results = (rect.width() * 0.34).clamp(280., 380.);
        let libraries = Rect::from_min_max(rect.min, pos2(rect.left() + library, rect.bottom()));
        let list = Rect::from_min_max(pos2(libraries.right(), rect.top()), pos2(libraries.right() + results, rect.bottom()));
        let preview = Rect::from_min_max(pos2(list.right(), rect.top()), rect.max);
        for (rect, region) in [(libraries, Region::Libraries), (list, Region::Results), (preview, Region::Preview)] {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .id_salt(match region {
                        Region::Libraries => "footprint_libraries",
                        Region::Results => "footprint_results",
                        Region::Preview => "footprint_preview",
                    })
                    .max_rect(rect.shrink(t.space_12)),
            );
            child.set_clip_rect(ui.clip_rect().intersect(rect));
            add(&mut child, region);
            if region != Region::Preview {
                ui.painter().vline(rect.right(), rect.y_range(), Stroke::new(1., t.dialog_rule));
            }
        }
        ui.advance_cursor_after_rect(rect);
    } else {
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Frame::new().inner_margin(t.space_12).show(ui, |ui| {
                add(ui, Region::Libraries);
                ui.add_space(t.space_8);
                add(ui, Region::Results);
                ui.add_space(t.space_12);
                add(ui, Region::Preview);
            });
        });
    }
}

/// A footprint result uses distinct name and library/pad metadata while keeping one accessible
/// selection identity, independent of its visual line wrapping.
pub fn footprint_result(ui: &mut Ui, label: &str, name: &str, detail: &str, selected: bool) -> egui::Response {
    let t = Tokens::get();
    let mut text = egui::text::LayoutJob::default();
    text.append(
        &format!("{name}\n"),
        0.,
        egui::TextFormat { font_id: egui::FontId::proportional(t.font_label), color: t.text, ..Default::default() },
    );
    text.append(detail, 0., egui::TextFormat { font_id: egui::FontId::proportional(t.font_label - 1.), color: t.text_dim, ..Default::default() });
    let response = ui.add_sized(vec2(ui.available_width(), t.control_height * 2.), egui::Button::selectable(selected, text).right_text(()).wrap());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label));
    response
}

/// The expanded chooser uses the toolkit table with visible-row virtualization and fixed headers.
/// Compact dock density remains independent, and explicit selection reveal scrolls only once.
pub fn part_list<T>(ui: &mut Ui, items: &[T], reveal: Option<usize>, add: impl FnMut(&mut Ui, &mut kit::Table<'_>, &T)) {
    part_table(ui, "catalog_parts", &[("Part", 3.), ("Default value", 1.5), ("Library source", 2.)], items, reveal, add);
}

/// A virtualized catalog table with caller-named flexible `(header, weight)` columns; `id`
/// keeps each column layout's remembered widths apart. No column gets narrower than its
/// heading: a narrow pane scrolls the table sideways instead of eliding every heading.
/// Dragging a header divider sets that column's width and double-clicking it restores the
/// automatic width. Widths persist across sessions per `id`, and each divider is the live MCP
/// target `dialog:column_divider:{id}:{index}`.
pub fn part_table<T>(
    ui: &mut Ui,
    id: &str,
    headers: &[(&str, f32)],
    items: &[T],
    reveal: Option<usize>,
    mut add: impl FnMut(&mut Ui, &mut kit::Table<'_>, &T),
) {
    let t = solidcraft_theme::Tokens::get();
    let font = fonts::semibold(t.font_small);
    // Keyed by the table id alone: the comparison table's headings name the compared parts, so
    // keying by the headings would forget its widths whenever another part is picked.
    let widths = egui::Id::unique(("catalog_part_columns", id));
    let dragged: Vec<Option<f32>> = ui.data_mut(|data| data.get_persisted(widths).unwrap_or_default());
    let columns: Vec<_> = headers
        .iter()
        .enumerate()
        .map(|(index, (header, weight))| {
            let heading = ui.painter().layout_no_wrap((*header).to_owned(), font.clone(), t.form_dim).size().x.ceil();
            // The toolkit holds a dragged width only to its own minimum, which is narrower than most headings.
            let dragged = dragged.get(index).copied().flatten().map(|width| width.max(heading));
            kit::Column::new(header, *weight).flex().min_content_width(heading).manual_width(dragged)
        })
        .collect();
    kit::table_custom(ui, id, &columns, "No matching parts", |ui, table| {
        crate::automation::resizable_headers(ui, table, id, widths);
        let mut scroll = egui::ScrollArea::vertical().id_salt("catalog_part_rows").auto_shrink([false, false]);
        ui.spacing_mut().scroll.floating = false;
        if let Some(index) = reveal.filter(|i| *i < items.len()) {
            scroll = scroll.vertical_scroll_offset(index as f32 * kit::table_row_height());
        }
        if items.len() <= 64 {
            scroll.show(ui, |ui| {
                for item in items {
                    add(ui, table, item);
                }
            });
        } else {
            scroll.show_rows(ui, kit::table_row_height(), items.len(), |ui, rows| {
                for item in &items[rows] {
                    add(ui, table, item);
                }
            });
        }
    });
}

/// Full-width selectable table rows keep drag, focus and double-click authority with the caller.
pub fn part_row(
    ui: &mut Ui,
    table: &mut kit::Table<'_>,
    name: &str,
    value: &str,
    library: &str,
    identity: Option<&str>,
    selected: bool,
) -> egui::Response {
    let accessible = identity.map_or_else(|| name.to_owned(), |identity| format!("{name} · {identity}"));
    table_row(ui, table, &[name, value, library], &accessible, selected).on_hover_text(format!("{name}\n{value} · {library}"))
}

/// One selectable table row: the first cell is primary text, the rest are dimmed. The caller
/// keeps drag, focus, double-click and hover authority.
pub fn table_row(ui: &mut Ui, table: &mut kit::Table<'_>, cells: &[&str], accessible: &str, selected: bool) -> egui::Response {
    table
        .row(ui, accessible, selected, |row| {
            for (index, text) in cells.iter().enumerate() {
                let primary = index == 0;
                row.cell(|ui| {
                    let t = Tokens::get();
                    kit::paint_text(
                        ui,
                        ui.max_rect(),
                        text,
                        egui::FontId::proportional(t.font_body),
                        crate::theme::row_ink(selected, if primary { t.text } else { t.text_dim }),
                        false,
                    );
                });
            }
        })
        .interact(Sense::click_and_drag())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resizing a visible settings modal requests a settling paint even without pointer input.
    #[test]
    fn settings_resize_requests_layout_settling() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let frame = |size| {
            let mut output =
                ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default() }, |ui| {
                    settings_form(ui.ctx(), "dialog:rules", "Rules", "Save class", false, |ui| {
                        ui.label("Class name");
                    });
                });
            output.textures_delta.clear();
            output
        };
        for _ in 0..4 {
            let _ = frame(vec2(1440., 1000.));
        }
        let output = frame(vec2(760., 640.));
        assert_eq!(output.viewport_output[&egui::ViewportId::ROOT].repaint_delay, std::time::Duration::ZERO);
        let _ = frame(vec2(760., 640.));
        let rect = crate::movable_modal::card_rect(&ctx, settings_form_id("dialog:rules")).unwrap();
        assert!(rect.left() >= 0. && rect.right() <= 760., "{rect:?}");
        assert!((rect.center().x - 380.).abs() < 2., "{rect:?}");
        // Placement belongs to the scope: another settings dialog has none of its own yet.
        assert!(crate::movable_modal::card_rect(&ctx, settings_form_id("dialog:board_setup")).is_none());
    }

    /// Twenty thousand results still prepare only visible, single-line table rows.
    #[test]
    fn expanded_list_virtualizes_dense_rows() {
        let ctx = egui::Context::default();
        let items: Vec<_> = (0..20_000).collect();
        let mut count = 0;
        let output =
            ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(700., 600.))), ..Default::default() }, |ui| {
                part_list(ui, &items, None, |ui, table, n| {
                    count += 1;
                    let _ = part_row(ui, table, &format!("Part {n}"), "10k", "demo", None, false);
                });
            });
        output.drop_without_applying_deltas();
        assert!(count > 10 && count < 40, "painted {count} rows");
    }

    /// Dragging a Parts Catalog header divider widens that column and the width persists, another
    /// catalog table keeps its own widths, and a double-click restores the automatic width (#2110).
    #[test]
    fn dragged_catalog_column_widths_persist_per_table() {
        use solidcraft_ui_registry as registry;
        const COMPARE: &[(&str, f32)] = &[("Part", 2.), ("Requirement", 1.5), ("Match", 1.)];
        let ctx = egui::Context::default();
        let items: Vec<usize> = (0..3).collect();
        let frame = |compare: bool, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200., 600.))), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                crate::automation::begin(ui.ctx(), true);
                ui.set_width(900.);
                let add = |ui: &mut Ui, table: &mut kit::Table<'_>, n: &usize| {
                    let _ = part_row(ui, table, &format!("Part {n}"), "10k", "demo", None, false);
                };
                if compare {
                    part_table(ui, "catalog_compare", COMPARE, &items, None, add);
                } else {
                    part_list(ui, &items, None, add);
                }
            });
            output.textures_delta.clear();
        };
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let width = |table: &str| registry::rect_of(&format!("dialog:column:{table}:Part")).map_or(0., |rect| rect.width());
        let divider = || {
            let targets = crate::automation::targets(&ctx);
            targets.iter().find(|target| target.name == "dialog:column_divider:catalog_parts:0").map(|target| target.rect.center())
        };

        frame(true, vec![]);
        let compare_before = width("catalog_compare");
        frame(false, vec![]);
        let before = width("catalog_parts");
        let start = divider().expect("the Part divider is a live target");
        let end = start + vec2(80., 0.);
        frame(false, vec![egui::Event::PointerMoved(start), button(start, true)]);
        frame(false, vec![egui::Event::PointerMoved(end)]);
        frame(false, vec![button(end, false)]);
        frame(false, vec![]);
        let dragged = width("catalog_parts");
        assert!(dragged > before + 40., "Part widened: {before} -> {dragged}");

        frame(true, vec![]);
        assert!((width("catalog_compare") - compare_before).abs() <= 1., "the comparison table keeps its own Part width");
        frame(false, vec![]);
        assert!((width("catalog_parts") - dragged).abs() <= 1., "the dragged width persists across frames");

        let start = divider().expect("the Part divider is still a live target");
        frame(false, vec![egui::Event::PointerMoved(start), button(start, true)]);
        frame(false, vec![button(start, false)]);
        frame(false, vec![button(start, true)]);
        frame(false, vec![button(start, false)]);
        frame(false, vec![]);
        assert!((width("catalog_parts") - before).abs() <= 1., "double-click restores the automatic width: {before} -> {}", width("catalog_parts"));

        let value = || registry::rect_of("dialog:column:catalog_parts:Default value").map_or(0., |rect| rect.width());
        let start = crate::automation::targets(&ctx)
            .iter()
            .find(|target| target.name == "dialog:column_divider:catalog_parts:1")
            .map(|target| target.rect.center())
            .expect("the Default value divider is a live target");
        let end = start - vec2(600., 0.);
        frame(false, vec![egui::Event::PointerMoved(start), button(start, true)]);
        frame(false, vec![egui::Event::PointerMoved(end)]);
        frame(false, vec![button(end, false)]);
        frame(false, vec![]);
        let font = fonts::semibold(solidcraft_theme::Tokens::get().font_small);
        let heading = ctx.fonts_mut(|fonts| fonts.layout_no_wrap("Default value".to_owned(), font, egui::Color32::WHITE).size().x);
        assert!(heading > 40. && value() >= heading, "a dragged column keeps its heading: {} < {heading}", value());
    }
}
