//! Library workspace adapters over the pinned Craft tree, table and panel primitives.
mod browser;
mod column;
use crate::{Tokens, controls};
pub use browser::Browser;
pub use column::ColumnWidth;
pub(crate) use column::Sash;
use egui::{Align, Layout, Rect, RichText, Ui, UiBuilder, pos2, vec2};
use solidcraft_ui_kit as kit;

/// Independently scrolling regions share their host's theme and bounded pane rectangle.
#[derive(Clone, Copy)]
pub enum Region {
    Browser,
    Items,
    Preview,
}

/// Tree actions change only host-owned navigation, never model or source state.
#[derive(Clone, Copy)]
pub enum TreeAction {
    ExpandAll,
    CollapseAll,
}

/// Keep three useful columns on wide hosts and expose the same regions through shared choices
/// on compact hosts. Every region clips and scrolls independently of the ribbon and pane header.
pub fn workspace(
    ui: &mut Ui,
    compact: &mut usize,
    preview: &mut crate::workspace::panels::Panel,
    collapsed: &mut bool,
    browser: &mut Browser,
    preview_width: &mut ColumnWidth,
    mut draw: impl FnMut(&mut Ui, Region),
) -> Option<TreeAction> {
    let mut action = None;
    let t = Tokens::get();
    // Compact columns meet the window edge and each other; Floating keeps PCBcraft's card insets.
    let joined = crate::workspace::PanelStyle::compact(ui.ctx());
    let mut area = ui.available_rect_before_wrap().shrink(if joined { 0.0 } else { t.space_8 });
    if area.width() < 1050.0 {
        browser.cancel_resize();
        preview_width.cancel_resize();
        kit::segmented(ui, compact, &["Browser", "Items", "Preview"], kit::Segments { small: true, ..Default::default() });
        area.min.y = ui.cursor().min.y + t.space_8;
        let region = [Region::Browser, Region::Items, Region::Preview][(*compact).min(2)];
        if !matches!(region, Region::Preview) {
            preview.cancel_drag();
        }
        if matches!(region, Region::Preview) {
            let (_, toggle) =
                preview.show_in_slot(ui, ui.scope_id().with("library_preview"), "Preview", area, area, *collapsed, |ui| draw(ui, region));
            *collapsed ^= toggle;
        } else {
            action = card(ui, area, region, if matches!(region, Region::Browser) { Some(&mut browser.collapsed) } else { None }, false, &mut draw);
        }
    } else {
        let gap = if joined { 0.0 } else { t.space_12 };
        let default_right = (area.width() * 0.29).clamp(300.0, 440.0);
        let floating = preview.position() == crate::workspace::panels::Position::Floating;
        let left = browser.resize(ui, area, gap, area.width() - if floating { 0.0 } else { 240.0 + gap } - gap - 360.0);
        let max_preview = (area.width() - left - gap * 2.0 - 360.0).max(240.0);
        let mut right = preview_width.width(default_right).clamp(240.0, max_preview);
        let browser_rect = Rect::from_min_max(area.min, pos2(area.left() + left, area.bottom()));
        let on_left = preview.position() == crate::workspace::panels::Position::Left;
        if floating {
            preview_width.cancel_resize();
        } else {
            let x = if on_left { browser_rect.right() + gap + right + gap / 2.0 } else { area.right() - right - gap / 2.0 };
            let bounds = Rect::from_min_max(pos2(x - t.space_6 / 2.0, area.top()), pos2(x + t.space_6 / 2.0, area.bottom()));
            right = preview_width.resize(
                ui,
                ui.make_persistent_id("library_preview_width"),
                default_right,
                column::Sash { bounds, name: "Resize Preview column width", min: 240.0, max: max_preview, leading: !on_left },
            );
        }
        let preview_rect = if on_left {
            Rect::from_min_max(pos2(browser_rect.right() + gap, area.top()), pos2(browser_rect.right() + gap + right, area.bottom()))
        } else {
            Rect::from_min_max(pos2(area.right() - right, area.top()), area.max)
        };
        let items = Rect::from_min_max(
            pos2(if on_left && !floating { preview_rect.right() + gap } else { browser_rect.right() + gap }, area.top()),
            pos2(if !on_left && !floating { preview_rect.left() - gap } else { area.right() }, area.bottom()),
        );
        for (rect, region) in [(browser_rect, Region::Browser), (items, Region::Items)] {
            let collapsed = if matches!(region, Region::Browser) { Some(&mut browser.collapsed) } else { None };
            action = card(ui, rect, region, collapsed, matches!(region, Region::Browser), &mut draw).or(action);
        }
        let (_, toggle) = preview.show_in_slot(
            ui,
            ui.scope_id().with("library_preview"),
            "Preview",
            area,
            preview_rect.shrink(if joined { 0.0 } else { 1.0 }),
            *collapsed,
            |ui| draw(ui, Region::Preview),
        );
        *collapsed ^= toggle;
    }
    ui.advance_cursor_after_rect(area);
    action
}

/// A card uses the same toolkit surface and font roles as the existing Browser and Properties.
/// Compact cards use the shared compact frame; `divider` draws one line at the card's right edge
/// where another column joins it (the Browser beside Items). Preview draws its own divider.
fn card(
    ui: &mut Ui,
    rect: Rect,
    region: Region,
    mut collapsed: Option<&mut bool>,
    divider: bool,
    draw: &mut impl FnMut(&mut Ui, Region),
) -> Option<TreeAction> {
    let mut action = None;
    let id = match region {
        Region::Browser => "library_browser",
        Region::Items => "library_items",
        Region::Preview => "library_preview",
    };
    let compact = crate::workspace::PanelStyle::compact(ui.ctx());
    let rect = rect.shrink(if compact { 0.0 } else { 1.0 });
    let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect).layout(Layout::top_down(Align::Min)));
    child.set_clip_rect(ui.clip_rect().intersect(rect));
    let frame = if compact {
        crate::workspace::panel_frame(ui.ctx(), false)
    } else {
        kit::panel_host_frame(ui.ctx(), true).inner_margin(Tokens::get().space_12)
    };
    let margin = frame.total_margin().sum();
    let shown = frame.show(&mut child, |ui| {
        let height = if collapsed.as_deref().copied().unwrap_or(false) { Tokens::get().control_height } else { rect.height() - margin.y };
        ui.set_min_size(vec2((rect.width() - margin.x).max(0.0), height.max(0.0)));
        ui.set_max_size(ui.min_size());
        if let Some(collapsed) = collapsed.as_deref_mut() {
            ui.horizontal(|ui| {
                heading(ui, "Browser");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let t = Tokens::get();
                    let (_, rect) = ui.allocate_space(vec2(t.space_24, t.space_24));
                    if kit::panel_disclosure_button_at(ui, rect, !*collapsed, if *collapsed { "Expand Browser" } else { "Collapse Browser" })
                        .clicked()
                    {
                        *collapsed = !*collapsed;
                    }
                    let (_, divider) = ui.allocate_space(vec2(t.space_2, t.space_24));
                    kit::navigation_separator(ui, divider);
                    let (_, rect) = ui.allocate_space(vec2(t.space_24, t.space_24));
                    let more = kit::quiet_icon_button_at(ui, rect, "dots", "Browser tree actions");
                    // The quiet icon button changes its ink on focus but paints no outline.
                    if more.enabled() && more.has_focus() {
                        kit::app_bar::paint_focus(ui.painter(), more.rect, solidcraft_theme::Tokens::get().control_radius);
                    }
                    egui::Popup::menu(&more).frame(crate::menu::frame()).show(|ui| {
                        for (label, choice) in [("Expand all branches", TreeAction::ExpandAll), ("Collapse all branches", TreeAction::CollapseAll)] {
                            if crate::MenuItem::new(label).show(ui) {
                                action = Some(choice);
                                ui.close();
                            }
                        }
                    });
                });
            });
        } else if matches!(region, Region::Preview) {
            heading(ui, "Preview");
        }
        if !collapsed.as_deref().copied().unwrap_or(false) {
            ui.add_space(Tokens::get().space_8);
            draw(ui, region);
        }
    });
    if compact && divider {
        let divider = crate::workspace::Dividers { right: true, ..Default::default() };
        crate::workspace::paint_dividers(child.painter(), shown.response.rect, divider);
    }
    action
}

