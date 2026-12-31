//! The adaptive ribbon command row: a thin adapter over the pinned toolkit's `ribbon::show`,
//! which fits every group of a tab to the room there is (`ribbon::fit`): buttons narrow, groups
//! hand their last buttons to their drop-down and collapse to one button, and the last groups
//! move into the » menu. Nothing scrolls, nothing is dropped, and command order is kept.
//!
//! Hosts keep writing a tab's commands as ordinary immediate-mode calls
//! ([`super::ribbon_group`], [`super::ribbon_control`], [`super::ribbon_separator`]). The
//! toolkit has to see every group before it draws one, so [`super::ribbon_with_controls`] runs
//! that host code twice in the same frame: [`collect`] only records the groups, [`show`] draws
//! the fitted row with their drop-downs, and [`dispatch`] answers each group call with what was
//! chosen on it. Command state and handling stay with the host.
//!
//! Each command keeps its live MCP name (`toolbar:GROUP:LABEL`) in every layout: on its button,
//! or on its row while the group's drop-down or the » menu is open. While it is folded away it
//! is published as folded, with the visible control that reveals it
//! ([`crate::automation::publish_folded`]); a named click asks the row to open that drop-down
//! ([`crate::automation::request_reveal`]) and then clicks the row.

use std::cell::RefCell;

use egui::{Align, Layout, Rect, Response, Role, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use solidcraft_ui_kit::ribbon as shared;

use super::{RIBBON_TOOL_ICON, RibbonTool, ToolIcon, paint_icon};
use crate::{Tokens, menu::CheckKind};

/// The live MCP name of the » button that holds the groups with no room on the row.
pub const MORE_TARGET: &str = "toolbar:more";

/// An owned copy of a [`RibbonTool`], kept from the collecting pass to the dispatching pass.
struct Tool {
    icon: ToolIcon,
    /// The command's automation identity within its group: its label for a button, the
    /// caller's key for a drop-down-only entry. Names its targets and salts its menu row id.
    key: String,
    label: String,
    description: String,
    shortcut: String,
    enabled: bool,
    active: bool,
    menu_check: Option<CheckKind>,
}

impl Tool {
    /// Copy `tool`, identified within its group by `key`.
    fn new(key: &str, tool: &RibbonTool<'_>) -> Self {
        Self {
            icon: tool.icon,
            key: key.to_owned(),
            label: tool.label.to_owned(),
            description: tool.description.to_owned(),
            shortcut: tool.shortcut.to_owned(),
            enabled: tool.enabled,
            active: tool.active,
            menu_check: tool.menu_check,
        }
    }
}

/// One group as the host described it this frame.
pub(super) struct Entry {
    title: String,
    /// Its buttons first, then the entries listed only in its drop-down.
    tools: Vec<Tool>,
    buttons: usize,
    /// An inline control of this width ([`super::ribbon_control`]) in place of buttons.
    control: Option<f32>,
}

impl Entry {
    /// A group of buttons and drop-down-only entries. A button is identified by its label, a
    /// drop-down-only entry by the key paired with it, so user-named entries keep identities
    /// distinct from their display labels.
    fn group(title: &str, tools: &[RibbonTool<'_>], menu: &[(&str, RibbonTool<'_>)]) -> Self {
        let buttons = tools.len();
        let tools = tools.iter().map(|tool| Tool::new(tool.label, tool)).chain(menu.iter().map(|(key, tool)| Tool::new(key, tool))).collect();
        Self { title: title.to_owned(), tools, buttons, control: None }
    }

    /// The live MCP name of command `index`, the same on its button and its menu rows.
    fn target(&self, index: usize) -> Option<String> {
        self.tools.get(index).map(|tool| format!("toolbar:{}:{}", self.title, tool.key))
    }
}

/// Where a group's drop-down opens, and whether this frame opens, closes or toggles it.
#[derive(Clone, Copy)]
struct Menu {
    id: egui::Id,
    anchor: Rect,
    layer: egui::LayerId,
    /// The control that opens it, for the shared menu keyboard handling.
    widget: Option<egui::Id>,
    command: Option<egui::containers::SetOpenCommand>,
}

/// What the row made of one group this frame, handed back to the host's call for it.
#[derive(Default)]
pub(super) struct Placed {
    title: String,
    /// The command chosen on its button, drop-down or » row.
    picked: Option<usize>,
    /// The buttons drawn, by command index, for host-owned popups attached to them.
    buttons: Vec<(usize, Response)>,
    /// Where an inline control is drawn on the row.
    control: Option<Rect>,
    /// A folded inline control's drop-down.
    menu: Option<Menu>,
}

/// The pass a host's group call belongs to.
enum Phase {
    Collect(Vec<Entry>),
    Dispatch { placed: Vec<Placed>, next: usize },
}

thread_local! {
    /// The command row being fitted on this thread. Ribbons do not nest, and each pass restores
    /// what it replaced, so a group drawn outside a ribbon is never captured.
    static PHASE: RefCell<Option<Phase>> = const { RefCell::new(None) };
}

/// What a host's group call should do in the current pass.
pub(super) enum Hosted {
    /// No fitted row is being drawn: draw the group on its own.
    Unmanaged,
    /// The group was recorded; draw nothing and report no choice yet.
    Collected,
    /// The row was drawn: the choice made on this group and its drawn buttons.
    Dispatched(Option<usize>, Vec<(usize, Response)>),
}

