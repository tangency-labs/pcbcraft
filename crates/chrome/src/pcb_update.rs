//! Update options and a grouped change report over the shared Craft dialog shell.
use crate::{Tokens, catalog};
use egui::{Sense, Ui, UiBuilder, vec2};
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

impl Kind {
    /// Report groups in display order: blockers first, then what will change, then detail.
    const ALL: [Self; 4] = [Self::Error, Self::Warning, Self::Action, Self::Info];

    /// Group heading shown above this kind's rows.
    fn title(self) -> &'static str {
        match self {
            Self::Error => "Errors",
            Self::Warning => "Warnings",
            Self::Action => "Changes",
            Self::Info => "Details",
        }
    }

    /// Stable automation suffix for this kind's group heading.
    fn key(self) -> &'static str {
        match self {
            Self::Error => "errors",
            Self::Warning => "warnings",
            Self::Action => "changes",
            Self::Info => "details",
        }
    }
}

/// Display-only report text; callers retain the associated part instance and update capability.
#[derive(Clone, Debug)]
pub struct Message {
    /// Severity/category used for grouping and the blocking status line.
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

/// Which report groups are expanded. Collapsing a group is presentation only: it never changes
/// which engine operations an update will accept, and blockers still exclude their affected choices.
#[derive(Clone, Debug)]
pub struct Groups {
    errors: bool,
    warnings: bool,
    actions: bool,
    infos: bool,
}

impl Default for Groups {
    /// Start a fresh review with every group expanded.
    fn default() -> Self {
        Self { errors: true, warnings: true, actions: true, infos: true }
    }
}

impl Groups {
    /// The expanded flag owned by one message class.
    fn open_mut(&mut self, kind: Kind) -> &mut bool {
        match kind {
            Kind::Error => &mut self.errors,
            Kind::Warning => &mut self.warnings,
            Kind::Action => &mut self.actions,
            Kind::Info => &mut self.infos,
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
    /// Request a clipboard copy of the full report, including collapsed groups.
    pub copy: bool,
    /// Whether a report checkbox changed the requested selection.
    pub selection_changed: bool,
}

/// Keep the header, Close and primary action fixed while the bounded body scrolls. Lifecycle-only
/// prompts use a shorter body; normal review has room for options, messages and group headings.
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
            // A short window can still make the body scroll; a solid bar takes its own gutter
            // rather than floating over row text and buttons.
            content.spacing_mut().scroll = egui::style::ScrollStyle::solid();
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
    let response = kit::checkbox(ui, "Place new footprints after updating", place);
    crate::automation::publish(ui, &response, "board_update:place_new");
}

/// Selection state belongs to the current review, not to the report's filter or navigation actions.
pub struct Selection<'a> {
    /// Choice IDs the user has deferred, including during the applied summary.
    pub excluded: &'a mut BTreeSet<u32>,
    /// Whether checkboxes can edit the current review selection.
    pub editable: bool,
    /// Last row revealed on this plan, with one location per affected unit.
    pub revealed: Option<(usize, &'a [String])>,
}

fn selected_count(choices: impl Iterator<Item = Choice>, excluded: &BTreeSet<u32>) -> usize {
    choices.filter(|c| !c.blocked && !excluded.contains(&c.id)).map(|c| c.id).collect::<BTreeSet<_>>().len()
}

#[test]
fn shared_choices_count_once_and_skip_blocked_or_deferred_ids() {
    let choices =
        [Choice { id: 1, blocked: false }, Choice { id: 1, blocked: false }, Choice { id: 2, blocked: true }, Choice { id: 3, blocked: false }];
    assert_eq!(selected_count(choices.into_iter(), &BTreeSet::new()), 2);
    assert_eq!(selected_count(choices.into_iter(), &BTreeSet::from([3])), 1);
    assert_eq!(selected_count(choices.into_iter(), &BTreeSet::from([1, 3])), 0);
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

/// Group the report without changing the original row indices or shared selection.
/// Stale results remain readable and copyable without enabling row actions.
pub fn report(
    ui: &mut Ui,
    messages: &[&Message],
    groups: &mut Groups,
    trailing_actions: bool,
    current: bool,
    mut selection: Option<Selection<'_>>,
    scope: &str,
) -> ReportAction {
    let t = Tokens::get();
    let mut action = ReportAction::default();
    let count = |kind: Kind| -> usize { messages.iter().filter(|m| m.kind == kind).count() };
    let errors = count(Kind::Error);
    let warnings = count(Kind::Warning);
    // Everything drawn below the list must fit in the fixed body, or the body itself scrolls:
    // the top gap, the gap and status row (sized for its toolkit button), and the caller's
    // trailing label and button, each followed by the body's item spacing.
    let gap = ui.spacing().item_spacing.y;
    let row = t.control_height.max(solidcraft_theme::Tokens::get().form_button_height);
    let trailing = if trailing_actions { (row + gap) * 2.0 } else { 0.0 };
    let revealed = selection.as_ref().and_then(|s| s.revealed);
    let reveal_height = revealed.map_or(0.0, |(_, lines)| row * lines.len().min(3) as f32 + gap + t.space_4);
    let reserve = reveal_height + t.space_4 + gap + t.space_8 + row + gap + trailing + 1.0;
    let height = (ui.available_height() - reserve).max(t.control_height * 3.0);
    ui.add_space(t.space_4);
    message_list(ui, "pcb_update_report", height, |ui| {
        ui.set_min_height(height);
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(t.space_4);
        if messages.is_empty() {
            ui.label("No changes.");
        }
        for kind in Kind::ALL {
            let total = count(kind);
            if total == 0 {
                continue;
            }
            let open = groups.open_mut(kind);
            group_heading(ui, scope, kind, total, open);
            if !*open {
                continue;
            }
            for (index, message) in messages.iter().enumerate().filter(|(_, m)| m.kind == kind) {
                ui.push_id(index, |ui| {
                    report_row(ui, message, index, current, scope, &mut action, selection.as_mut());
                });
            }
        }
        ui.add_space(t.space_4);
    });
    if let Some((index, lines)) = revealed {
        ui.add_space(t.space_4);
        egui::ScrollArea::vertical().id_salt((scope, "affected", index)).max_height(row * 3.0).show_rows(ui, row - gap, lines.len(), |ui, range| {
            for line in &lines[range] {
                ui.add_sized([ui.available_width(), row - gap], egui::Label::new(egui::RichText::new(line).strong()).truncate()).on_hover_text(line);
            }
        });
    }
    ui.add_space(t.space_8);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // The body keeps the host's field style; the toolkit scope gives these buttons the
            // same bordered appearance as the footer's Close in both themes.
            let response = kit::scope(ui, |ui| kit::button(ui, "Copy report", kit::Button::Normal));
            crate::automation::publish(ui, &response, format!("{scope}:copy"));
            action.copy = response.clicked();
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let key = format!("{scope}:status");
                if errors > 0 {
                    let noun = if errors == 1 { "error" } else { "errors" };
                    let status = if let Some(selection) = &selection
                        && messages.iter().any(|m| m.choice.is_some_and(|c| !c.blocked))
                    {
                        let selected = selected_count(messages.iter().filter_map(|m| m.choice), selection.excluded);
                        let verb = if selection.editable { "selected" } else { "applied" };
                        format!("{errors} {noun} · {selected} {} {verb}", if selected == 1 { "change" } else { "changes" })
                    } else {
                        format!("Resolve {errors} {noun} to continue.")
                    };
                    kit::check_status_line(ui, &key, &status, kit::CheckStatus::Error);
                } else if warnings > 0 {
                    let noun = if warnings == 1 { "warning" } else { "warnings" };
                    kit::check_status_line(ui, &key, &format!("{warnings} {noun} to review."), kit::CheckStatus::Warning);
                }
            });
        });
    });
    action
}