/// Host-owned Browser metadata, with a qualified icon and an optional accessible path.
pub struct Node<'a> {
    pub label: &'a str,
    pub depth: usize,
    pub fold: Option<bool>,
    pub selected: bool,
    pub count: &'a str,
    pub readonly: bool,
    pub problem: Option<&'a str>,
    pub icon: crate::workspace::ToolIcon,
    pub accessible: &'a str,
    /// Named live target for the row, published through the shared automation registry.
    pub target: Option<&'a str>,
}

/// Reuse the pinned tree's fold/count/status slots; electronics glyphs occupy its reserved icon slot.
/// A row with a `target` publishes it as a named live target while the row is visible, and a
/// foldable one also publishes `<target>:fold` over its fold arrow.
pub fn tree(ui: &mut Ui, id: egui::Id, node: Node<'_>) -> (bool, bool) {
    let Node { label, depth, fold, selected, count, readonly, problem, icon, accessible, target: handle } = node;
    let response = kit::tree_row(
        ui,
        id,
        &kit::Row {
            depth,
            label,
            name: true,
            fold,
            selected,
            count,
            compact: true,
            icon: crate::ribbon_icons::HOST_PAINTED,
            badges: if readonly { &["lock"] } else { &[] },
            status: problem.map(|_| kit::Status::Warning),
            tip: problem,
            ..Default::default()
        },
    );
    if let Some(rect) = response.rect {
        let t = Tokens::get();
        crate::workspace::paint_icon(
            ui.painter(),
            icon,
            pos2(rect.left() + t.space_8 + depth as f32 * solidcraft_theme::Tokens::get().space_14 + t.space_16 + t.space_8, rect.center().y),
            t.space_16,
            t,
            true,
        );
    }
    if let Some(target) = response.resp.as_ref() {
        target.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, accessible));
        if let Some(handle) = handle {
            crate::automation::publish(ui, target, handle);
            if let (Some(_), Some(at), Some(rect)) = (fold, response.fold_at, response.rect) {
                let arrow = egui::Rect::from_center_size(at, egui::vec2(Tokens::get().space_16, rect.height()));
                crate::automation::region(ui, format!("{handle}:fold"), arrow, true);
            }
        }
    }
    let mut folded = response.fold;
    if let Some(target) = response.resp.as_ref()
        && let Some(open) = fold
    {
        ui.ctx().accesskit_node_builder(target.id, |node| node.set_expanded(open));
        if target.has_focus() {
            folded |= ui.input(|i| if open { i.key_pressed(egui::Key::ArrowLeft) } else { i.key_pressed(egui::Key::ArrowRight) });
        }
    }
    (response.clicked, folded)
}

/// A presentation-only table entry keeps stable identity separate from displayed cells.
pub struct TableEntry {
    pub key: String,
    pub cells: Vec<String>,
    pub selected: bool,
    pub branch: Option<bool>,
    pub nested: bool,
}
/// Branch expansion and row selection are separate actions, as in the Browser tree.
pub enum ItemAction {
    Select(usize),
    Toggle(usize),
    /// The display index of a row and the index into that row's menu of the picked action,
    /// from [`table_with_menus`].
    Menu(usize, usize),
}

/// Read-only tables use the kit's selectable rows, clipping, cell widths and accessibility.
pub fn table(ui: &mut Ui, headers: &[&str], rows: &[TableEntry], select: impl FnMut(ItemAction)) {
    table_with_reveal(ui, headers, rows, false, &[], select);
}

/// Reuse the selectable table while revealing a keyboard-selected row within its scroll area.
/// The empty-state note fits within the header, which can still scroll in a narrow pane.
/// Callers bound the result set, optionally supply names in row order, and own selection policy.
/// Returns whether any table row or branch disclosure button currently has keyboard focus.
pub fn table_with_reveal(
    ui: &mut Ui,
    headers: &[&str],
    rows: &[TableEntry],
    reveal: bool,
    handles: &[String],
    select: impl FnMut(ItemAction),
) -> bool {
    item_table(ui, headers, rows, reveal, handles, &[], select)
}