/// Whether host calls are being collected or dispatched for a fitted row, in which case
/// separators are the toolkit's and the host draws none of its own.
pub(super) fn active() -> bool {
    PHASE.with(|phase| phase.borrow().is_some())
}

/// Record a group in the collecting pass, or answer it in the dispatching pass. A dispatched
/// group whose title no longer matches the recorded one (the host changed its groups between
/// the passes) reports no choice rather than another group's.
pub(super) fn group(title: &str, tools: &[RibbonTool<'_>], menu: &[(&str, RibbonTool<'_>)]) -> Hosted {
    PHASE.with(|phase| match &mut *phase.borrow_mut() {
        None => Hosted::Unmanaged,
        Some(Phase::Collect(entries)) => {
            entries.push(Entry::group(title, tools, menu));
            Hosted::Collected
        }
        Some(Phase::Dispatch { placed, next }) => {
            let slot = placed.get_mut(*next);
            *next += 1;
            match slot {
                Some(slot) if slot.title == title => Hosted::Dispatched(slot.picked.take(), std::mem::take(&mut slot.buttons)),
                _ => Hosted::Dispatched(None, Vec::new()),
            }
        }
    })
}

/// Record an inline control in the collecting pass, or draw it in the dispatching pass: in its
/// slot on the row, or in its drop-down while its group is collapsed or in the » menu.
/// Both placements inherit the host control's disabled state. Return false outside a
/// fitted row so the caller can draw the control inline.
pub(super) fn control(ui: &mut Ui, title: &str, width: f32, add: impl FnOnce(&mut Ui)) -> bool {
    enum Step {
        Unmanaged,
        Collected,
        Slot(Option<Rect>, Option<Menu>),
    }
    let step = PHASE.with(|phase| match &mut *phase.borrow_mut() {
        None => Step::Unmanaged,
        Some(Phase::Collect(entries)) => {
            entries.push(Entry { title: title.to_owned(), tools: Vec::new(), buttons: 0, control: Some(width) });
            Step::Collected
        }
        Some(Phase::Dispatch { placed, next }) => {
            let slot = placed.get(*next).filter(|slot| slot.title == title).map(|slot| (slot.control, slot.menu));
            *next += 1;
            let (control, menu) = slot.unwrap_or((None, None));
            Step::Slot(control, menu)
        }
    });
    match step {
        Step::Unmanaged => false,
        Step::Collected => true,
        Step::Slot(Some(slot), _) => {
            let t = Tokens::get();
            let body =
                Rect::from_min_size(slot.min + vec2(t.space_6, t.space_6), vec2((slot.width() - t.space_12).max(0.0), slot.height() - t.space_8));
            let mut control_ui = ui.new_child(UiBuilder::new().id_salt(("ribbon_control", title)).max_rect(body));
            add(&mut control_ui);
            true
        }
        Step::Slot(None, Some(menu)) => {
            // The popup has a separate layer. A single control can be disabled
            // by its host while the rest of the ribbon remains interactive.
            let enabled = ui.is_enabled();
            control_menu(ui.ctx(), menu, |ui| {
                if !enabled {
                    ui.disable();
                }
                ui.set_min_width(width);
                add(ui)
            });
            true
        }
        Step::Slot(None, None) => true,
    }
}

/// Run the host's commands without drawing them, recording each group they describe.
pub(super) fn collect(ui: &mut Ui, host: impl FnOnce(&mut Ui)) -> Vec<Entry> {
    let previous = PHASE.with(|phase| phase.replace(Some(Phase::Collect(Vec::new()))));
    let mut scratch = ui.new_child(UiBuilder::new().id_salt("ribbon_collect").max_rect(ui.max_rect()).invisible());
    host(&mut scratch);
    match PHASE.with(|phase| phase.replace(previous)) {
        Some(Phase::Collect(entries)) => entries,
        _ => Vec::new(),
    }
}

/// Run the host's commands again, answering each group call with what [`show`] recorded for
/// it. Inline controls draw into `ui` at the places the row gave them; nothing is allocated.
pub(super) fn dispatch(ui: &mut Ui, placed: Vec<Placed>, host: impl FnOnce(&mut Ui)) {
    let previous = PHASE.with(|phase| phase.replace(Some(Phase::Dispatch { placed, next: 0 })));
    let mut host_ui = ui.new_child(UiBuilder::new().id_salt("ribbon_dispatch").max_rect(ui.max_rect()));
    host(&mut host_ui);
    PHASE.with(|phase| phase.replace(previous));
}

