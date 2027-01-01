//! Context actions operate on the owning canvas tool through the existing host handlers.
use super::*;
use pcbcraft_chrome::{menu::MenuIcon, workspace::ToolIcon};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Action {
    Copy,
    Cut,
    Paste,
    PasteOptions,
    Duplicate,
    SaveBlock,
    InsertBlock(Option<Point>),
    MoveToNewSheet,
    Symbols,
    Wire,
    Ground,
    Rotate(QuarterTurn),
    Repeat(bool),
    FlipWire,
    Cancel,
    SelectAll,
    UnselectAll,
    Fit,
    ZoomToSelection,
    Grid(i64),
    /// Align or distribute the selected symbols, as the Modify menu row of the same name does.
    Arrange(crate::ribbon::Arrange),
}

/// Placement and wire modes keep their tool while a context popup temporarily owns input.
pub(super) fn supports(tool: Option<&Tool>) -> bool {
    matches!(tool, Some(Tool::PlaceSymbol { .. } | Tool::Wire { .. })) || matches!(tool, Some(Tool::NetLabel { label, .. }) if label.id == 0)
}

/// Offer view actions on empty canvas instead of immediately closing an empty popup.
pub(super) fn idle(ui: &mut Ui, spacing_nm: i64, unit: pcbcraft_chrome::units::Unit, keymap: &crate::keymap::Keymap) -> Option<Action> {
    let wire_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_DRAW_WIRE);
    let symbol_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_ADD_SYMBOL);
    let drawing = [
        ("Draw wires", ToolIcon::Wire, wire_key.as_str(), Action::Wire),
        ("Place symbol…", ToolIcon::Symbol, symbol_key.as_str(), Action::Symbols),
        ("Place ground", ToolIcon::Ground, "", Action::Ground),
    ]
    .into_iter()
    .find_map(|(label, icon, key, action)| MenuItem::new(label).tool_icon(icon).shortcut(key).show(ui).then_some(action));
    if drawing.is_some() {
        return drawing;
    }
    menu::separator(ui);
    let select_all_key = keymap.display_or_empty(crate::keymap::EDIT_SELECT_ALL);
    let selection = [
        (MenuItem::new("Select all").tool_icon(ToolIcon::Select).shortcut(&select_all_key), Action::SelectAll),
        (MenuItem::new("Unselect all"), Action::UnselectAll),
    ]
    .into_iter()
    .find_map(|(row, action)| row.show(ui).then_some(action));
    if selection.is_some() {
        return selection;
    }
    menu::separator(ui);
    if MenuItem::new("Fit schematic").tool_icon(ToolIcon::Fit).show(ui) {
        return Some(Action::Fit);
    }
    MenuItem::new("Grid")
        .tool_icon(ToolIcon::Grid)
        .shortcut("›")
        .submenu(ui, |ui| {
            canvas_grid::SCHEMATIC_SPACING_PRESETS_NM.into_iter().find_map(|preset| {
                let label = canvas_grid::spacing_label(preset, unit);
                MenuItem::new(&label).choice(preset == spacing_nm).show(ui).then_some(Action::Grid(preset))
            })
        })
        .and_then(|menu| menu.inner)
}

/// Present active tool actions as aligned menu rows, with Cancel in its own group.
/// Actions change the placement preference or tool preview; only a later canvas press commits.
pub(super) fn active(ui: &mut Ui, tool: Option<&Tool>, repeat: bool, keymap: &crate::keymap::Keymap) -> Option<Action> {
    let keys = egui::Modifiers { ctrl: ui.input(|i| i.modifiers.ctrl), ..egui::Modifiers::NONE };
    if ui.input_mut(|i| i.consume_key(keys, Key::Escape)) {
        ui.close();
        return Some(Action::Cancel);
    }
    if matches!(tool, Some(Tool::Wire { .. })) {
        if MenuItem::new("Switch bend direction").tool_icon(ToolIcon::Wire).shortcut("Space").show(ui) {
            return Some(Action::FlipWire);
        }
    } else {
        let rotate_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_ROTATE);
        if MenuItem::new("Rotate").tool_icon(ToolIcon::Rotate).shortcut(&rotate_key).show(ui) {
            return Some(Action::Rotate(QuarterTurn::Counterclockwise));
        }
        let rotate_cw_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_ROTATE_CW);
        if MenuItem::new("Rotate Clockwise").tool_icon(ToolIcon::Rotate).shortcut(&rotate_cw_key).show(ui) {
            return Some(Action::Rotate(QuarterTurn::Clockwise));
        }
        if MenuItem::new("Repeat placement").toggle(repeat).show(ui) {
            return Some(Action::Repeat(!repeat));
        }
    }
    menu::separator(ui);
    MenuItem::new("Cancel").icon(MenuIcon::Close).shortcut("Esc").show(ui).then_some(Action::Cancel)
}