/// The selectable table with a row context menu: a secondary click on display row `i` opens
/// `menus[i]` at the pointer (a row past the end, or with an empty menu, has none), and a pick
/// reports [`ItemAction::Menu`]. Each item is the live MCP target `library_items:{row key}:menu:{key}`.
pub fn table_with_menus(ui: &mut Ui, headers: &[&str], rows: &[TableEntry], menus: &[&[RowMenuItem<'_>]], select: impl FnMut(ItemAction)) {
    item_table(ui, headers, rows, false, &[], menus, select);
}

/// Draw the selectable table shared by [`table_with_reveal`] and [`table_with_menus`].
/// Dragging a header divider sets that column's width and double-clicking it restores the
/// automatic width. Widths persist across sessions per set of `headers`, and each divider is the
/// live MCP target `dialog:column_divider:library_items:{index}`.
/// Returns whether any table row or branch disclosure button currently has keyboard focus.
fn item_table(
    ui: &mut Ui,
    headers: &[&str],
    rows: &[TableEntry],
    reveal: bool,
    handles: &[String],
    menus: &[&[RowMenuItem<'_>]],
    mut select: impl FnMut(ItemAction),
) -> bool {
    ui.spacing_mut().scroll.floating = false;
    ui.spacing_mut().scroll.bar_width = Tokens::get().space_6;
    // This function draws the Parts Library item lists and the net choice, pin, statistics,
    // fabrication check and remap tables. Keying the persisted widths by the column set keeps
    // each kind of table's widths apart, while copies of one table share them.
    let widths = egui::Id::unique(("library_items_columns", headers));
    let dragged: Vec<Option<f32>> = ui.data_mut(|data| data.get_persisted(widths).unwrap_or_default());
    let columns: Vec<_> = headers
        .iter()
        .enumerate()
        .map(|(i, label)| {
            kit::Column::new(label, if i == 0 { 2.0 } else { 1.0 })
                .flex()
                .min_content_width(if i == 0 { 160.0 } else { 95.0 })
                .manual_width(dragged.get(i).copied().flatten())
        })
        .collect();
    let mut focused = false;
    egui::ScrollArea::vertical().id_salt("library_table_vertical").auto_shrink([false, false]).show(ui, |ui| {
        kit::table_custom(ui, "library_items", &columns, "No matching items", |ui, table| {
            crate::automation::resizable_headers(ui, table, "library_items", widths);
            if rows.is_empty() {
                // The kit's empty note fills the remaining width. Keep it within the snapped header width.
                ui.set_max_width(ui.min_size().x);
            }
            for (index, entry) in rows.iter().enumerate() {
                let mut fold = false;
                let handle = handles.get(index);
                let key = handle.map_or(entry.key.as_str(), String::as_str);
                let response = table.row_visible(ui, key, entry.selected, entry.selected && reveal, |row| {
                    for (column, cell) in entry.cells.iter().enumerate() {
                        row.cell(|ui| {
                            crate::theme::selected_row_text(ui, entry.selected);
                            if column == 0 {
                                if entry.nested {
                                    ui.add_space(Tokens::get().space_24);
                                }
                                if let Some(open) = entry.branch {
                                    let (_, rect) = ui.allocate_space(vec2(Tokens::get().space_16, Tokens::get().control_height));
                                    let disclosure = kit::panel_disclosure_button_at(
                                        ui,
                                        rect,
                                        open,
                                        &format!("{} {}", if open { "Collapse" } else { "Expand" }, cell),
                                    );
                                    focused |= disclosure.has_focus();
                                    fold = disclosure.clicked();
                                }
                            }
                            ui.add(
                                egui::Label::new(if entry.selected && column == 0 { RichText::new(cell).strong() } else { RichText::new(cell) })
                                    .selectable(false)
                                    .truncate()
                                    .show_tooltip_when_elided(false),
                            )
                            .on_hover_text(cell);
                        });
                    }
                });
                focused |= response.has_focus();
                if let Some(handle) = handle {
                    crate::automation::publish(ui, &response, handle);
                    if ui.is_rect_visible(response.rect) {
                        response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), entry.selected, &entry.key));
                    }
                }
                if entry.selected && reveal {
                    table.reveal_row(response.rect);
                }
                if response.clicked() {
                    select(ItemAction::Select(index));
                }
                if fold {
                    select(ItemAction::Toggle(index));
                }
                if let Some(action) = menus.get(index).and_then(|menu| row_context_menu(ui, &response, "library_items", key, menu)) {
                    select(ItemAction::Menu(index, action));
                }
            }
        });
    });
    focused
}

/// The display order of a sortable table: one sorted column, or the listed order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColumnSort(Option<(usize, kit::Sort)>);

impl ColumnSort {
    /// Order display items by the sorted column's text in natural order. The sort is stable,
    /// so equal cells, and every item of an unsorted table, keep the listed order.
    pub fn apply<T>(self, items: &mut [T], cell: impl Fn(&T, usize) -> &str) {
        if let Some((column, sort)) = self.0 {
            sort.apply(items, |item| cell(item, column));
        }
    }

    /// Sort by `column`, A to Z when `ascending`, otherwise Z to A, as a header click would.
    pub fn by(column: usize, ascending: bool) -> Self {
        Self(Some((column, if ascending { kit::Sort::Ascending } else { kit::Sort::Descending })))
    }

    /// The sorted column, or `None` while the table shows the listed order.
    pub fn column(self) -> Option<usize> {
        self.0.map(|(column, _)| column)
    }
}

/// A read-only table whose headers sort the display. A header click steps that column through
/// A to Z, Z to A and the listed order, and resets the other columns; the host orders its rows
/// with [`ColumnSort::apply`] and owns their identity and selection. Off-screen rows keep their
/// space without building cells. Returns the display index of a clicked row.
pub fn sortable_table(
    ui: &mut Ui,
    id: &str,
    headers: &[&str],
    sort: &mut ColumnSort,
    rows: &[TableEntry],
    empty: &str,
    height: f32,
) -> Option<usize> {
    let columns: Vec<_> = headers.iter().map(|header| (*header, 1.)).collect();
    weighted_sortable_table(ui, id, &columns, sort, rows, empty, height)
}

/// [`sortable_table`] with a share of the width beside each heading, for a table with one column
/// of longer text.
pub fn weighted_sortable_table(
    ui: &mut Ui,
    id: &str,
    headers: &[(&str, f32)],
    sort: &mut ColumnSort,
    rows: &[TableEntry],
    empty: &str,
    height: f32,
) -> Option<usize> {
    sortable_table_with_cells(ui, id, headers, sort, rows, (empty, height, None), |_, _, _| false)
}

/// Like [`weighted_sortable_table`], but let the host draw an interactive cell at a display
/// row and column. Return false to keep the ordinary label and row click behavior.
/// The active display row still draws off screen so its editor retains widget focus.
pub fn sortable_table_with_cells(
    ui: &mut Ui,
    id: &str,
    headers: &[(&str, f32)],
    sort: &mut ColumnSort,
    rows: &[TableEntry],
    (empty, height, active_row): (&str, f32, Option<usize>),
    mut draw: impl FnMut(&mut Ui, usize, usize) -> bool,
) -> Option<usize> {
    // Each column keeps room for its heading and sort chevron, so a wide table fits by eliding
    // cells instead of pushing its last columns past the frame.
    let t = solidcraft_theme::Tokens::get();
    let font = kit::type_face::semibold(t.font_small);
    let columns: Vec<_> = headers
        .iter()
        .map(|(label, weight)| {
            let heading = ui.painter().layout_no_wrap((*label).to_owned(), font.clone(), t.form_dim).size().x.ceil();
            kit::Column::new(label, *weight).flex().min_content_width(heading + t.space_4 + t.space_14)
        })
        .collect();
    let labels: Vec<_> = headers.iter().map(|(label, _)| *label).collect();
    let mut clicked = None;
    egui::ScrollArea::vertical().id_salt((id, "vertical")).max_height(height).auto_shrink([false, true]).show(ui, |ui| {
        kit::table_custom(ui, id, &columns, empty, |ui, table| {
            sort_headings(ui, table, &labels, &[], sort, |_, _| {});
            for (index, entry) in rows.iter().enumerate() {
                if sortable_row(ui, table, entry, active_row == Some(index), |ui, column| draw(ui, index, column)) {
                    clicked = Some(index);
                }
            }
        });
    });
    clicked
}

/// The width a sortable heading keeps for `label` and its sort chevron, in points.
fn heading_width(ui: &Ui, label: &str) -> f32 {
    let t = solidcraft_theme::Tokens::get();
    ui.painter().layout_no_wrap(label.to_owned(), kit::type_face::semibold(t.font_small), t.form_dim).size().x.ceil() + t.space_4 + t.space_14
}

/// The width of the state badge reading `text` beside a heading, in points, as the shared
/// toolkit sizes it.
fn badge_width(ui: &Ui, text: &str) -> f32 {
    let t = solidcraft_theme::Tokens::get();
    ui.painter().layout_no_wrap(text.to_owned(), kit::type_face::semibold(t.font_small), t.form_dim).size().x + t.space_16
}

/// Draw a sorting heading with a state badge after it, and return whether the heading was
/// clicked. The heading keeps the room of its own text and chevron at the left of the cell and
/// stays the column's name; the badge is a separate label reading `state`, so a column whose
/// name ends like a state never reads as one that has it.
fn marked_heading(ui: &mut Ui, label: &str, state: &str, order: &mut kit::Sort) -> bool {
    let t = solidcraft_theme::Tokens::get();
    let cell = ui.max_rect();
    let name_right = (cell.left() + heading_width(ui, label)).min(cell.right() - badge_width(ui, state) - t.space_4).max(cell.left());
    let name = cell.with_max_x(name_right);
    let clicked = ui.scope_builder(egui::UiBuilder::new().max_rect(name), |ui| kit::sort_header(ui, label, order).clicked()).inner;
    let beside = egui::Rect::from_min_max(egui::pos2(name_right + t.space_4, cell.top()), cell.max);
    let mut badge = ui.new_child(egui::UiBuilder::new().max_rect(beside).layout(egui::Layout::left_to_right(egui::Align::Center)));
    kit::settings_state_badge(&mut badge, state, kit::SettingsBadgeTone::Accent);
    clicked
}

/// Draw a sortable table's headings. A click steps that column through A to Z, Z to A and the
/// listed order, and resets the other columns. A column listed in `marks` gets that text as a
/// state badge after its heading (see [`marked_heading`]). `seen` gets each heading's `Ui`,
/// whose `max_rect` is the heading's cell, and its column.
fn sort_headings(
    ui: &mut Ui,
    table: &kit::Table<'_>,
    labels: &[&str],
    marks: &[(usize, &str)],
    sort: &mut ColumnSort,
    mut seen: impl FnMut(&Ui, usize),
) {
    table.headers(ui, |ui, column| {
        let mut order = match sort.0 {
            Some((sorted, order)) if sorted == column => order,
            _ => kit::Sort::Listed,
        };
        if let Some(label) = labels.get(column) {
            let clicked = match marks.iter().find(|(marked, _)| *marked == column) {
                Some((_, state)) => marked_heading(ui, label, state, &mut order),
                None => kit::sort_header(ui, label, &mut order).clicked(),
            };
            if clicked {
                *sort = ColumnSort((order != kit::Sort::Listed).then_some((column, order)));
            }
        }
        seen(ui, column);
        true
    });
}

/// Draw one row of a sortable table: a truncated label per cell with its full text on hover,
/// unless `draw` returns true after drawing that column's cell itself. A branch row shows its
/// disclosure button in the first cell and a nested row is indented. An off-screen row keeps
/// its space without building cells unless `force` is set. Returns whether the row or its
/// disclosure button was clicked.
fn sortable_row(ui: &mut Ui, table: &mut kit::Table<'_>, entry: &TableEntry, force: bool, mut draw: impl FnMut(&mut Ui, usize) -> bool) -> bool {
    let t = solidcraft_theme::Tokens::get();
    let mut fold = false;
    let response = table.row_visible(ui, &entry.key, entry.selected, force, |row| {
        for (column, cell) in entry.cells.iter().enumerate() {
            row.cell(|ui| {
                crate::theme::selected_row_text(ui, entry.selected);
                if column == 0 {
                    if entry.nested {
                        ui.add_space(t.space_16);
                    }
                    if let Some(open) = entry.branch {
                        let (_, rect) = ui.allocate_space(vec2(t.space_16, t.control_height));
                        fold = kit::panel_disclosure_button_at(ui, rect, open, &format!("{} {}", if open { "Collapse" } else { "Expand" }, cell))
                            .clicked();
                    }
                }
                if draw(ui, column) {
                    return;
                }
                let text = if entry.branch.is_some() { RichText::new(cell).strong() } else { RichText::new(cell) };
                ui.add(egui::Label::new(text).selectable(false).truncate().show_tooltip_when_elided(false)).on_hover_text(cell);
            });
        }
    });
    response.clicked() || fold
}

/// What a [`pinned_sortable_table`] keeps in view, and its size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pinned<'a> {
    /// How many leading columns stay at the left edge while the others scroll sideways. The
    /// shared table stops holding them while they would cover more than half of its width.
    pub columns: usize,
    /// A column to scroll into view beside the held ones. Set it for the frame that asks; a
    /// column that is already in view does not move.
    pub reveal: Option<usize>,
    /// Height of the whole table in points, its frame and headings included.
    pub height: f32,
    /// State badges, each a column and its text. A badge is drawn after that column's heading
    /// as a separate label, never as part of the heading's name, and the column keeps room
    /// for it.
    pub marks: &'a [(usize, &'a str)],
}