/// Draw one group outside a fitted row, at its natural width, for a caller that is not
/// inside [`super::ribbon_with_controls`]. Returns the choice and the drawn buttons.
///
/// The host allocation is exactly the visible panel, so its buttons and caption are centred in
/// what the caller lays out. The toolkit's separator gap and fitting reserve extend past the
/// allocation's right edge, so the toolkit fits the group at its natural width without folding it.
pub(super) fn standalone(
    ui: &mut Ui,
    title: &str,
    tools: &[RibbonTool<'_>],
    menu: &[(&str, RibbonTool<'_>)],
) -> (Option<usize>, Vec<(usize, Response)>) {
    let entry = Entry::group(title, tools, menu);
    let panel = shared::panel_width(&sizes(ui.painter(), &entry).iter().map(|size| size.width).collect::<Vec<_>>());
    let (_, allocated) = ui.allocate_space(vec2(panel, shared::GROUP_HEIGHT));
    let rect = Rect::from_min_size(allocated.min, vec2(panel + shared::PANEL_GAP + 4.0, allocated.height()));
    let mut placed = show(ui, &[entry], rect);
    placed.pop().map_or((None, Vec::new()), |placed| (placed.picked, placed.buttons))
}

/// The toolkit sizes of a group's buttons: each measured from its label, never narrower than
/// its share of the group's caption and caret, so the caption stays inside its group. An
/// inline control keeps its fixed width.
fn sizes(painter: &egui::Painter, entry: &Entry) -> Vec<shared::ButtonSize> {
    if let Some(width) = entry.control {
        return vec![shared::ButtonSize { width, min_width: width }];
    }
    let shown = entry.tools.get(..entry.buttons).unwrap_or_default();
    let caption_font = egui::FontId::proportional(solidcraft_theme::Tokens::get().font_caption);
    let caption = painter.layout_no_wrap(entry.title.clone(), caption_font, egui::Color32::WHITE).size().x + 24.0;
    let gaps = shown.len().saturating_sub(1) as f32 * shared::BUTTON_GAP;
    let share = (caption - 8.0 - gaps) / shown.len().max(1) as f32;
    shown
        .iter()
        .map(|tool| {
            let width = shared::button_width(painter, &tool.label).max(share);
            shared::ButtonSize { width, min_width: shared::BUTTON_MIN_WIDTH.max(share).min(width) }
        })
        .collect()
}

/// The registry names the toolkit publishes the row's parts under; PCBcraft's live MCP names
/// are published separately by this adapter.
struct Names {
    button: String,
    button_rect: String,
    split: String,
    collapsed: String,
    section: String,
    section_target: String,
    group: String,
    running: String,
    reveal: String,
    more: String,
    more_row: String,
    collapsed_count: String,
    more_count: String,
    trimmed_count: String,
    drag: String,
    drag_remove: String,
}

impl Names {
    fn new() -> Self {
        let name = |part: &str| format!("pcbcraft:ribbon:{part}:");
        Self {
            button: name("button"),
            button_rect: name("button_rect"),
            split: name("split"),
            collapsed: name("collapsed"),
            section: name("section"),
            section_target: name("section_target"),
            group: name("group"),
            running: name("running"),
            reveal: name("reveal"),
            more: name("more"),
            more_row: name("more_row"),
            collapsed_count: name("collapsed_count"),
            more_count: name("more_count"),
            trimmed_count: name("trimmed_count"),
            drag: name("drag"),
            drag_remove: name("drag_remove"),
        }
    }
}

/// The popup id of a group's drop-down: stable across layouts, so a drop-down opened from the
/// group's caption, its collapsed button or the » menu is the same menu.
fn menu_id(title: &str) -> egui::Id {
    egui::Id::unique(("pcbcraft.ribbon.menu", title))
}

/// Fit and draw the collected groups in `rect` with the toolkit, draw the open drop-downs,
/// publish live MCP targets (visible and folded) and record each group's choice.
///
/// A group's caption opens its drop-down, listing every command with its glyph, shortcut and
/// check state; a collapsed group's button opens the same drop-down. Groups in the » menu list
/// their commands in its flyouts; an inline control there opens its own drop-down at ». A
/// pending reveal request for a folded command opens the drop-down that holds it.
/// A disabled ribbon closes its open drop-downs, a folded inline control's included, and
/// disables the rows of an open » flyout.
pub(super) fn show(ui: &mut Ui, entries: &[Entry], rect: Rect) -> Vec<Placed> {
    let t = Tokens::get();
    let ctx = ui.ctx().clone();
    let names = Names::new();
    let ids: Vec<Vec<String>> = entries
        .iter()
        .map(|entry| {
            if entry.control.is_some() {
                vec![format!("{}:control", entry.title)]
            } else {
                entry.tools.iter().map(|tool| format!("{}:{}", entry.title, tool.key)).collect()
            }
        })
        .collect();
    let widths: Vec<Vec<shared::ButtonSize>> = entries.iter().map(|entry| sizes(ui.painter(), entry)).collect();
    let groups = entries
        .iter()
        .zip(&ids)
        .zip(&widths)
        .map(|((entry, ids), widths)| {
            let buttons: Vec<shared::Button<'_>> = if entry.control.is_some() {
                ids.iter().zip(widths).map(|(id, size)| button(id, "", &entry.title, *size, true, false, true)).collect()
            } else {
                entry
                    .tools
                    .iter()
                    .zip(ids)
                    .zip(widths)
                    .map(|((tool, id), size)| button(id, &tool.label, &tool.description, *size, tool.enabled, tool.active, false))
                    .collect()
            };
            shared::Group {
                key: &entry.title,
                name: &entry.title,
                label: &entry.title,
                tip: &entry.title,
                buttons,
                cells: Vec::new(),
                commands: ids.iter().map(String::as_str).collect(),
                icon: None,
                enabled: true,
                open: egui::Popup::is_id_open(&ctx, menu_id(&entry.title)) || held(&ctx, menu_id(&entry.title)),
                running: None,
                more: Vec::new(),
            }
        })
        .collect();
    let button_prefixes = [names.button.as_str()];
    let row = shared::Row {
        groups,
        labels: true,
        small_icons: false,
        accent: solidcraft_theme::TabAccent::current(&ctx),
        exit: false,
        reveal: None,
        more_tip: "More commands",
        handles: shared::Handles {
            button: &button_prefixes,
            button_rect: &names.button_rect,
            split: &names.split,
            cell: &[],
            collapsed: &names.collapsed,
            section: &names.section,
            section_target: &names.section_target,
            group: &names.group,
            running: &names.running,
            reveal: &names.reveal,
            more: &names.more,
            more_row: &names.more_row,
            collapsed_count: &names.collapsed_count,
            more_count: &names.more_count,
            trimmed_count: &names.trimmed_count,
            drag: &names.drag,
            drag_remove: &names.drag_remove,
        },
    };
    let mut row_ui = ui.new_child(UiBuilder::new().id_salt("ribbon_row").max_rect(rect).layout(Layout::left_to_right(Align::Min)));
    row_ui.set_clip_rect(ui.clip_rect().intersect(rect));
    let mut open_at_more = None;
    // The toolkit owns overflow menu drawing; command state and dispatch stay in the host.
    let enabled = row_ui.is_enabled();
    let mut more_rows = |index: usize| {
        let entry = entries.get(index)?;
        if entry.control.is_some() {
            let mut item = solidcraft_ui_kit::Item::action(&format!("pcbcraft:ribbon:control:{index}"), &format!("{}…", entry.title), "").on(enabled);
            item.aliases.push(format!("toolbar:{}:menu", entry.title));
            return Some(vec![item]);
        }
        Some(overflow_items(entry, &ids[index], enabled))
    };
    let out = shared::show(&mut row_ui, &row, rect, &mut more_rows);
    let mut placed: Vec<Placed> = entries.iter().map(|entry| Placed { title: entry.title.clone(), ..Placed::default() }).collect();
    let mut drawn: Vec<Vec<bool>> = entries.iter().map(|entry| vec![false; entry.tools.len()]).collect();
    for button in out.buttons {
        let (Some(entry), Some(slot)) = (entries.get(button.group), placed.get_mut(button.group)) else { continue };
        if entry.control.is_some() {
            slot.control = Some(button.whole);
            continue;
        }
        let Some(tool) = entry.tools.get(button.index).filter(|_| !button.cell) else {
            continue;
        };
        if let Some(seen) = drawn.get_mut(button.group).and_then(|group| group.get_mut(button.index)) {
            *seen = true;
        }
        crate::automation::publish_enabled(&row_ui, &button.response, format!("toolbar:{}:{}", entry.title, tool.key), tool.enabled);
        paint_icon(row_ui.painter(), tool.icon, pos2(button.whole.center().x, button.whole.top() + 16.0), RIBBON_TOOL_ICON, t, tool.enabled);
        button.response.widget_info(|| WidgetInfo::selected(Role::Button, tool.enabled && row_ui.is_enabled(), tool.active, &tool.description));
        let response = button.response.on_hover_text(tool.description.as_str());
        slot.buttons.push((button.index, response));
    }
    let mut toggled = Vec::new();
    for action in &out.actions {
        match action {
            shared::Action::Run { id, .. } => {
                if let Some((group, index)) = ids.iter().enumerate().find_map(|(g, ids)| ids.iter().position(|known| known == id).map(|i| (g, i)))
                    && entries.get(group).is_some_and(|entry| entry.control.is_none())
                    && let Some(slot) = placed.get_mut(group)
                {
                    slot.picked = Some(index);
                }
            }
            shared::Action::Section { group } | shared::Action::Open { group } => toggled.push(*group),
            _ => {}
        }
    }
    for item in &out.menu_picked {
        if let Some(index) = item.id.strip_prefix("pcbcraft:ribbon:control:").and_then(|index| index.parse::<usize>().ok()) {
            open_at_more = Some(index);
        } else if let Some((group, index)) =
            ids.iter().enumerate().find_map(|(g, ids)| ids.iter().position(|known| known == &item.id).map(|i| (g, i)))
            && let Some(slot) = placed.get_mut(group)
        {
            slot.picked = Some(index);
        }
    }
    for (item, response) in &out.menu_rows {
        // Popup rows live outside the ribbon's clip rectangle and keep their own layer.
        let publish = |name| {
            crate::automation::layer_region(&ctx, response.layer_id, name, response.interact_rect, item.enabled && enabled && response.enabled())
        };
        if let Some(index) = item.id.strip_prefix("ribbon:overflow:").and_then(|index| index.parse::<usize>().ok())
            && let Some(entry) = entries.get(index)
        {
            publish(format!("toolbar:{}:overflow", entry.title));
        }
        for alias in &item.aliases {
            publish(alias.clone());
        }
    }
    let more_rect = solidcraft_ui_registry::rect_of(&names.more).filter(|_| out.groups.len() < entries.len());
    if let Some(more) = more_rect {
        crate::automation::layer_region(&ctx, row_ui.layer_id(), MORE_TARGET, more.intersect(row_ui.clip_rect()), row_ui.is_enabled());
    }
    let reveal = crate::automation::take_reveal(&ctx);
    let mut menus: Vec<Option<Menu>> = entries.iter().map(|_| None).collect();
    for group in &out.groups {
        let Some(entry) = entries.get(group.group) else { continue };
        let response = &group.label_response;
        crate::automation::publish(&row_ui, response, format!("toolbar:{}:menu", entry.title));
        response.widget_info(|| WidgetInfo::labeled(Role::Button, row_ui.is_enabled(), format!("{} menu", entry.title)));
        if group.collapsed
            && let Some(collapsed) = ctx.read_response(row_ui.scope_id().with(("panel_free", entry.title.as_str())))
        {
            crate::automation::publish(&row_ui, &collapsed, format!("toolbar:{}:collapsed", entry.title));
            collapsed.widget_info(|| WidgetInfo::labeled(Role::Button, row_ui.is_enabled(), format!("{} commands", entry.title)));
            if let Some(tool) = entry.tools.first() {
                paint_icon(row_ui.painter(), tool.icon, collapsed.rect.center() - vec2(0.0, 3.0), RIBBON_TOOL_ICON, t, true);
            }
        }
        if let Some(menu) = menus.get_mut(group.group) {
            *menu = Some(Menu { id: menu_id(&entry.title), anchor: group.label, layer: response.layer_id, widget: Some(response.id), command: None });
        }
    }
    // Menus that open or toggle this pass, and the folded controls' drop-downs: a group menu opened
    // over a held drop-down replaces its choice list, so it releases the hold (see `control_menu`).
    let mut commanded = Vec::new();
    let mut controls = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Some(slot) = placed.get_mut(index) else { continue };
        let folded = |tool: usize| !drawn.get(index).and_then(|group| group.get(tool)).copied().unwrap_or(false);
        let on_row = menus.get(index).is_some_and(Option::is_some);
        let Some(mut menu) =
            menus.get(index).copied().flatten().or_else(|| {
                more_rect.map(|anchor| Menu { id: menu_id(&entry.title), anchor, layer: row_ui.layer_id(), widget: None, command: None })
            })
        else {
            continue;
        };
        let revealed =
            reveal.as_deref().is_some_and(|name| (0..entry.tools.len()).any(|tool| folded(tool) && entry.target(tool).as_deref() == Some(name)));
        menu.command = if revealed || open_at_more == Some(index) {
            Some(egui::containers::SetOpenCommand::Bool(true))
        } else if toggled.contains(&index) {
            Some(egui::containers::SetOpenCommand::Toggle)
        } else {
            None
        };
        if menu.command.is_some() {
            commanded.push(menu.id);
        }
        if entry.control.is_some() {
            controls.push(menu.id);
            // An inline control on the row is its own editor; folded away, its drop-down shows it.
            // That drop-down is a popup outside the host's enabled scope, so a disabled ribbon
            // closes it rather than leave the control editable.
            if row_ui.is_enabled() {
                slot.menu = slot.control.is_none().then_some(menu);
            } else {
                egui::Popup::close_id(&ctx, menu.id);
            }
            continue;
        }
        let via = if on_row { format!("toolbar:{}:menu", entry.title) } else { MORE_TARGET.to_owned() };
        for (tool_index, tool) in entry.tools.iter().enumerate() {
            if folded(tool_index)
                && let Some(name) = entry.target(tool_index)
            {
                crate::automation::publish_folded(&row_ui, name, via.as_str(), tool.enabled);
            }
        }
        let shown = drawn.get(index).map_or(&[][..], Vec::as_slice);
        // The drop-down is its own popup, outside the host's enabled scope: a disabled ribbon
        // closes it so its rows cannot run commands whose buttons are disabled.
        if !row_ui.is_enabled() {
            egui::Popup::close_id(&ctx, menu.id);
            continue;
        }
        if let Some(Some(picked)) = group_menu(&ctx, menu, |ui| menu_rows(ui, entry, shown)) {
            slot.picked = Some(picked);
        }
    }
    release_holds(&ctx, &commanded, &controls);
    placed
}

/// Release every folded control drop-down's hold when another ribbon menu was commanded open or
/// toggled this pass: egui keeps one open popup, so that menu now owns the slot the control's
/// choice list held. A control commanded itself keeps its hold for [`control_menu`] to resolve.
fn release_holds(ctx: &egui::Context, commanded: &[egui::Id], controls: &[egui::Id]) {
    for id in controls.iter().filter(|id| commanded.iter().any(|other| other != *id)) {
        ctx.data_mut(|data| data.insert_temp(held_key(*id), false));
    }
}

/// One toolkit button for a command (or an inline control's slot, which the host paints).
fn button<'a>(
    id: &'a str,
    label: &'a str,
    name: &'a str,
    size: shared::ButtonSize,
    enabled: bool,
    pressed: bool,
    control: bool,
) -> shared::Button<'a> {
    shared::Button {
        id,
        run: id,
        label,
        name,
        icon: crate::ribbon_icons::HOST_PAINTED,
        size,
        enabled,
        planned: false,
        pressed,
        exit: false,
        split: None,
        app_paints: control,
        covers: &[],
    }
}

