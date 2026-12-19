//! Update options and a filtered change report over the shared Craft dialog shell.
use crate::{Tokens, catalog};
use egui::{RichText, Sense, Ui, UiBuilder, vec2};
use solidcraft_ui_kit as kit;
use std::collections::BTreeSet;

/// Message classes describe the report rather than granting permission to apply a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Error,
    Warning,
    Action,
    Info,
}

/// Display-only report text; callers retain the associated component and update capability.
#[derive(Clone, Debug)]
pub struct Message {
    /// Severity/category used by filters and totals.
    pub kind: Kind,
    /// Human-readable action, diagnostic or connection description.
    pub text: String,
    /// Whether activating the message navigates to the affected parts.
    pub probe: bool,
    /// Optional corrective action, separate from navigation.
    pub action: Option<String>,
    /// An optional selectable change. Related messages may share the same ID.
    pub choice: Option<Choice>,
}

/// Presentation of a preview-local change choice, with no authority of its own.
#[derive(Clone, Copy, Debug)]
pub struct Choice {
    /// Identifies the checkbox state shared by related rows.
    pub id: u32,
    /// A reported blocker prevents selection of this group.
    pub blocked: bool,
}

/// Presentation filters never change which engine operations an update will accept.
#[derive(Clone, Debug)]
pub struct Filters {
    errors: bool,
    warnings: bool,
    actions: bool,
    infos: bool,
}

impl Default for Filters {
    /// Start a fresh review with every report category visible.
    fn default() -> Self {
        Self { errors: true, warnings: true, actions: true, infos: true }
    }
}

impl Filters {
    /// Preserve report order while selecting only visible message classes.
    fn includes(&self, kind: Kind) -> bool {
        match kind {
            Kind::Error => self.errors,
            Kind::Warning => self.warnings,
            Kind::Action => self.actions,
            Kind::Info => self.infos,
        }
    }
}

/// UI results address report rows; domain IDs and mutation remain with the owning editor.
#[derive(Default)]
pub struct ReportAction {
    /// Index of the message activated for navigation in the unfiltered list.
    pub probe: Option<usize>,
    /// Index of the corrective action activated in the unfiltered list.
    pub row: Option<usize>,
    /// Request a clipboard copy of the full report, independently of filters.
    pub copy: bool,
}

/// Keep the header, Close and primary action fixed while the bounded body scrolls. Lifecycle-only
/// prompts use a shorter body; normal review has room for options, messages and filter controls.
pub fn form(ctx: &egui::Context, primary: &str, enabled: bool, report: bool, add: impl FnOnce(&mut Ui)) -> catalog::FormAction {
    review_form(ctx, "board_update", "Update PCB from Schematic", primary, enabled, report, add)
}

/// The same fixed-frame review modal under another title, for reviews that share the report
/// layout, such as schematic annotation. `id` keeps each review's remembered width separate.
pub fn review_form(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    primary: &str,
    enabled: bool,
    report: bool,
    add: impl FnOnce(&mut Ui),
) -> catalog::FormAction {
    let t = Tokens::get();
    let scope = id;
    let id = egui::Id::unique(id);
    let width = 800.0_f32.min((ctx.content_rect().width() - 2.0 * t.space_16).max(0.0));
    let changed = ctx.data_mut(|data| {
        let key = id.with("width");
        let previous = data.get_temp::<f32>(key);
        data.insert_temp(key, width);
        previous.is_some_and(|previous| previous != width)
    });
    // Modal centering uses the previous pass's measured size. Settle a changed
    // width now, so the next scroll or click cannot move its header and footer.
    if changed {
        ctx.request_discard("review dialog width changed");
    }
    let frame = kit::navigation_popup_frame().inner_margin(0);
    let mut closed = false;
    let modal = crate::movable_modal::show(ctx, id, frame, |ui| {
        ui.set_width(width);
        let field_style = ui.style().clone();
        kit::scope(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let (header, close) = catalog::form_header(ui, title);
            closed = close;
            let rows = if report { 20.0 } else { 8.0 };
            let height =
                (ctx.content_rect().height() - header.height() - t.form_footer_height - t.space_24 * 2.0).clamp(0.0, t.control_height * rows);
            let (body, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
            let inner = body.shrink2(vec2(t.space_12, t.space_8));
            let mut content = ui.new_child(UiBuilder::new().id_salt("update_body").max_rect(inner));
            content.set_clip_rect(ui.clip_rect().intersect(inner));
            content.set_style(field_style);
            egui::ScrollArea::vertical().id_salt("update_body_scroll").max_height(inner.height()).auto_shrink([false, false]).show(
                &mut content,
                |ui| {
                    crate::workspace::describe_scroll_viewport(ui);
                    add(ui);
                },
            );
            if ui.ctx().memory(|memory| memory.focused().is_none()) {
                ui.ctx().input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            }
            let action = kit::footer(ui, primary, "Close", enabled, kit::Footer::default());
            for (key, handle, enabled) in [("dialog:ok", "primary", enabled), ("dialog:cancel", "close", true)] {
                if let Some(rect) = solidcraft_ui_registry::rect_of(key) {
                    crate::automation::region(ui, format!("{scope}:{handle}"), rect, enabled);
                }
            }
            action
        })
    });
    let cancelled = modal.inner == kit::Action::Cancel && !ctx.input(|input| input.key_pressed(egui::Key::Escape));
    catalog::FormAction { close: closed || cancelled || modal.should_close(), primary: modal.inner == kit::Action::Ok, ..Default::default() }
}

/// Expose the supported post-update placement choice without changing the reviewed plan.
pub fn options(ui: &mut Ui, place: &mut bool) {
    ui.strong("Options");
    let response = kit::checkbox(ui, "Place new footprints after updating", place);
    crate::automation::publish(ui, &response, "board_update:place_new");
}