/// A [`sortable_table`] for a matrix with more columns and rows than its frame shows. The table
/// is `pinned.height` tall whatever its rows need, also with no rows, so a host can give it the
/// room a resized dialog has left. The headings stay above the rows while those scroll down, the
/// first `pinned.columns` columns stay at the left edge while the others scroll sideways, and
/// `pinned.reveal` brings one column into view. Each heading comes with the least width its
/// column keeps, in points; a column is never narrower than its heading and its
/// `pinned.marks` badge. Returns the display index of a clicked row.
///
/// The shared table scrolls sideways itself and holds frozen columns, but it draws headings and
/// rows in one list, so a scroll area around it would take the headings away with the rows. Here
/// the rows scroll down inside the table instead, in a frame as wide as the visible columns, so
/// their scrollbar stays in view however far the table is scrolled sideways.
pub fn pinned_sortable_table(
    ui: &mut Ui,
    id: &str,
    headers: &[(&str, f32)],
    sort: &mut ColumnSort,
    rows: &[TableEntry],
    empty: &str,
    pinned: Pinned<'_>,
) -> Option<usize> {
    let t = solidcraft_theme::Tokens::get();
    let columns: Vec<_> = headers
        .iter()
        .enumerate()
        .map(|(index, (label, least))| {
            let badge = pinned.marks.iter().find(|(marked, _)| *marked == index).map_or(0., |(_, state)| badge_width(ui, state) + t.space_4);
            let column = kit::Column::new(label, 1.).flex().min_content_width((heading_width(ui, label) + badge).max(*least));
            if index < pinned.columns { column.frozen() } else { column }
        })
        .collect();
    let labels: Vec<_> = headers.iter().map(|(label, _)| *label).collect();
    // What the frame, the headings and a sideways scrollbar took of the height in the last pass.
    let around_id = ui.make_persistent_id((id, "pinned_table_around_rows"));
    let around = ui.data(|data| data.get_temp::<f32>(around_id)).unwrap_or(t.control_height + 2. * t.space_12);
    let rows_height = (pinned.height - around).max(t.control_height);
    let top = ui.cursor().top();
    let mut clicked = None;
    kit::table_custom(ui, id, &columns, empty, |ui, table| {
        let mut held = egui::Rangef::NOTHING;
        sort_headings(ui, table, &labels, pinned.marks, sort, |ui, column| {
            let cell = ui.max_rect();
            if column < pinned.columns {
                held = egui::Rangef::new(held.min.min(cell.left()), held.max.max(cell.right()));
            } else if pinned.reveal == Some(column) {
                // The held columns cover the left of the view: ask for room beside them too.
                let cover = if held.span() > 0. { held.span() + t.space_8 } else { 0. };
                ui.scroll_to_rect(cell.with_min_x(cell.left() - cover), None);
            }
        });
        if rows.is_empty() {
            return;
        }
        // The visible columns, in screen points: this `Ui` is the content of the shared table's
        // sideways scroll area, which clips to its viewport.
        let view_left = ui.clip_rect().left();
        let view_width = (ui.min_rect().width() - table.overflow()).max(0.);
        let content_left = ui.cursor().left();
        // Never past the table's own right edge: a frame beyond it would widen the scrolled
        // content and so keep a stale sideways offset once the table has room for every column.
        let right = (view_left + view_width).min(content_left + ui.min_rect().width());
        let frame = egui::Rect::from_min_max(egui::pos2(view_left, ui.cursor().top()), egui::pos2(right, ui.cursor().top() + rows_height));
        ui.scope_builder(egui::UiBuilder::new().max_rect(frame), |ui| {
            egui::ScrollArea::vertical().id_salt((id, "pinned_rows")).max_height(rows_height).auto_shrink([false, false]).show(ui, |ui| {
                crate::workspace::describe_scroll_viewport(ui);
                // Rows are laid out from the table's own left edge, as the headings are, so the
                // shared table places frozen and scrolled cells the same way in both.
                let origin = egui::Rect::from_min_size(egui::pos2(content_left, ui.cursor().top()), vec2(view_width, 0.));
                let mut content = ui.new_child(egui::UiBuilder::new().max_rect(origin));
                content.spacing_mut().item_spacing.y = 0.;
                for (index, entry) in rows.iter().enumerate() {
                    if sortable_row(&mut content, table, entry, false, |_, _| false) {
                        clicked = Some(index);
                    }
                }
                ui.allocate_space(vec2(ui.available_width(), content.min_rect().height()));
            });
        });
    });
    let drawn = ui.cursor().top() - top - ui.spacing().item_spacing.y;
    if rows.is_empty() {
        // The shared table draws only its headings and the empty note: keep the rest of the
        // height, so what the host draws under the table stays where it is with rows.
        let rest = pinned.height - drawn - ui.spacing().item_spacing.y;
        if rest > 0. {
            ui.allocate_space(vec2(0., rest));
        }
    }
    if !rows.is_empty() && (drawn - rows_height - around).abs() >= 0.5 {
        ui.data_mut(|data| data.insert_temp(around_id, drawn - rows_height));
        ui.ctx().request_repaint();
    }
    clicked
}