/// Show a group's drop-down with the shared menu surface, anchored below its caption (or the »
/// button), with the shared keyboard handling, Escape and click-outside dismissal.
fn group_menu<R>(ctx: &egui::Context, menu: Menu, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    menu_popup(ctx, menu, false, add)
}

/// The key under which a folded inline control's drop-down records that a popup opened from
/// its contents holds egui's one open popup ([`control_menu`]).
fn held_key(id: egui::Id) -> egui::Id {
    id.with("held")
}

/// Whether the drop-down `id` was shown last pass and is held open by a popup opened from its
/// contents, so the group still reads as open while egui's popup memory names the other popup.
fn held(ctx: &egui::Context, id: egui::Id) -> bool {
    ctx.data(|data| data.get_temp::<bool>(held_key(id))).unwrap_or(false) && ctx.read_response(id).is_some()
}

/// Show a folded inline control's drop-down like [`group_menu`], kept open while a popup opened
/// from its contents (a choice list) is open. egui keeps one open popup per viewport, so opening
/// that list takes the drop-down's place in popup memory; the drop-down is then held open
/// without it and ignores clicks, which belong to the list. When the list closes, the drop-down
/// takes its place back, unless a click outside every popup closed it, which dismisses both.
/// A toggle from the group's caption while held closes it. Returns whether it was drawn.
fn control_menu(ctx: &egui::Context, mut menu: Menu, add: impl FnOnce(&mut Ui)) -> bool {
    let was_held = held(ctx, menu.id) && !egui::Popup::is_id_open(ctx, menu.id);
    if was_held && matches!(menu.command, Some(egui::containers::SetOpenCommand::Toggle)) {
        menu.command = Some(egui::containers::SetOpenCommand::Bool(false));
    }
    let hold = was_held && menu.command.is_none();
    let mut nested = false;
    let shown = menu_popup(ctx, menu, hold, |ui| {
        add(ui);
        nested = !egui::Popup::is_id_open(ui.ctx(), menu.id) && egui::Popup::is_any_open(ui.ctx());
    })
    .is_some();
    let keep = shown && nested;
    ctx.data_mut(|data| data.insert_temp(held_key(menu.id), keep));
    if shown && hold && !nested {
        // The list closed this pass: reopen the drop-down unless a click outside every popup
        // (on a layer below the popups' order, or on none) closed it.
        let outside = ctx
            .input(|input| input.pointer.interact_pos().filter(|_| input.pointer.any_click()))
            .is_some_and(|pos| ctx.layer_id_at(pos).is_none_or(|layer| layer.order < egui::Order::Foreground));
        if !outside {
            egui::Popup::open_id(ctx, menu.id);
        }
    }
    shown
}