/// Selection state belongs to the current review, not to the report's filter or navigation actions.
pub struct Selection<'a> {
    /// Choice IDs the user has deferred, including during the applied summary.
    pub excluded: &'a mut BTreeSet<u32>,
    /// Whether checkboxes can edit the current review selection.
    pub editable: bool,
}

/// Narrative reports retain their wrapping body inside the shared list frame. The toolkit's
/// report_list now owns table columns; this composition keeps the log's existing live targets.
fn message_list<R>(ui: &mut Ui, key: &str, height: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    kit::list_frame(ui, key, |ui| {
        let output = egui::ScrollArea::vertical()
            .id_salt(("report_list", key))
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .content_margin(egui::Margin::ZERO)
            .auto_shrink([false, true])
            .max_height(height)
            .show(ui, add);
        solidcraft_ui_registry::publish_rect(&format!("dialog:list:{key}:viewport"), output.inner_rect);
        solidcraft_ui_registry::publish_count(&format!("dialog:list:{key}:content_width"), f64::from(output.content_size.x));
        output.inner
    })
}

/// Draw one scrollable log, unfiltered warning/error totals and independently selectable message
/// categories. Stale results remain readable, filterable and copyable without enabling row actions.
pub fn report(
    ui: &mut Ui,
    messages: &[&Message],
    filters: &mut Filters,
    trailing_actions: bool,
    current: bool,
    mut selection: Option<Selection<'_>>,
    scope: &str,
) -> ReportAction {
    let t = Tokens::get();
    let mut action = ReportAction::default();
    let errors = messages.iter().filter(|m| m.kind == Kind::Error).count();
    let warnings = messages.iter().filter(|m| m.kind == Kind::Warning).count();
    ui.strong("Changes to Be Applied");
    let height = (ui.available_height() - t.control_height * (if trailing_actions { 6. } else { 3. }) - t.space_8 * 4.).max(t.control_height * 2.);
    message_list(ui, "pcb_update_report", height, |ui| {
        ui.set_min_height(height);
        let mut visible = false;
        for (index, message) in messages.iter().enumerate().filter(|(_, m)| filters.includes(m.kind)) {
            visible = true;
            ui.push_id(index, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let color = match message.kind {
                        Kind::Error => t.error,
                        Kind::Warning => ui.visuals().warn_fg_color,
                        _ => t.text,
                    };
                    if let (Some(choice), Some(selection)) = (message.choice, selection.as_mut().filter(|selection| selection.editable)) {
                        let mut included = !choice.blocked && !selection.excluded.contains(&choice.id);
                        let response = ui.add_enabled_ui(!choice.blocked, |ui| {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                            crate::controls::named_checkbox(ui, &mut included, &message.text, format!("{scope}:row:{index}:choice"))
                        });
                        if response.inner.changed() {
                            if included {
                                selection.excluded.remove(&choice.id);
                            } else {
                                selection.excluded.insert(choice.id);
                            }
                        }
                        if choice.blocked {
                            ui.label("Skipped: see reported blockers");
                        }
                        if message.probe
                            && crate::controls::named_button(ui, current, "Reveal affected parts", format!("{scope}:row:{index}:probe")).clicked()
                        {
                            action.probe = Some(index);
                        }
                    } else {
                        let text = RichText::new(&message.text).color(color);
                        if message.probe {
                            if crate::controls::named_button(ui, current, text, format!("{scope}:row:{index}:probe"))
                                .on_hover_text("Reveal affected parts")
                                .clicked()
                            {
                                action.probe = Some(index);
                            }
                        } else {
                            ui.add(egui::Label::new(text).wrap());
                        }
                        if message.choice.is_some_and(|choice| {
                            choice.blocked || selection.as_ref().is_some_and(|selection| selection.excluded.contains(&choice.id))
                        }) {
                            ui.label("Skipped");
                        }
                    }
                    if let Some(label) = &message.action {
                        let response = ui.add_enabled_ui(current, |ui| kit::button(ui, label, kit::Button::Normal)).inner;
                        crate::automation::publish(ui, &response, format!("{scope}:row:{index}:action"));
                        if response.clicked() {
                            action.row = Some(index);
                        }
                    }
                });
            });
        }
        if !visible {
            ui.label("No messages match the selected filters.");
        }
    });
    ui.label(format!("Total warnings: {warnings}, errors: {errors}."));
    ui.horizontal_wrapped(|ui| {
        ui.label("Show:");
        let mut all = filters.errors && filters.warnings && filters.actions && filters.infos;
        let mixed = !all && (filters.errors || filters.warnings || filters.actions || filters.infos);
        let response = kit::checkbox_indeterminate(ui, "All", &mut all, mixed);
        crate::automation::publish(ui, &response, format!("{scope}:filter:all"));
        if response.changed() {
            *filters = Filters { errors: all, warnings: all, actions: all, infos: all };
        }
        for (key, label, value) in [
            ("errors", format!("Errors ({errors})"), &mut filters.errors),
            ("warnings", format!("Warnings ({warnings})"), &mut filters.warnings),
            ("actions", "Actions".into(), &mut filters.actions),
            ("infos", "Infos".into(), &mut filters.infos),
        ] {
            let response = kit::checkbox(ui, &label, value);
            crate::automation::publish(ui, &response, format!("{scope}:filter:{key}"));
        }
        let response = kit::button(ui, "Copy report", kit::Button::Normal);
        crate::automation::publish(ui, &response, format!("{scope}:copy"));
        action.copy = response.clicked();
    });
    action
}