/// The fixed layout of an [`edit_table`].
pub struct EditTable<'a> {
    /// Stable widget ID of the table and its scroll area.
    pub id: &'a str,
    /// Each column's heading and minimum width.
    pub headers: &'a [(&'a str, f32)],
    /// Maximum height of the scrolling rows.
    pub height: f32,
    /// Label of the add row under the last row.
    pub add_label: &'a str,
    /// Prefix of the live MCP targets: `{handle}:add` and `{handle}:{row key}:delete`.
    pub handle: &'a str,
    /// Actions of the row context menu that a secondary click anywhere on a row opens, in
    /// order. An empty list gives the rows no menu.
    pub row_menu: &'a [RowMenuItem<'a>],
    /// Display index of the row holding the host's cell editor. It is built even when scrolled
    /// off screen, so the editor keeps its keyboard focus.
    pub edited: Option<usize>,
    /// Scroll the [`Self::edited`] row into view this frame, as when its editor opens.
    pub reveal: bool,
    /// Use the kit's compact rows for long lists: `control_height` instead of the regular
    /// table row, with the kit's tighter cell padding, delete control and add row.
    pub compact: bool,
}

/// One action in an [`edit_table`]'s row context menu, drawn as a shared [`crate::MenuItem`].
#[derive(Clone, Copy, Debug)]
pub struct RowMenuItem<'a> {
    /// Stable action name; the row's item is the live MCP target `{handle}:{row key}:menu:{key}`.
    pub key: &'a str,
    /// Menu label.
    pub label: &'a str,
    /// Shortcut shown in the menu's shortcut column; the host handles the keys.
    pub shortcut: &'a str,
    /// Draw a divider above this item.
    pub separated: bool,
    /// Whether the item can be picked; a disabled item is shown dimmed and does nothing.
    pub enabled: bool,
    /// Mark an item that removes work, such as Delete pin, with the shared menu's danger ink.
    pub danger: bool,
}

/// What an [`edit_table`] reports after a frame.
#[derive(Debug, Default)]
pub struct EditTableOutput {
    /// A heading click changed the sort; the host reorders its rows now.
    pub sorted: bool,
    /// The add row was clicked.
    pub added: bool,
    /// The display index of a row whose delete control was clicked.
    pub deleted: Option<usize>,
    /// The display index of a row and the index into [`EditTable::row_menu`] of the context
    /// menu action picked on it.
    pub row_action: Option<(usize, usize)>,
}

