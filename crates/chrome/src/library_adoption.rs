//! Shared layout and change-card presentation for Library Updates, modeled on
//! [`crate::pcb_update`]: a fixed header with Back and Reload, a margined body
//! with scrollable updates, and a fixed footer for Apply or Undo.
use crate::{Tokens, controls, fonts};
use egui::{Align, Label, Layout, Margin, Rect, RichText, Sense, Stroke, Ui, UiBuilder, pos2, vec2};
use solidcraft_ui_kit as kit;

/// Navigation actions triggered from the fixed Library Updates header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeaderAction {
    /// Return to the Parts Library browser without applying any pending changes.
    pub back: bool,
    /// Reload available revisions from loaded library sources.
    pub reload: bool,
}

/// One publisher note entry grouped under its part reference and revision.
pub struct NoteEntry<'a> {
    /// Revision and reason heading, e.g. `Publisher note r2 — Error fix`.
    pub heading: String,
    /// Publisher-supplied single-line note text, rendered wrapped inside the card.
    pub note: &'a str,
}

/// One changed field row rendered in aligned Field / Before / After columns.
pub struct FieldChange<'a> {
    /// Field name (or `3D model, package <pkg>` for per-package model changes).
    pub field: String,
    /// Value before adopting the newer revision.
    pub before: &'a str,
    /// Value after adopting the newer revision.
    pub after: &'a str,
}

/// Render the Library Updates pane shell: fixed header with title and grouped
/// Back/Reload controls, margined middle body, and an optional fixed footer band
/// for Apply or Undo. Body is built before footer so keyboard Tab order flows
/// from selection controls into the primary footer action.
pub fn pane(
    ui: &mut Ui,
    title: &str,
    reload_enabled: bool,
    has_footer: bool,
    body: impl FnOnce(&mut Ui),
    footer: impl FnOnce(&mut Ui),
) -> HeaderAction {
    let t = Tokens::get();
    let full = ui.available_rect_before_wrap();
    let margin = t.space_16;
    let default_header = kit::header_height().max(t.form_header_height);
    let default_footer = t.form_footer_height;
    // Short split panes tighten bar padding while keeping full button height so the scrollable
    // body retains a readable viewport between the fixed header and footer, without shifting the
    // header height when the footer appears or hides.
    let compact = full.height() < default_header + default_footer + t.control_height * 4.0;
    let compact_bar = t.control_height + t.space_4 * 2.0;
    let header_height = if compact { default_header.min(compact_bar) } else { default_header }.min(full.height());
    let header_rect = Rect::from_min_size(full.min, vec2(full.width(), header_height));
    let footer_height = if has_footer {
        if compact { default_footer.min(compact_bar) } else { default_footer }.min((full.height() - header_height).max(0.0))
    } else {
        0.0
    };
    let body_bottom = (full.bottom() - footer_height).max(header_rect.bottom());
    let body_rect = Rect::from_min_max(pos2(full.left(), header_rect.bottom()), pos2(full.right(), body_bottom));
    let footer_rect = Rect::from_min_max(pos2(full.left(), body_bottom), full.max);

    ui.painter().rect_filled(header_rect, 0, t.dialog_body);
    ui.painter().rect_filled(body_rect, 0, t.dialog_body);

    let mut action = HeaderAction::default();
    let header_pad_y = if compact { t.space_4 } else { t.space_6 };
    let header_inner = header_rect.shrink2(vec2(margin, header_pad_y));
    if header_inner.is_positive() {
        ui.scope_builder(
            UiBuilder::new().id_salt("library_adoption_header").max_rect(header_inner).layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(header_rect));
                ui.spacing_mut().item_spacing.x = t.space_8;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    kit::scope(ui, |ui| {
                        action.reload = controls::enabled_button(ui, reload_enabled, "Reload available revisions").clicked();
                        action.back = controls::button(ui, "Back to Parts Library").clicked();
                    });
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(Label::new(RichText::new(title).font(fonts::interface_heading(ui, t.font_intro)).color(t.text)).truncate());
                    });
                });
            },
        );
    }
    ui.painter().hline(header_rect.x_range(), header_rect.bottom(), Stroke::new(1.0, t.dialog_rule));

    let body_pad_y = if compact { t.space_6 } else { t.space_12 };
    let body_inner = body_rect.shrink2(vec2(margin, 0.0));
    if body_inner.is_positive() {
        let mut content = ui.new_child(UiBuilder::new().id_salt("library_adoption_body").max_rect(body_inner).layout(Layout::top_down(Align::Min)));
        content.set_clip_rect(ui.clip_rect().intersect(body_inner));
        content.spacing_mut().item_spacing = vec2(t.space_8, t.space_8);
        content.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        // A short split pane can leave less height than the selection controls plus the
        // change/refusal viewport; keep vertical padding inside the scroll content and allow
        // shrinking below egui's 64 pt default so the entire middle region remains reachable
        // while header and footer stay fixed, matching `crate::pcb_update`.
        egui::ScrollArea::vertical()
            .id_salt("library_adoption_body_scroll")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .content_margin(Margin::symmetric(0, body_pad_y as i8))
            .min_scrolled_height(0.0)
            .max_height(body_inner.height())
            .auto_shrink([false, false])
            .show(&mut content, |ui| {
                crate::workspace::describe_scroll_viewport(ui);
                body(ui);
            });
    }

    if has_footer && footer_rect.is_positive() {
        ui.painter().rect_filled(footer_rect, 0, t.dialog_footer);
        ui.painter().hline(footer_rect.x_range(), footer_rect.top(), Stroke::new(1.0, t.dialog_rule));
        let footer_pad_y = if compact { t.space_4 } else { t.space_8 };
        let footer_inner = footer_rect.shrink2(vec2(margin, footer_pad_y));
        if footer_inner.is_positive() {
            ui.scope_builder(
                UiBuilder::new().id_salt("library_adoption_footer").max_rect(footer_inner).layout(Layout::right_to_left(Align::Center)),
                |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(footer_rect));
                    ui.spacing_mut().item_spacing.x = t.space_8;
                    kit::scope(ui, footer);
                },
            );
        }
    }

    ui.advance_cursor_after_rect(full);
    action
}