/// Collapsible group heading in the toolkit's section style: disclosure, uppercase caption and
/// count pill. The accessible name carries the count, such as "Errors (1)".
fn group_heading(ui: &mut Ui, scope: &str, kind: Kind, count: usize, open: &mut bool) {
    let t = solidcraft_theme::Tokens::get();
    let (rect, mut response) = ui.allocate_exact_size(vec2(ui.available_width().max(0.0), t.control_height), Sense::click());
    if response.clicked() {
        *open = !*open;
        response.mark_changed();
    }
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
    if response.hovered() || response.has_focus() {
        painter.rect_filled(rect.shrink2(vec2(0.0, 1.0)), t.radius_sm, t.hover);
    }
    let icon = egui::pos2(rect.left() + t.form_section_icon_size / 2.0, rect.center().y);
    kit::disclosure(&painter, icon, *open, t.form_dim);
    let mut format = egui::text::TextFormat::simple(kit::type_face::semibold(t.font_caption), t.form_dim);
    format.extra_letter_spacing = t.font_caption * t.font_section_tracking;
    let caption = ui.fonts_mut(|fonts| fonts.layout_job(egui::text::LayoutJob::single_section(kind.title().to_uppercase(), format)));
    let left = rect.left() + t.form_section_icon_size + t.form_gap_y;
    let caption_width = caption.size().x;
    painter.galley(egui::pos2(left, rect.center().y - caption.size().y / 2.0), caption, t.form_dim);
    let number = painter.layout_no_wrap(count.to_string(), egui::FontId::proportional(t.font_caption), t.form_dim);
    let pill = egui::Rect::from_min_size(
        egui::pos2(left + caption_width + t.space_8, rect.center().y - t.space_8),
        vec2(number.size().x + t.space_12, t.space_16),
    );
    painter.rect_filled(pill, (t.space_16 / 2.0).round() as u8, t.text.gamma_multiply(0.13));
    painter.galley(pill.center() - number.size() / 2.0, number, t.form_dim);
    let label = format!("{} ({count})", kind.title());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, ui.is_enabled(), *open, &label));
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_expanded(*open));
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::automation::publish(ui, &response, format!("{scope}:group:{}", kind.key()));
}