/// An editable table with the look of the library item tables: the kit's table with plain
/// cells, sortable headings and row hover, plus a delete control per row and an add row.
/// `cell` draws each cell of display row `row` and column `col`; the host shows a value and
/// swaps in an editor such as [`cell_field`] for the cell being edited. Off-screen rows keep
/// their space without building cells. With [`EditTable::row_menu`] actions, a secondary click
/// anywhere on a row, its cells included, opens them in the shared menu surface at the pointer.
pub fn edit_table(
    ui: &mut Ui,
    layout: EditTable<'_>,
    sort: &mut ColumnSort,
    rows: &[String],
    mut cell: impl FnMut(&mut Ui, usize, usize),
) -> EditTableOutput {
    let EditTable { id, headers, height, add_label, handle, row_menu, edited, reveal, compact } = layout;
    let mut columns: Vec<_> = headers.iter().map(|(label, min)| kit::Column::new(label, *min).flex().min_content_width(*min)).collect();
    columns.push(kit::Column::new("", Tokens::get().control_height).min_content_width(Tokens::get().control_height).icon_only());
    let mut output = EditTableOutput::default();
    egui::ScrollArea::vertical().id_salt((id, "vertical")).max_height(height).auto_shrink([false, true]).show(ui, |ui| {
        kit::table_custom(ui, id, &columns, "", |ui, table| {
            if compact {
                table.compact();
            }
            table.headers(ui, |ui, column| {
                let Some((label, _)) = headers.get(column) else { return false };
                let mut order = match sort.0 {
                    Some((current, order)) if current == column => order,
                    _ => kit::Sort::Listed,
                };
                if kit::sort_header(ui, label, &mut order).clicked() {
                    *sort = ColumnSort((order != kit::Sort::Listed).then_some((column, order)));
                    output.sorted = true;
                }
                true
            });
            for (index, key) in rows.iter().enumerate() {
                let force = edited == Some(index);
                let response = table.row_visible(ui, key, false, force, |row| {
                    for column in 0..headers.len() {
                        row.cell(|ui| cell(ui, index, column));
                    }
                    row.cell(|ui| {
                        let response = kit::bin_button(ui, "Delete row");
                        crate::automation::publish(ui, &response, format!("{handle}:{key}:delete"));
                        if response.clicked() {
                            output.deleted = Some(index);
                        }
                    });
                });
                if force && reveal {
                    table.reveal_row(response.rect);
                }
                if let Some(action) = row_context_menu(ui, &response, handle, key, row_menu) {
                    output.row_action = Some((index, action));
                }
            }
            let add = table.add_prompt(ui, add_label, add_label);
            crate::automation::publish(ui, &add, format!("{handle}:add"));
            output.added = add.clicked();
        });
    });
    output
}

/// The popup ID of the context menu of [`edit_table`] row `key` in the table named `handle`.
fn row_menu_id(handle: &str, key: &str) -> egui::Id {
    egui::Id::unique((handle, key, "row_menu"))
}

/// Close the open context menu of any of the [`edit_table`] rows `keys` in the table named
/// `handle`. Returns whether a menu was open. A host that reads Escape before the table draws
/// calls this first, so Escape closes the menu instead of reaching the host's edit.
pub fn close_row_menu<'k>(ctx: &egui::Context, handle: &str, keys: impl IntoIterator<Item = &'k str>) -> bool {
    let Some(id) = keys.into_iter().map(|key| row_menu_id(handle, key)).find(|&id| egui::Popup::is_id_open(ctx, id)) else {
        return false;
    };
    egui::Popup::close_id(ctx, id);
    true
}

/// Show the context menu of row `key` at the pointer after a secondary click inside the row,
/// including one on a cell widget that takes the click itself. Each item is the live MCP target
/// `{handle}:{key}:menu:{item key}`. Returns the index of the picked item; the menu closes on a
/// pick, a click elsewhere, Escape or [`close_row_menu`]. Tables other than [`edit_table`] call
/// it with their own row responses.
pub fn row_context_menu(ui: &Ui, row: &egui::Response, handle: &str, key: &str, items: &[RowMenuItem<'_>]) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let scope = format!("{handle}:{key}:menu");
    let clicked = ui.input(|input| input.pointer.secondary_clicked() && input.pointer.interact_pos().is_some_and(|pos| row.rect.contains(pos)));
    let opened = clicked && ui.is_enabled() && ui.rect_contains_pointer(row.rect);
    let mut picked = None;
    egui::Popup::menu(row)
        .id(row_menu_id(handle, key))
        .open_memory(opened.then_some(egui::SetOpenCommand::Bool(true)))
        .at_pointer_fixed()
        .frame(crate::menu::frame())
        .show(|ui| {
            ui.set_min_width(120.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            for (index, item) in items.iter().enumerate() {
                if item.separated {
                    crate::menu::separator(ui);
                }
                let handle = format!("{scope}:{}", item.key);
                let row = crate::MenuItem::new(item.label).shortcut(item.shortcut).enabled(item.enabled).named(&handle);
                if if item.danger { row.danger() } else { row }.show(ui) {
                    picked = Some(index);
                }
            }
        });
    picked
}

/// A cell's value as plain text, as in the library tables. The whole cell takes the click, not
/// only its text, and is announced as a button by its value, or by `empty` while it has none;
/// `handle` is its live MCP target. Returns true when it was clicked.
pub fn cell_value(ui: &mut Ui, text: &str, empty: &str, error: bool, handle: &str) -> bool {
    paint_cell(ui, text, empty, error, handle, true).clicked()
}

/// A read-only cell's value as plain text, drawn like [`cell_value`] but announced as a label and
/// not as an action, so assistive technology does not offer an edit that cannot be made. `handle`
/// is its live MCP target. Returns true when the pointer clicked it, which picks its row.
pub fn cell_text(ui: &mut Ui, text: &str, empty: &str, handle: &str) -> bool {
    let response = paint_cell(ui, text, empty, false, handle, false);
    response.contains_pointer() && ui.input(|input| input.pointer.primary_clicked())
}

/// Paint a cell's text over the full cell, with the button role and a click sense only when
/// `editable`.
fn paint_cell(ui: &mut Ui, text: &str, empty: &str, error: bool, handle: &str, editable: bool) -> egui::Response {
    let t = Tokens::get();
    let sense = if editable { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), t.control_height), sense);
    let font = egui::TextStyle::Body.resolve(ui.style());
    kit::paint_text(ui, rect, text, font, if error { t.error } else { t.text }, false);
    let name = if text.is_empty() { empty } else { text };
    let role = if editable { egui::Role::Button } else { egui::Role::Label };
    response.widget_info(|| egui::WidgetInfo::labeled(role, ui.is_enabled(), name));
    crate::automation::publish(ui, &response, handle);
    response
}