/// Render a primary or secondary action button inside the fixed adoption footer,
/// preserving stable `button:<label>` automation targets and shared control height.
pub fn footer_button(ui: &mut Ui, enabled: bool, primary: bool, label: &str) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| ui.add(controls::action(label, primary))).inner
}

/// Render a secondary action button inside the adoption body using the toolkit's
/// bordered form style so it matches header and footer controls in both themes.
pub fn enabled_button(ui: &mut Ui, enabled: bool, label: &str) -> egui::Response {
    kit::scope(ui, |ui| controls::enabled_button(ui, enabled, label))
}

/// Frame a bordered scrollable list (candidates, refusals, or change cards) using
/// the shared Craft list surface used by [`crate::pcb_update`].
pub fn list_frame<R>(ui: &mut Ui, key: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    kit::list_frame(ui, key, add)
}

/// Render a section heading row with optional right-aligned controls (such as paging).
pub fn section_bar(ui: &mut Ui, title: &str, controls_right: impl FnOnce(&mut Ui)) {
    let t = Tokens::get();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = t.space_8;
        ui.label(RichText::new(title).font(fonts::interface_heading(ui, t.font_heading)).color(t.text));
        ui.with_layout(Layout::right_to_left(Align::Center), controls_right);
    });
}

/// Render one part's adoption change card: part reference and revision transition at
/// the top, wrapped publisher notes grouped directly underneath, optional drawing
/// notice, and aligned `Field` / `Before` / `After` columns below.
pub fn change_card(
    ui: &mut Ui,
    header: &str,
    drawing_changed: bool,
    notes_header: impl FnOnce(&mut Ui),
    notes: &[NoteEntry<'_>],
    fields: &[FieldChange<'_>],
) {
    let t = Tokens::get();
    egui::Frame::new().fill(t.panel).stroke(Stroke::new(1.0, t.border)).corner_radius(t.radius_md).inner_margin(t.space_12).show(ui, |ui| {
        ui.set_width(ui.available_width().max(0.0));
        ui.spacing_mut().item_spacing = vec2(t.space_8, t.space_6);

        ui.add(Label::new(RichText::new(header).font(fonts::interface_heading(ui, t.font_label)).color(t.text)).wrap());

        notes_header(ui);
        notes_box(ui, notes);

        if drawing_changed {
            ui.add(Label::new(RichText::new("Drawing changed; pins and connection points stay the same.").color(t.form_dim)).wrap());
        }

        if !fields.is_empty() {
            ui.add_space(t.space_2);
            field_table(ui, fields);
        }
    });
}

/// Render a framed, wrapping list of publisher notes grouped with their part and revision.
pub fn notes_box(ui: &mut Ui, notes: &[NoteEntry<'_>]) {
    if notes.is_empty() {
        return;
    }
    let t = Tokens::get();
    egui::Frame::new()
        .fill(t.dialog_footer)
        .stroke(Stroke::new(1.0, t.border))
        .corner_radius(t.radius_sm)
        .inner_margin(Margin::symmetric(t.space_12 as i8, t.space_8 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(0.0));
            ui.spacing_mut().item_spacing.y = t.space_4;
            for (index, entry) in notes.iter().enumerate() {
                if index > 0 {
                    ui.add_space(t.space_2);
                    let (rule, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().hline(rule.x_range(), rule.center().y, Stroke::new(1.0, t.dialog_rule));
                    ui.add_space(t.space_2);
                }
                ui.add(Label::new(RichText::new(&entry.heading).font(fonts::semibold(t.font_small)).color(t.form_dim)).wrap());
                ui.add(Label::new(RichText::new(entry.note).color(t.text)).wrap());
            }
        });
}

/// Lay out changed fields in three aligned, wrapping columns: Field, Before, After.
fn field_table(ui: &mut Ui, fields: &[FieldChange<'_>]) {
    let t = Tokens::get();
    let width = ui.available_width().max(0.0);
    let gap = t.space_12;
    let usable = (width - gap * 2.0).max(0.0);
    let field_w = (usable * 0.24).clamp(110.0_f32.min(usable * 0.34), 220.0);
    let value_w = ((usable - field_w) * 0.5).max(0.0);
    let cols = [(0.0, field_w), (field_w + gap, value_w), (field_w + gap + value_w + gap, value_w)];

    aligned_row(ui, width, &cols, |ui, col| {
        let heading = match col {
            0 => "Field",
            1 => "Before",
            _ => "After",
        };
        ui.add(Label::new(RichText::new(heading).font(fonts::semibold(t.font_small)).color(t.form_dim)).wrap());
    });
    let (rule, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    ui.painter().hline(rule.x_range(), rule.center().y, Stroke::new(1.0, t.dialog_rule));

    for (index, change) in fields.iter().enumerate() {
        ui.push_id(index, |ui| {
            aligned_row(ui, width, &cols, |ui, col| match col {
                0 => {
                    ui.add(Label::new(RichText::new(&change.field).font(fonts::semibold(t.font_body)).color(t.form_dim)).wrap());
                }
                1 => {
                    ui.add(Label::new(RichText::new(change.before).color(t.text_dim)).wrap());
                }
                _ => {
                    ui.add(Label::new(RichText::new(change.after).color(t.text)).wrap());
                }
            });
        });
    }
}

/// Place three side-by-side wrapping cells on one baseline and advance by the tallest cell.
fn aligned_row(ui: &mut Ui, width: f32, cols: &[(f32, f32); 3], mut cell: impl FnMut(&mut Ui, usize)) {
    let top = ui.cursor().min;
    let initial_h = Tokens::get().control_height;
    let mut height: f32 = 0.0;
    for (index, &(offset, col_w)) in cols.iter().enumerate() {
        let rect = Rect::from_min_size(pos2(top.x + offset, top.y), vec2(col_w, initial_h));
        let mut child = ui.new_child(UiBuilder::new().id_salt(("col", index)).max_rect(rect).layout(Layout::top_down(Align::Min)));
        let col_clip = Rect::from_min_max(pos2(top.x + offset, child.clip_rect().top()), pos2(top.x + offset + col_w, child.clip_rect().bottom()));
        child.set_clip_rect(child.clip_rect().intersect(col_clip));
        child.set_width(col_w);
        child.set_max_width(col_w);
        cell(&mut child, index);
        height = height.max(child.min_rect().height());
    }
    ui.advance_cursor_after_rect(Rect::from_min_size(top, vec2(width, height)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The change card groups wrapped publisher notes under the part reference and revision,
    /// then aligns multi-row Field / Before / After columns underneath without row overlap.
    #[test]
    fn change_card_wraps_notes_and_aligns_multi_row_field_columns() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::install(&ctx);
        let note_text = "Replaced the BME280 display name and default value so the schematic label matches the updated Bosch datasheet revision and avoids confusion with the earlier BMP280 pressure-only sensor variant on Sensor node assemblies.";
        let long_before = "BME280 environmental sensor old long description value for wrapping check";
        let long_after = "BME280 environmental sensor updated long description value for wrapping check";
        let mut nodes = std::collections::HashMap::new();
        for _ in 0..2 {
            let mut output = ctx.run_ui(
                egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 600.0))), ..Default::default() },
                |ui| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                        pane(
                            ui,
                            "Library revisions adopted",
                            true,
                            true,
                            |ui| {
                                let notes = [NoteEntry { heading: "Publisher note r2 — Specification".into(), note: note_text }];
                                let fields = [
                                    FieldChange { field: "name".into(), before: long_before, after: long_after },
                                    FieldChange { field: "default_value".into(), before: "BME280_OLD", after: "BME280" },
                                ];
                                change_card(ui, "U5: sensor/bme280 r1 → r2", false, |_| {}, &notes, &fields);
                            },
                            |ui| {
                                let _ = footer_button(ui, true, true, "Undo adoption");
                            },
                        );
                    });
                },
            );
            output.textures_delta.clear();
            if let Some(update) = output.platform_output.accesskit_update {
                for (id, node) in update.nodes {
                    if matches!(node.role(), egui::Role::Button | egui::Role::Label)
                        && let (Some(text), Some(bounds)) = (node.label().or_else(|| node.value()), node.bounds())
                    {
                        nodes.insert(
                            id,
                            (text.to_owned(), Rect::from_min_max(pos2(bounds.x0 as f32, bounds.y0 as f32), pos2(bounds.x1 as f32, bounds.y1 as f32))),
                        );
                    }
                }
            }
        }
        let rect_of = |name: &str| {
            nodes.values().find(|(label, _)| label == name).map(|(_, rect)| *rect).unwrap_or_else(|| {
                let available: Vec<&str> = nodes.values().map(|(label, _)| label.as_str()).collect();
                panic!("missing label {name:?}; available: {available:?}");
            })
        };

        let back = rect_of("Back to Parts Library");
        let reload = rect_of("Reload available revisions");
        let undo = rect_of("Undo adoption");
        let part_header = rect_of("U5: sensor/bme280 r1 → r2");
        let note_heading = rect_of("Publisher note r2 — Specification");
        let note_rect = rect_of(note_text);
        let field_hdr = rect_of("Field");
        let before_hdr = rect_of("Before");
        let after_hdr = rect_of("After");
        let row1_field = rect_of("name");
        let row1_before = rect_of(long_before);
        let row1_after = rect_of(long_after);
        let row2_field = rect_of("default_value");
        let row2_before = rect_of("BME280_OLD");
        let row2_after = rect_of("BME280");

        assert!((back.center().y - reload.center().y).abs() < 2.0, "Back and Reload stay on one header row");
        assert!(part_header.left() >= Tokens::get().space_16, "content keeps left margin");
        assert!(part_header.top() > back.bottom(), "body starts below header");
        assert!(undo.top() > row2_after.bottom(), "Undo sits in the footer below content");
        assert!(note_heading.top() > part_header.bottom(), "note heading grouped under part header");
        assert!(note_rect.top() > note_heading.bottom(), "note text sits under note heading");
        assert!(note_rect.height() > row2_after.height() * 1.5, "long publisher note wraps onto multiple lines: {note_rect:?}");
        assert!(field_hdr.top() > note_rect.bottom(), "field columns sit under publisher note");

        assert!((field_hdr.left() - row1_field.left()).abs() < 1.5 && (row1_field.left() - row2_field.left()).abs() < 1.5);
        assert!((before_hdr.left() - row1_before.left()).abs() < 1.5 && (row1_before.left() - row2_before.left()).abs() < 1.5);
        assert!((after_hdr.left() - row1_after.left()).abs() < 1.5 && (row1_after.left() - row2_after.left()).abs() < 1.5);
        assert!(row1_field.right() < row1_before.left() && row1_before.right() < row1_after.left());
        assert!(row2_field.top() >= row1_before.bottom() && row2_field.top() >= row1_after.bottom(), "second row clears wrapped first row");
    }
}