/// One full-width message row, indented under its group heading: severity glyph, wrapped text
/// and an optional right-aligned corrective button. A navigable row highlights on hover and
/// reveals its parts when clicked; its hit area stops short of the button so the two actions
/// never overlap.
fn report_row(
    ui: &mut Ui,
    message: &Message,
    index: usize,
    current: bool,
    scope: &str,
    action: &mut ReportAction,
    selection: Option<&mut Selection<'_>>,
) {
    let t = solidcraft_theme::Tokens::get();
    let background = ui.painter().add(egui::Shape::Noop);
    let top = ui.cursor().min;
    let width = ui.available_width().max(0.0);
    let band = egui::Rect::from_min_size(top, vec2(width, t.control_height));
    let mut text_right = band.right() - t.space_4;
    if let Some(label) = &message.action {
        let button = ui
            .scope_builder(UiBuilder::new().max_rect(band).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                ui.add_enabled_ui(current, |ui| kit::scope(ui, |ui| kit::button(ui, label, kit::Button::Normal))).inner
            })
            .inner;
        crate::automation::publish(ui, &button, format!("{scope}:row:{index}:action"));
        if button.clicked() {
            action.row = Some(index);
        }
        text_right = button.rect.left() - t.space_8;
    }
    // Rows sit one step in from their group heading: the glyph under the heading's caption,
    // the text a further step in.
    let indent = t.form_section_icon_size + t.form_gap_y;
    let glyph_left = top.x + indent;
    if let (Some(choice), Some(selection)) = (message.choice, selection) {
        if selection.revealed.is_some_and(|(active, _)| active == index) {
            ui.painter().set(background, egui::Shape::rect_filled(band, t.radius_sm, t.hover));
        }
        if selection.editable {
            let mut area = band;
            area.min.x += indent;
            if message.probe {
                let button = egui::Rect::from_min_size(egui::pos2(band.right() - t.control_height, top.y), vec2(t.control_height, t.control_height));
                let reveal = kit::quiet_icon_button_at(ui, button, "fit", "Reveal affected parts").on_hover_text("Reveal affected parts");
                crate::automation::publish(ui, &reveal, format!("{scope}:row:{index}:probe"));
                if reveal.clicked() {
                    action.probe = Some(index);
                }
                area.max.x = button.left() - t.space_4;
            }
            let mut checked = !choice.blocked && !selection.excluded.contains(&choice.id);
            ui.scope_builder(UiBuilder::new().max_rect(area).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                let response = ui
                    .add_enabled_ui(!choice.blocked, |ui| {
                        crate::controls::named_checkbox(ui, &mut checked, &message.text, format!("{scope}:row:{index}:choice"))
                    })
                    .inner;
                if response.changed() {
                    action.selection_changed = true;
                    if checked {
                        selection.excluded.remove(&choice.id);
                    } else {
                        selection.excluded.insert(choice.id);
                    }
                }
            });
            return;
        }
        if choice.blocked || selection.excluded.contains(&choice.id) {
            let response = ui
                .scope_builder(UiBuilder::new().max_rect(band).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| ui.weak("Skipped"))
                .inner;
            text_right = response.rect.left() - t.space_8;
        }
    }
    let left = glyph_left + indent;
    let ink = if current { t.form_ink } else { t.form_dim };
    let mut job = egui::text::LayoutJob::simple(message.text.clone(), egui::TextStyle::Body.resolve(ui.style()), ink, (text_right - left).max(0.0));
    job.halign = egui::Align::LEFT;
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let height = t.control_height.max(galley.size().y + t.space_4 * 2.0);
    let rect = egui::Rect::from_min_size(top, vec2(width, height));
    let text_top = top.y + (t.control_height.min(height) - galley.rows.first().map_or(galley.size().y, |row| row.height())) / 2.0;
    let first_line = text_top + galley.rows.first().map_or(0.0, |row| row.height()) / 2.0;
    paint_glyph(ui, egui::pos2(glyph_left + t.form_section_icon_size / 2.0, first_line), message.kind);
    let hit = egui::Rect::from_min_max(rect.min, egui::pos2(text_right + t.space_4, rect.bottom()));
    let id = ui.scope_id().with(("report_row", index));
    if message.probe {
        let response = ui.add_enabled_ui(current, |ui| ui.interact(hit, id, Sense::click())).inner;
        let enabled = current;
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &message.text));
        if response.hovered() && current {
            ui.painter().set(background, egui::Shape::rect_filled(rect, t.radius_sm, t.hover));
        }
        if response.has_focus() {
            ui.painter().rect_stroke(rect, t.radius_sm, egui::Stroke::new(1.5, t.form_primary), egui::StrokeKind::Inside);
        }
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Reveal affected parts");
        crate::automation::publish(ui, &response, format!("{scope}:row:{index}:probe"));
        if response.clicked() {
            action.probe = Some(index);
        }
    } else {
        ui.interact(hit, id, Sense::hover()).widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &message.text));
    }
    ui.painter().with_clip_rect(ui.clip_rect().intersect(rect)).galley(egui::pos2(left, text_top), galley, ink);
    ui.advance_cursor_after_rect(rect);
}

/// Severity marks: the toolkit's error × and warning ! in their status colours, a filled accent
/// dot for a change and a hollow dim dot for detail.
fn paint_glyph(ui: &Ui, center: egui::Pos2, kind: Kind) {
    let t = solidcraft_theme::Tokens::get();
    let painter = ui.painter();
    match kind {
        Kind::Error => {
            painter.text(center, egui::Align2::CENTER_CENTER, "×", egui::FontId::proportional(t.font_subtitle), t.form_error);
        }
        Kind::Warning => {
            painter.text(center, egui::Align2::CENTER_CENTER, "!", egui::FontId::proportional(t.font_subtitle), t.warning);
        }
        Kind::Action => {
            painter.circle_filled(center, t.space_3, t.form_primary);
        }
        Kind::Info => {
            painter.circle_stroke(center, t.space_3 - 0.5, egui::Stroke::new(1.0, t.form_dim));
        }
    }
}