/// Build and show a ribbon drop-down. A held (`hold`) drop-down is drawn open without owning egui's
/// popup memory and ignores clicks ([`control_menu`]); otherwise its open state lives in popup
/// memory, applies `menu.command` and closes on a click outside it.
fn menu_popup<R>(ctx: &egui::Context, menu: Menu, hold: bool, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let t = Tokens::get();
    let popup = egui::Popup::new(menu.id, ctx.clone(), menu.anchor, menu.layer)
        .kind(egui::containers::PopupKind::Menu)
        .layout(Layout::top_down_justified(Align::Min))
        .style(egui::containers::menu::menu_style)
        .gap(0.0)
        .frame(crate::menu::frame());
    let popup = if hold {
        popup.close_behavior(egui::PopupCloseBehavior::IgnoreClicks).open(true)
    } else {
        popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).open_memory(menu.command)
    };
    let popup = match menu.widget {
        Some(widget) => popup.anchor_widget(widget),
        None => popup,
    };
    popup
        .show(|ui| {
            ui.set_min_width(t.control_height * 7.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui)
        })
        .map(|response| response.inner)
}

/// Convert an overflowed group's commands into shared menu data, retaining host icons,
/// check states and both menu and command aliases for live input. Disabled ribbons retain
/// disabled rows; returned picks are dispatched only by the caller.
fn overflow_items(entry: &Entry, ids: &[String], enabled: bool) -> Vec<solidcraft_ui_kit::Item> {
    let mut items = Vec::new();
    for (index, tool) in entry.tools.iter().enumerate() {
        if index == entry.buttons && index > 0 {
            items.push(solidcraft_ui_kit::Item::sep());
        }
        let mut item = solidcraft_ui_kit::Item::action(&ids[index], &tool.label, "").key(&tool.shortcut).on(enabled && tool.enabled);
        let icon = tool.icon;
        item.icon = solidcraft_ui_kit::ItemIcon::paint(move |painter, rect, opacity| {
            let mut painter = painter.clone();
            painter.multiply_opacity(opacity);
            super::paint_menu_glyph(&painter, icon, rect.center(), rect.width().min(rect.height()), None);
        });
        item.tip = Some(tool.description.clone());
        item.checked = tool.menu_check.map(|_| tool.active);
        item.radio = matches!(tool.menu_check, Some(CheckKind::Choice));
        item.aliases.push(format!("toolbar:{}:menu:{}", entry.title, tool.key));
        if let Some(name) = entry.target(index) {
            item.aliases.push(name);
        }
        items.push(item);
    }
    items
}

