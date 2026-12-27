//! Clipboard actions for the editable prompt and read-only conversation.
use egui::{Id, Response, TextEdit, Ui, ViewportCommand};
use pcbcraft_chrome::{MenuItem, automation::human_input, menu};

/// Return clipboard events to the draft with its original selection intact.
pub(super) fn draft(ui: &mut Ui, id: Id, enabled: bool, edit: TextEdit<'_>) {
    // A secondary press moves TextEdit's caret and clicking a menu row takes
    // focus. Preserve the selection across both until the native event arrives.
    let opening = ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary));
    let previous = if opening || ui.ctx().read_response(id).is_some_and(|r| r.context_menu_opened()) {
        TextEdit::load_state(ui.ctx(), id).and_then(|state| state.cursor.char_range()).filter(|range| !range.is_empty())
    } else {
        None
    };
    let response = ui.add_enabled(enabled, edit.id(id));
    if !response.enabled() || !human_input(&response.ctx) {
        return;
    }
    if ((opening && response.contains_pointer()) || response.context_menu_opened())
        && let Some(range) = previous
        && let Some(mut state) = TextEdit::load_state(ui.ctx(), id)
    {
        state.cursor.set_char_range(Some(range));
        TextEdit::store_state(ui.ctx(), id, state);
    }
    menu::context(&response, |ui| {
        let selected = TextEdit::load_state(ui.ctx(), id).and_then(|state| state.cursor.char_range()).is_some_and(|range| !range.is_empty());
        for (label, handle, enabled, command) in [
            ("Cut", "assistant:draft:cut", selected, ViewportCommand::RequestCut),
            ("Copy", "assistant:draft:copy", selected, ViewportCommand::RequestCopy),
            ("Paste", "assistant:draft:paste", true, ViewportCommand::RequestPaste),
        ] {
            if MenuItem::new(label).named(handle).enabled(enabled).show(ui) {
                // The native clipboard event arrives next frame. Route it back through
                // TextEdit so selection, undo and the prompt length limit still apply.
                response.request_focus();
                ui.ctx().send_viewport_cmd(command);
            }
        }
    });
}

/// Offer the original message text, including Markdown, only for human input.
pub(super) fn message(ui: &Ui, response: &Response, label: &str, text: &str) {
    if !response.enabled() || !human_input(ui.ctx()) || text.is_empty() {
        return;
    }
    // A reply can span multiple labels. Leave their primary drag selection intact.
    let click = ui
        .input(|i| i.pointer.secondary_clicked().then(|| i.pointer.interact_pos()).flatten())
        .filter(|pos| response.contains_pointer() && response.rect.contains(*pos));
    menu::context_with_click(response, click, |ui| {
        if MenuItem::new(label).named("assistant:message:copy").show(ui) {
            ui.ctx().copy_text(text.to_owned());
        }
    });
}

/// A visible Copy for one message, for the pointer and the keyboard. It takes the same
/// original text as the right-click action: Markdown and code as written, without the
/// message's time, status labels or controls.
pub(super) fn copy_button(ui: &mut Ui, name: &str, text: &str) {
    if pcbcraft_chrome::assistant::copy_button(ui, name).clicked() && human_input(ui.ctx()) && !text.is_empty() {
        ui.ctx().copy_text(text.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, TextEdit, accesskit::Role};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };

    use super::*;

    /// Check selection and focus in both themes by injecting clipboard events into the draft.
    #[test]
    fn right_click_preserves_selection_and_routes_clipboard_back_to_draft() {
        for dark in [false, true] {
            let id = egui::Id::unique("draft");
            let mut h = Harness::builder().build_ui_state(
                |ui, text: &mut String| {
                    draft(ui, id, true, TextEdit::multiline(text).hint_text("Draft"));
                    let reply = ui.scope(|ui| {
                        ui.label("Answer");
                    });
                    message(ui, &reply.response, "Copy reply", "**Answer**");
                },
                "Ask me".to_owned(),
            );
            pcbcraft_chrome::install(&h.ctx);
            pcbcraft_chrome::theme::apply_theme(&h.ctx, dark, None);
            h.run();
            h.get_by_role(Role::MultilineTextInput).click_secondary();
            h.run();
            assert!(h.get_by_label("Cut").accesskit_node().is_disabled());
            assert!(h.get_by_label("Copy").accesskit_node().is_disabled());
            h.get_by_label("Paste").click();
            h.run();
            assert!(h.ctx.memory(|m| m.has_focus(id)));
            h.event(Event::Paste("!".into()));
            h.run();
            assert_eq!(h.state(), "Ask me!");

            let mut state = TextEdit::load_state(&h.ctx, id).unwrap();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(3))));
            TextEdit::store_state(&h.ctx, id, state);
            h.get_by_role(Role::MultilineTextInput).click_secondary();
            h.run();
            assert!(!h.get_by_label("Copy").accesskit_node().is_disabled());
            h.get_by_label("Cut").click();
            h.run();
            h.event(Event::Cut);
            h.run();
            assert_eq!(h.state(), " me!");

            h.get_by_label("Answer").click_secondary();
            h.run();
            h.get_by_label("Copy reply").click();
            h.run();
            assert!(h.query_by_label("Copy reply").is_none());
        }
    }
}