/// Keys a focused cell editor keeps instead of egui's focus navigation: Tab and Shift+Tab, Escape
/// and the arrows stay with the table, whose host moves between cells, so they never move focus
/// to another control of the dialog.
const CELL_KEYS: egui::EventFilter = egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };

/// Keep the table's cell keys ([`CELL_KEYS`]) with a focused cell editor.
fn lock_cell_keys(ui: &Ui, response: &egui::Response) {
    ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, CELL_KEYS));
}

/// The kit's table cell editor, focused with its text selected when it opens, so typing replaces
/// the value. In a compact table it takes the compact cell height and padding. Its stable ID
/// comes from `handle`, so each cell keeps its own editor state. Returns the field's response;
/// the host ends the edit when it loses focus. While focused, Tab, Escape and the arrows do not
/// move egui focus; the host reads them to move between cells. The field takes over the cell's
/// `handle`.
pub fn cell_field(ui: &mut Ui, value: &mut String, open: bool, handle: &str) -> egui::Response {
    let response = kit::cell_editor(ui, ui.make_persistent_id(handle), value, "", false);
    crate::automation::publish(ui, &response, handle);
    lock_cell_keys(ui, &response);
    if open {
        response.request_focus();
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
            let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(value.chars().count()));
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), response.id);
        }
    }
    response
}

/// What happened to a [`cell_choice`] this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChoiceCell {
    /// The list is open or the dropdown is waiting.
    Open,
    /// An option was picked.
    Picked,
    /// The list closed without a pick, such as a click outside it.
    Dismissed,
}

/// The dropdown of the Properties panel in a cell. With `open`, its list opens at once and the
/// dropdown takes keyboard focus, so one click on a value or a Tab into the cell both starts the
/// edit and shows the options. While focused, Tab, Escape and the arrows stay with the table, as
/// for [`cell_field`]; the host may change `selected` from the keyboard before this call, which
/// is not reported as a pick. `options` are stable keys with labels; the dropdown takes over the
/// cell's `handle` and each option is `{handle}:{key}`.
pub fn cell_choice(ui: &mut Ui, id: impl egui::AsIdSalt, selected: &mut usize, options: &[(&str, &str)], open: bool, handle: &str) -> ChoiceCell {
    let before = *selected;
    let current = options.get(*selected).map(|(_, label)| *label).unwrap_or_default();
    let response = kit::dropdown_menu(ui, id, current, |ui| {
        for (index, (key, label)) in options.iter().enumerate() {
            let option = ui.selectable_value(selected, index, *label);
            crate::automation::publish(ui, &option, format!("{handle}:{key}"));
        }
    });
    crate::automation::publish(ui, &response, handle);
    crate::shell::keep_dropdown_above(ui, &response);
    lock_cell_keys(ui, &response);
    if open {
        response.request_focus();
        egui::Popup::open_id(ui.ctx(), response.id.with("popup"));
    }
    if *selected != before {
        ChoiceCell::Picked
    } else if open || egui::ComboBox::is_open(ui.ctx(), response.id) {
        ChoiceCell::Open
    } else {
        ChoiceCell::Dismissed
    }
}

/// Compare two cell texts in the natural order the sortable headers use, so `2` comes before `10`.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    kit::natural_cmp(a, b)
}

/// Section headings retain the existing app's shared semibold face and type scale.
pub fn heading(ui: &mut Ui, title: &str) {
    let t = Tokens::get();
    ui.label(RichText::new(title).font(crate::fonts::interface_heading(ui, t.font_heading)).color(t.text));
}

/// Compact read-only metadata retains full values on hover without looking editable.
pub fn detail(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(label).color(Tokens::get().text_dim));
        ui.label(value);
    });
}

/// Exact revision choices use the shared control's focus and selected state.
pub fn revision(ui: &mut Ui, label: &str, selected: bool) -> bool {
    kit::button(ui, label, if selected { kit::Button::SmallSelected } else { kit::Button::Small }).clicked()
}

/// Type is the existing kind filter; category definitions are only dependency metadata here.
pub fn type_filter(ui: &mut Ui, current: &mut usize) {
    const TYPES: [&str; 6] = ["All", "Symbol", "Footprint", "Generic part", "Orderable part", "3D model"];
    let mut value = TYPES[(*current).min(TYPES.len() - 1)].to_owned();
    let options: Vec<_> = TYPES.into_iter().map(|s| (s, s.to_owned())).collect();
    crate::properties::choice(ui, "Type", ui.make_persistent_id("library_type"), &mut value, &options);
    *current = TYPES.iter().position(|s| *s == value).unwrap_or(0);
}