/// List a group's commands as menu rows: its buttons, a separator, then its drop-down-only
/// entries, each with its glyph, shortcut and check state. Each row is published as
/// `toolbar:GROUP:menu:KEY` and its egui id is salted with KEY, the command's key (its label
/// for a button); a row whose command has no button on the row (`shown` is false for it) also
/// carries the command's own name, `toolbar:GROUP:KEY`. Returns the row clicked.
fn menu_rows(ui: &mut Ui, entry: &Entry, shown: &[bool]) -> Option<usize> {
    let mut picked = None;
    for (index, tool) in entry.tools.iter().enumerate() {
        if index == entry.buttons && index > 0 {
            ui.separator();
        }
        let handle = format!("toolbar:{}:menu:{}", entry.title, tool.key);
        let mut item = crate::MenuItem::new(&tool.label).named(&handle).tool_icon(tool.icon).shortcut(&tool.shortcut).enabled(tool.enabled);
        if let Some(kind) = tool.menu_check {
            item = item.with_check(kind, tool.active);
        }
        let response = ui.push_id(&tool.key, |ui| item.show_response(ui)).inner;
        if !shown.get(index).copied().unwrap_or(false)
            && let Some(name) = entry.target(index)
        {
            crate::automation::publish_enabled(ui, &response, name, tool.enabled);
        }
        if response.clicked() {
            picked = Some(index);
        }
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(id: egui::Id, command: Option<egui::containers::SetOpenCommand>) -> Menu {
        Menu { id, anchor: Rect::from_min_size(pos2(10.0, 10.0), vec2(80.0, 20.0)), layer: egui::LayerId::background(), widget: None, command }
    }

    /// A choice list opened inside a folded control's drop-down takes egui's one popup slot.
    /// The drop-down stays drawn while the list is open and takes the slot back once it closes.
    #[test]
    fn folded_control_drop_down_stays_open_while_its_choice_list_is_open() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let host = menu_id("Grid");
        let list = egui::Id::unique("grid_choice_list");
        // 0: open the drop-down and its list; 1: the list stays open; 2: the list closes; 3: after.
        for (frame, command) in [Some(egui::containers::SetOpenCommand::Bool(true)), None, None, None].into_iter().enumerate() {
            let mut shown = false;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                shown = control_menu(ui.ctx(), menu(host, command), |ui| match frame {
                    0 => egui::Popup::open_id(ui.ctx(), list),
                    1 => {
                        let _ = egui::Popup::new(list, ui.ctx().clone(), ui.min_rect(), ui.layer_id()).open_memory(None).show(|ui| ui.label("1 mm"));
                    }
                    2 => egui::Popup::close_id(ui.ctx(), list),
                    _ => {}
                });
            });
            output.textures_delta.clear();
            assert!(shown, "frame {frame}: the drop-down must stay drawn");
        }
        assert!(egui::Popup::is_id_open(&ctx, host), "the drop-down takes the popup slot back when its list closes");
    }

    /// Opening another group's menu over a held drop-down replaces its choice list, so the
    /// drop-down is released and closes instead of staying drawn beside the new menu.
    #[test]
    fn another_group_menu_releases_a_held_folded_control() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let host = menu_id("Grid");
        let other = menu_id("View");
        let list = egui::Id::unique("grid_choice_list");
        // 0: open the drop-down and its list; 1: the list is open and holds the drop-down;
        // 2: the View menu opens in its place; 3: after.
        for (frame, command) in [Some(egui::containers::SetOpenCommand::Bool(true)), None, None, None].into_iter().enumerate() {
            if frame == 2 {
                egui::Popup::open_id(&ctx, other);
                release_holds(&ctx, &[other], &[host]);
            }
            let mut shown = false;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                shown = control_menu(ui.ctx(), menu(host, command), |ui| match frame {
                    0 => egui::Popup::open_id(ui.ctx(), list),
                    1 => {
                        let _ = egui::Popup::new(list, ui.ctx().clone(), ui.min_rect(), ui.layer_id()).open_memory(None).show(|ui| ui.label("1 mm"));
                    }
                    _ => {}
                });
                if frame >= 2 {
                    let _ = egui::Popup::new(other, ui.ctx().clone(), ui.min_rect(), ui.layer_id()).open_memory(None).show(|ui| ui.label("View"));
                }
            });
            output.textures_delta.clear();
            assert_eq!(shown, frame < 2, "frame {frame}: drawn only until another group's menu opens");
        }
        assert!(egui::Popup::is_id_open(&ctx, other), "the other group's menu keeps the popup slot");
    }

    /// A folded inline control's drop-down is a popup outside the ribbon's enabled scope, so a
    /// disabled ribbon closes it instead of handing it to the control.
    #[test]
    fn a_disabled_ribbon_closes_a_folded_control_drop_down() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let tool = RibbonTool { icon: ToolIcon::Fit, label: "Fit", description: "Fit", shortcut: "", enabled: true, active: false, menu_check: None };
        let entries = [
            Entry::group("Navigate", std::slice::from_ref(&tool), &[]),
            Entry { title: "Grid".to_owned(), tools: Vec::new(), buttons: 0, control: Some(400.0) },
        ];
        for enabled in [true, false] {
            egui::Popup::open_id(&ctx, menu_id("Grid"));
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.add_enabled_ui(enabled, |ui| {
                        let rect = Rect::from_min_size(ui.max_rect().min, vec2(160.0, shared::GROUP_HEIGHT));
                        let placed = show(ui, &entries, rect);
                        let folded = placed.get(1).is_some_and(|slot| slot.control.is_none());
                        assert!(folded, "the control does not fit and folds away");
                        assert_eq!(placed.get(1).is_some_and(|slot| slot.menu.is_some()), enabled);
                        assert_eq!(egui::Popup::is_id_open(ui.ctx(), menu_id("Grid")), enabled);
                    });
                });
            });
            output.textures_delta.clear();
        }
    }

    /// The hosted pane toggle can be disabled during a save while the row
    /// remains enabled. Folding must preserve the host's per-control guard.
    #[test]
    fn folded_control_inherits_its_own_disabled_state() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let title = "Hosted pane";
        let entries = [Entry { title: title.to_owned(), tools: Vec::new(), buttons: 0, control: Some(400.0) }];
        for dark in [false, true] {
            crate::theme::apply_theme(&ctx, dark, None);
            let frame = |enabled| {
                let mut observed = None;
                egui::Popup::open_id(&ctx, menu_id(title));
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let rect = Rect::from_min_size(ui.max_rect().min, vec2(160.0, shared::GROUP_HEIGHT));
                        let placed = show(ui, &entries, rect);
                        assert!(placed[0].control.is_none() && placed[0].menu.is_some());
                        dispatch(ui, placed, |ui| {
                            ui.add_enabled_ui(enabled, |ui| {
                                control(ui, title, 400.0, |popup| observed = Some(popup.is_enabled()));
                            });
                        });
                    });
                });
                output.textures_delta.clear();
                observed
            };
            // A new popup first measures its contents in a non-interactive pass.
            frame(true);
            for enabled in [true, false, true] {
                assert_eq!(frame(enabled), Some(enabled));
            }
        }
    }

    /// Shared overflow flyouts retain live targets outside the ribbon clip, keep disabled
    /// commands inert and return a selected command to the correct host group.
    #[test]
    fn overflow_flyouts_preserve_targets_disabled_state_and_dispatch() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let tool = |label, enabled| RibbonTool {
            icon: ToolIcon::Outputs,
            label,
            description: label,
            shortcut: "",
            enabled,
            active: false,
            menu_check: None,
        };
        let entries =
            [Entry::group("First", &[tool("First action", true)], &[]), Entry::group("Second", &[tool("Blocked", false), tool("Run", true)], &[])];
        let frame = |events| {
            let mut picked = None;
            let mut output = ctx.run_ui(
                egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(800., 500.))), events, ..Default::default() },
                |ui| {
                    crate::automation::begin(ui.ctx(), true);
                    egui::CentralPanel::default().show(ui, |ui| {
                        let rect = Rect::from_min_size(ui.max_rect().min, vec2(60., shared::GROUP_HEIGHT));
                        picked = show(ui, &entries, rect)[1].picked;
                    });
                },
            );
            output.textures_delta.clear();
            picked
        };
        let settle = || {
            for _ in 0..3 {
                frame(Vec::new());
            }
        };
        let target = |name: &str| crate::automation::targets(&ctx).into_iter().find(|target| target.name == name).unwrap();
        let click = |at| {
            frame(vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
            ]);
            frame(vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }])
        };
        settle();
        click(target(MORE_TARGET).rect.center());
        settle();
        click(target("toolbar:Second:overflow").rect.center());
        settle();
        let blocked = target("toolbar:Second:menu:Blocked");
        assert!(!blocked.enabled);
        assert_eq!(click(blocked.rect.center()), None);
        settle();
        let run = target("toolbar:Second:Run");
        assert!(run.enabled);
        assert!(run.rect.top() > shared::GROUP_HEIGHT, "the command is in the popup, not on the ribbon");
        assert_eq!(click(run.rect.center()), Some(1));
    }

    /// A drop-down-only entry keeps its caller-supplied key, not its display label, as its
    /// identity: its command is named `toolbar:GROUP:KEY` and its drop-down row
    /// `toolbar:GROUP:menu:KEY`, so entries sharing a label with a button or with each other stay
    /// distinct on a wide row and when the group is folded.
    #[test]
    fn keyed_menu_entries_keep_their_keys_when_folded() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let tool = |label, description| RibbonTool {
            icon: ToolIcon::Outputs,
            label,
            description,
            shortcut: "",
            enabled: true,
            active: false,
            menu_check: None,
        };
        let setup = tool("Output Setup", "Configure fabrication outputs");
        let recipe = tool("Output Setup", "Generate output recipe Output Setup");
        let entries = [Entry::group("Fabrication", &[setup], &[("recipe:first", recipe), ("recipe:second", recipe)])];
        for width in [600.0, 40.0] {
            let mut output = ctx.run_ui(
                egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 400.0))), ..Default::default() },
                |ui| {
                    crate::automation::begin(ui.ctx(), true);
                    egui::CentralPanel::default().show(ui, |ui| {
                        let rect = Rect::from_min_size(ui.max_rect().min, vec2(width, shared::GROUP_HEIGHT));
                        let _ = show(ui, &entries, rect);
                    });
                },
            );
            output.textures_delta.clear();
            let targets = crate::automation::targets(&ctx);
            let folded = crate::automation::folded(&ctx, &targets);
            let named = |name: &str| targets.iter().filter(|t| t.name == name).count() + folded.iter().filter(|f| f.name == name).count();
            // Menu-only entries are reached as folded commands named by their keys at every width;
            // their drop-down rows are covered by `named_menu_items_publish_distinct_handles_for_duplicate_labels`.
            for key in ["recipe:first", "recipe:second"] {
                let command = format!("toolbar:Fabrication:{key}");
                assert_eq!(named(&command), 1, "width {width}: {command} named once: {targets:?} {folded:?}");
            }
            assert_eq!(named("toolbar:Fabrication:Output Setup"), 1, "width {width}: only the button carries its label: {targets:?} {folded:?}");
        }
    }
}