/// Clipboard actions follow the existing selection while Paste always reads the system clipboard.
/// Save as Block… captures the selection or the whole sheet; Insert Block… targets the clicked point.
pub(super) fn clipboard(
    ui: &mut Ui,
    selected: bool,
    insert_at: Option<Point>,
    (can_save_block, can_insert_block): (bool, bool),
    keymap: &crate::keymap::Keymap,
) -> Option<Action> {
    let copy_key = keymap.display_or_empty(crate::keymap::EDIT_COPY);
    let cut_key = keymap.display_or_empty(crate::keymap::EDIT_CUT);
    let paste_key = keymap.display_or_empty(crate::keymap::EDIT_PASTE);
    let paste_options_key = keymap.display_or_empty(crate::keymap::EDIT_PASTE_OPTIONS);
    let duplicate_key = keymap.display_or_empty(crate::keymap::EDIT_DUPLICATE);
    // The ribbon's Clipboard group draws every clipboard action with its sheet glyph.
    [
        ("Copy", copy_key.as_str(), Action::Copy, selected),
        ("Cut", cut_key.as_str(), Action::Cut, selected),
        ("Paste", paste_key.as_str(), Action::Paste, true),
        ("Paste Options…", paste_options_key.as_str(), Action::PasteOptions, true),
        ("Save as Block…", "", Action::SaveBlock, can_save_block),
        ("Insert Block…", "", Action::InsertBlock(insert_at), can_insert_block),
        ("Duplicate", duplicate_key.as_str(), Action::Duplicate, selected),
    ]
    .into_iter()
    .find_map(|(label, key, action, enabled)| {
        MenuItem::new(label).tool_icon(ToolIcon::Sheet).shortcut(key).enabled(enabled).show(ui).then_some(action)
    })
}

/// Moving selected symbols or wires to a new child sheet opens a form; nothing changes until Move.
/// Zoom to Selection frames the selected objects and changes the view only.
pub(super) fn split(ui: &mut Ui, selected: bool, any: bool) -> Option<Action> {
    if MenuItem::new("Move to New Sheet…").tool_icon(ToolIcon::Sheet).enabled(selected).show(ui) {
        return Some(Action::MoveToNewSheet);
    }
    MenuItem::new("Zoom to Selection").tool_icon(ToolIcon::ZoomSelection).enabled(any).show(ui).then_some(Action::ZoomToSelection)
}

/// The Align submenu of a multi-object selection's menu, followed by a divider: the Modify
/// menu's align and distribute rows, with its labels, glyph and order. It appears only when
/// `symbols`, the number of selected symbols, is at least two; each row is enabled under the
/// Modify menu's rule, so distributing still needs three. Choosing a row only reports it; the
/// host applies the edit.
pub(super) fn align(ui: &mut Ui, symbols: usize) -> Option<Action> {
    use crate::ribbon::Arrange;
    if !Arrange::ALL.iter().any(|arrange| arrange.available(symbols)) {
        return None;
    }
    let chosen = MenuItem::new("Align")
        .tool_icon(ToolIcon::Align)
        .submenu(ui, |ui| {
            Arrange::ALL.into_iter().find_map(|arrange| {
                MenuItem::new(arrange.label())
                    .tool_icon(ToolIcon::Align)
                    .enabled(arrange.available(symbols))
                    .show(ui)
                    .then_some(Action::Arrange(arrange))
            })
        })
        .and_then(|menu| menu.inner);
    menu::separator(ui);
    chosen
}