/// Folder and bundle selection for native libraries on either platform.
pub fn add_choices(ui: &mut Ui) -> (bool, bool) {
    ui.set_min_width(Tokens::get().control_height * 8.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    let folder = crate::MenuItem::new("Choose folder…")
        .tool_icon(crate::workspace::ToolIcon::LibraryFolder(crate::workspace::LibraryFolderAction::Add))
        .show(ui);
    let bundle = crate::MenuItem::new("Choose bundle…").tool_icon(crate::workspace::ToolIcon::Shared("library")).show(ui);
    (folder, bundle)
}

/// The formats **Share › Import** reads; `true` when **From KiCad…** was chosen. Its row is the
/// live target `library:import:kicad`.
pub fn import_choices(ui: &mut Ui) -> bool {
    ui.set_min_width(Tokens::get().control_height * 8.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    crate::MenuItem::new("From KiCad…").tool_icon(crate::workspace::ToolIcon::Symbol).named("library:import:kicad").show(ui)
}

/// Available provider choices for **Add connection +**, with no disabled placeholder rows.
/// Each entry supplies `(label, handle)` so the menu row publishes a stable live MCP target.
pub fn connection_choices(ui: &mut Ui, providers: &[(&str, &str)]) -> Option<usize> {
    ui.set_min_width(Tokens::get().control_height * 8.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut chosen = None;
    for (index, &(label, handle)) in providers.iter().enumerate() {
        if crate::MenuItem::new(label).named(handle).show(ui) {
            chosen = Some(index);
        }
    }
    chosen
}

/// Main item titles use the same interface introduction face as the app's catalog forms.
pub fn title(ui: &mut Ui, title: &str) {
    let t = Tokens::get();
    ui.label(RichText::new(title).font(crate::fonts::interface_heading(ui, t.font_intro)).color(t.text));
}

/// Search and Type share one bounded toolbar, wrapping when controls would become cramped.
pub fn toolbar(ui: &mut Ui, query: &mut String, kind: &mut usize) {
    let width = ui.available_width();
    if width < 440.0 {
        controls::search(ui, ui.make_persistent_id("library_search"), query, "Search this library", "Search library items");
        type_filter(ui, kind);
    } else {
        ui.horizontal(|ui| {
            ui.allocate_ui(vec2((width * 0.65).max(220.0), Tokens::get().control_height), |ui| {
                controls::search(ui, ui.make_persistent_id("library_search"), query, "Search this library", "Search library items");
            });
            ui.vertical(|ui| type_filter(ui, kind));
        });
    }
}

/// Read-only preview sections have one shared separation rhythm without instructional captions.
pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(Tokens::get().space_12);
    heading(ui, title);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Pos2, RawInput, Shape};
    use solidcraft_ui_registry as registry;

    /// A read-only Browser row preserves its item count when the displayed name is elided.
    #[test]
    fn truncated_read_only_name_keeps_its_item_count_clear_of_the_lock() {
        const NAME: &str = "Basic components and connectors";
        let ctx = Context::default();
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 120.0))), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(180.0);
            tree(
                ui,
                ui.make_persistent_id("read_only_library"),
                Node {
                    label: NAME,
                    depth: 0,
                    fold: Some(false),
                    selected: false,
                    count: "48",
                    readonly: true,
                    problem: None,
                    icon: crate::workspace::ToolIcon::Shared("library"),
                    accessible: NAME,
                    target: None,
                },
            );
        });
        output.textures_delta.clear();
        let count = output
            .shapes
            .iter()
            .find_map(|paint| match &paint.shape {
                Shape::Text(text) if text.galley.text() == "48" => Some(paint.shape.visual_bounding_rect()),
                _ => None,
            })
            .expect("the item count is painted");
        let label = output
            .shapes
            .iter()
            .find_map(|paint| match &paint.shape {
                Shape::Text(text) if text.galley.elided => Some(paint.shape.visual_bounding_rect()),
                _ => None,
            })
            .expect("the narrow row elides the library name");
        let badge = registry::rect_of(&format!("row_badge:lock:{NAME}")).expect("the lock badge is painted");
        assert!(label.right() <= badge.left());
        assert!(badge.right() <= count.left());
    }

    /// A fitting empty Parts Library table stays inside its scroll viewport at fractional scale.
    #[test]
    fn empty_items_table_fits_the_viewport_at_fractional_scale() {
        let mut mismatches = Vec::new();
        for (width, should_scroll) in [(600, true)].into_iter().chain((850..=950).map(|width| (width, false))) {
            let ctx = Context::default();
            ctx.set_pixels_per_point(0.9375);
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1536.0, 864.0))), ..Default::default() };
            for _ in 0..3 {
                let mut output = ctx.run_ui(input.clone(), |ui| {
                    ui.set_width(width as f32);
                    table(ui, &["Name", "Type", "Category", "Packages", "Orderable", "Rev"], &[], |_| {});
                });
                output.textures_delta.clear();
            }
            assert_eq!(ctx.pixels_per_point(), 0.9375);
            let viewport = registry::rect_of("dialog:table:library_items:viewport").expect("the table reports its viewport");
            let content = registry::count_of("dialog:table:library_items:content_width").expect("the table reports its content width");
            // egui compares content against the ceiling of the viewport width when showing a non-floating scrollbar.
            let scrolls = content > f64::from(viewport.width().ceil());
            if scrolls != should_scroll {
                mismatches.push((width, should_scroll, content, viewport.width()));
            }
        }
        assert!(mismatches.is_empty(), "unexpected horizontal scrollbar behavior at {mismatches:?}");
    }

    /// A pinned table with no rows is still as tall as its host asked, so what the host draws
    /// under it stays where it is with rows.
    #[test]
    fn empty_pinned_table_keeps_its_height() {
        let ctx = Context::default();
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), ..Default::default() };
        let mut taken = 0.0;
        for _ in 0..3 {
            let mut output = ctx.run_ui(input.clone(), |ui| {
                let top = ui.cursor().top();
                let pinned = Pinned { columns: 1, reveal: None, height: 300.0, marks: &[] };
                let headers = [("Reference", 110.0), ("Value", 180.0)];
                pinned_sortable_table(ui, "empty_pinned", &headers, &mut ColumnSort::default(), &[], "No components", pinned);
                taken = ui.cursor().top() - top - ui.spacing().item_spacing.y;
            });
            output.textures_delta.clear();
        }
        assert!((taken - 300.0_f32).abs() < 1.0, "an empty table is as tall as asked: {taken}");
    }

    /// Dragging a Parts Library header divider widens that column, another column set keeps its
    /// own widths, and a double-click restores the automatic width (#1752).
    #[test]
    fn dragged_item_table_column_widths_persist_per_column_set() {
        const PARTS: &[&str] = &["Name", "Type", "Category", "Packages", "Orderable", "Rev"];
        const PINS: &[&str] = &["Number", "Name", "Type", "Unit", "Side"];
        let ctx = Context::default();
        let frame = |headers: &[&str], events: Vec<egui::Event>| {
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 600.0))), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                crate::automation::begin(ui.ctx(), true);
                ui.set_width(900.0);
                table(ui, headers, &[], |_| {});
            });
            output.textures_delta.clear();
        };
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let name = || registry::rect_of("dialog:column:library_items:Name").expect("the Name column is published").width();

        let live_divider = || {
            let targets = crate::automation::targets(&ctx);
            targets.iter().find(|target| target.name == "dialog:column_divider:library_items:0").map(|target| target.rect.center())
        };

        frame(PINS, vec![]);
        let pins_before = name();
        frame(PARTS, vec![]);
        let before = name();
        let divider = live_divider().expect("the Name divider is a live target");
        let end = divider + vec2(80.0, 0.0);
        frame(PARTS, vec![egui::Event::PointerMoved(divider), button(divider, true)]);
        frame(PARTS, vec![egui::Event::PointerMoved(end)]);
        frame(PARTS, vec![button(end, false)]);
        frame(PARTS, vec![]);
        let dragged = name();
        assert!(dragged > before + 40.0, "Name widened: {before} -> {dragged}");

        frame(PINS, vec![]);
        assert!((name() - pins_before).abs() <= 1.0, "the pin table keeps its own Name width");

        frame(PARTS, vec![]);
        let divider = live_divider().expect("the Name divider is still a live target");
        frame(PARTS, vec![egui::Event::PointerMoved(divider), button(divider, true)]);
        frame(PARTS, vec![button(divider, false)]);
        frame(PARTS, vec![button(divider, true)]);
        frame(PARTS, vec![button(divider, false)]);
        frame(PARTS, vec![]);
        assert!((name() - before).abs() <= 1.0, "double-click restores the automatic width: {before} -> {}", name());
    }
}
