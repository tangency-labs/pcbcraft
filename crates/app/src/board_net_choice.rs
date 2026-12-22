//! Shared typed net choices for board intent forms; display names never grant authority.
use pcbcraft_engine::nets::ClassTarget;
use serde_json::Value;
/// A revision-qualified derived/persistent target and display label; names never grant authority.
#[derive(Clone, Debug)]
pub(super) struct NetChoice {
    pub(super) label: String,
    pub(super) target: ClassTarget,
    pub(super) id: Option<uuid::Uuid>,
    key: String,
}
impl NetChoice {
    fn new(label: String, target: ClassTarget, id: Option<uuid::Uuid>) -> Option<Self> {
        let key = match id {
            Some(id) => id.to_string(),
            None => serde_json::to_string(&target).ok()?,
        };
        Some(Self { label, target, id, key })
    }

    /// Use the registry identity when saved and the typed electrical anchor for a derived net.
    pub(super) fn key(&self) -> &str {
        &self.key
    }
}

/// Build picker presentation once from an engine inspection; unnamed nets remain distinguishable.
pub(super) fn net_choices(rows: &Value) -> Vec<NetChoice> {
    rows["nets"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, row)| {
            let anchor: pcbcraft_engine::nets::Anchor = serde_json::from_value(row["anchor"].clone()).ok()?;
            let label = row["name"].as_str().filter(|name| !name.is_empty()).map_or_else(|| format!("Net {}", index + 1), str::to_owned);
            let id = serde_json::from_value(row["id"].clone()).ok();
            let target = if let Some(net) = id {
                ClassTarget::Persistent { project: anchor.project, scope: anchor.scope, net }
            } else {
                ClassTarget::Derived { anchor }
            };
            NetChoice::new(label, target, id)
        })
        .collect()
}

/// Show the current association as a shared action button, without enumerating net rows.
/// The owner opens a captured searchable chooser after rendering its form or ribbon field.
pub(super) fn trigger(ui: &mut egui::Ui, label: &str, current: &str) -> egui::Response {
    let response = pcbcraft_chrome::controls::bounded_button(ui, label, &format!("{current}…"), ui.available_width(), true);
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label);
        info.current_text_value = Some(current.to_owned());
        info
    });
    pcbcraft_chrome::automation::publish(ui, &response, format!("field:{label}"));
    response.on_hover_text(current)
}

use crate::{Dialog, PcbApp, editor_layout::HostId, editor_view::ViewInput};
use egui::Ui;
use pcbcraft_chrome::{
    automation, controls,
    library_workspace::{self, ItemAction, TableEntry},
};
use std::collections::BTreeSet;
use uuid::Uuid;

/// The assignment's owner stays explicit while the searchable form is open.
#[derive(Debug)]
pub(super) enum Destination {
    Placement,
    Vias { ids: Vec<Uuid>, selection: BTreeSet<Uuid> },
}

/// Search and navigation over one captured catalog. Zero addresses the optional Automatic
/// entry; later indices address immutable choices, independent of the query and current page.
#[derive(Debug)]
struct Browse {
    query: String,
    filtered_query: String,
    matches: Vec<usize>,
    selected: Option<usize>,
    page: usize,
    page_size: usize,
    automatic: bool,
    focus: bool,
    reveal: bool,
}

impl Browse {
    /// Start with a bounded page containing the supplied selection, if any.
    fn new(len: usize, selected: Option<usize>, page_size: usize, automatic: bool) -> Self {
        Self {
            query: String::new(),
            filtered_query: String::new(),
            matches: (0..len).collect(),
            selected,
            page: selected.and_then(|s| s.checked_sub(1)).unwrap_or(0) / page_size,
            page_size,
            automatic,
            focus: true,
            reveal: true,
        }
    }

    /// Process navigation before the search field can consume its Enter key. The caller
    /// applies the action after filtering, so Enter cannot confirm a hidden stale row.
    #[cfg(not(target_arch = "wasm32"))]
    fn input(&self, ui: &Ui) -> (Option<bool>, bool) {
        // Tab-focused page buttons and menu rows keep their ordinary Enter/Space behavior.
        if self.focus || !ui.memory(|memory| memory.has_focus(ui.scope_id().with("net_search"))) {
            return (None, false);
        }
        let keys = ui.input_mut(|input| {
            let step = if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                Some(true)
            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                Some(false)
            } else {
                None
            };
            (step, input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        });
        if keys.0.is_some() {
            // The menu's own arrow-focus pass would otherwise leave the editable search field.
            ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
        }
        keys
    }

    /// Give the chooser its initial keyboard focus and update matches only when the query changes.
    fn search<T>(&mut self, ui: &mut Ui, handle: &str, choices: &[T], label: impl Fn(&T) -> &str) {
        let search = controls::search(ui, ui.scope_id().with("net_search"), &mut self.query, "Search nets", "Search nets");
        automation::publish(ui, &search, format!("{handle}:search"));
        if std::mem::take(&mut self.focus) {
            search.request_focus();
        }
        let query = self.query.trim().to_lowercase();
        if query != self.filtered_query {
            self.matches = choices.iter().enumerate().filter(|(_, choice)| label(choice).to_lowercase().contains(&query)).map(|(i, _)| i).collect();
            self.filtered_query = query;
            self.go_to(0);
        }
    }

    /// Enumerate only one page, while keyboard navigation can move across the complete set.
    fn visible_matches(&self) -> impl Iterator<Item = &usize> {
        self.matches.iter().skip(self.page * self.page_size).take(self.page_size)
    }

    /// Draw shared status and named actions for paging without selecting a hidden row.
    fn pages(&mut self, ui: &mut Ui, handle: &str) {
        ui.horizontal_wrapped(|ui| {
            let start = self.page * self.page_size;
            let end = (start + self.page_size).min(self.matches.len());
            ui.label(if self.matches.is_empty() { "0 nets".into() } else { format!("{}–{} of {} nets", start + 1, end, self.matches.len()) });
            if self.matches.len() > self.page_size {
                if controls::named_button(ui, self.page > 0, "Previous page", format!("{handle}:previous")).clicked() {
                    self.go_to(self.page.saturating_sub(1));
                }
                if controls::named_button(ui, end < self.matches.len(), "Next page", format!("{handle}:next")).clicked() {
                    self.go_to(self.page + 1);
                }
            }
        });
    }

    /// Changing page from search or pointer clears the candidate; it never changes an applied net.
    fn go_to(&mut self, page: usize) {
        self.page = page;
        self.selected = None;
        self.reveal = true;
    }

    /// Step across matching rows (and Automatic for an empty query) without a temporary list.
    fn step(&mut self, forward: bool) {
        let automatic = usize::from(self.automatic && self.filtered_query.is_empty());
        let count = self.matches.len() + automatic;
        if count == 0 {
            return;
        }
        let current = self.selected.and_then(|s| match s.checked_sub(1) {
            Some(index) => self.matches.binary_search(&index).ok().map(|position| position + automatic),
            None => (automatic == 1).then_some(0),
        });
        let index = match (current, forward) {
            (Some(i), true) => (i + 1).min(count - 1),
            (Some(i), false) => i.saturating_sub(1),
            (None, true) => 0,
            (None, false) => count - 1,
        };
        let matched = index.checked_sub(automatic);
        self.selected = Some(matched.map_or(0, |i| self.matches[i] + 1));
        self.page = matched.unwrap_or_default() / self.page_size;
        self.reveal = true;
    }
}

/// Exact choices for a reference comparison. Opening, searching and accepting stay view-local.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default)]
pub(super) struct ReferencePicker(Option<Browse>);

#[cfg(not(target_arch = "wasm32"))]
impl ReferencePicker {
    /// Close a captured page before the owning card or catalog is replaced.
    pub(super) fn reset(&mut self) {
        self.0 = None;
    }

    /// Anchor a bounded searchable menu to the exact-net field. Uses the same browse model,
    /// search field and navigation as the Via chooser, with the shared action-menu rows.
    pub(super) fn show(&mut self, ui: &mut Ui, rows: &[(Uuid, String)], selected: Option<Uuid>, label: &str) -> Option<Uuid> {
        const HANDLE: &str = "reference_copper:net";
        let trigger = controls::bounded_button(ui, HANDLE, label, ui.available_width(), !rows.is_empty());
        trigger.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Expected net");
            info.current_text_value = Some(label.to_owned());
            info
        });
        automation::publish_enabled(ui, &trigger, HANDLE, !rows.is_empty());
        let trigger = trigger.on_hover_text(label);
        let popup = egui::Popup::menu(&trigger);
        let popup_id = popup.get_id();
        if trigger.clicked() && !egui::Popup::is_id_open(ui.ctx(), popup_id) {
            let selected = selected.and_then(|id| rows.iter().position(|(key, _)| *key == id)).map(|i| i + 1);
            let row_height = pcbcraft_chrome::Tokens::get().control_height + 2.;
            let page_size = ((ui.ctx().content_rect().height() / row_height) as usize).saturating_sub(6).clamp(1, 12);
            self.0 = Some(Browse::new(rows.len(), selected, page_size, false));
        }
        let Some(browse) = &mut self.0 else {
            egui::Popup::close_id(ui.ctx(), popup_id);
            return None;
        };
        // Both the card and its anchored menu can be foreground layers.
        let popup_layer = egui::LayerId::new(egui::Order::Foreground, popup_id);
        if ui.layer_id().order == popup_layer.order {
            ui.ctx().set_sublayer(ui.layer_id(), popup_layer);
        }
        let width = (trigger.rect.width() - 16.).max(0.);
        let mut chosen = None;
        popup.frame(pcbcraft_chrome::menu::frame()).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.;
            let (step, enter) = browse.input(ui);
            browse.search(ui, HANDLE, rows, |(_, label)| label);
            if let Some(forward) = step {
                browse.step(forward);
            }
            browse.pages(ui, HANDLE);
            for &index in browse.visible_matches() {
                let (id, name) = &rows[index];
                if pcbcraft_chrome::MenuItem::new(name)
                    .named(&format!("{HANDLE}:{id}"))
                    .choice(browse.selected == Some(index + 1))
                    .show_response(ui)
                    .on_hover_text(name)
                    .clicked()
                {
                    chosen = Some(*id);
                }
            }
            if enter && let Some(index) = browse.selected.and_then(|s| s.checked_sub(1)) {
                chosen = Some(rows[index].0);
                ui.close();
            }
        });
        if chosen.is_some() || !egui::Popup::is_id_open(ui.ctx(), popup_id) {
            if chosen.is_some() || ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                trigger.request_focus();
            }
            self.reset();
        }
        chosen
    }
}

/// Render at most this many Via choices in the existing scrolling table.
const PAGE_SIZE: usize = 50;

/// Search/selection are disposable; only confirmation submits the captured destination.
#[derive(Debug)]
pub(super) struct Edit {
    source: ViewInput,
    host: HostId,
    destination: Destination,
    choices: Vec<NetChoice>,
    browse: Browse,
}
impl Edit {
    /// Keep modal presentation in its initiating host, including detached editor windows.
    pub(super) fn host(&self) -> HostId {
        self.host
    }

    /// Construct only one page of shared data rows; Automatic remains available during searches.
    fn rows(&self) -> Vec<TableEntry> {
        let mut rows = vec![TableEntry {
            key: "Choose automatic net".into(),
            cells: vec!["Automatic".into()],
            selected: self.browse.selected == Some(0),
            branch: None,
            nested: false,
        }];
        rows.extend(self.browse.visible_matches().map(|i| {
            let choice = &self.choices[*i];
            TableEntry {
                key: format!("Choose net {}", choice.label),
                cells: vec![choice.label.clone()],
                selected: self.browse.selected == Some(i + 1),
                branch: None,
                nested: false,
            }
        }));
        rows
    }
}
impl PcbApp {
    /// Modal input cancels previews, while the net chooser retains only its idle Via policy.
    /// Taking the cached choices avoids copying the registry on every modal frame.
    pub(super) fn cancel_dialog_gestures(&mut self) {
        let source = match &self.dialog {
            // Shift+Enter keeps search open after running a navigation command.
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::CommandSearch(_) => return self.views.cancel_gestures_with(crate::editor_view::EditorView::cancel_edit_gesture),
            Dialog::ViaNet(edit) if matches!(edit.destination, Destination::Placement) && self.via_net_choice_current(edit) => Some(edit.source),
            Dialog::ViaZoneNet(choice) if self.via_zone_choice_current(choice) => Some(choice.source),
            _ => None,
        };
        let retained = source.and_then(|source| {
            let tracks = &mut self.views.view_mut(source.view())?.board.tracks;
            Some((source.view(), tracks.via_target.take(), tracks.via_choices.take()))
        });
        self.views.cancel_gestures();
        if let Some((id, target, choices)) = retained
            && let Some(view) = self.views.view_mut(id)
        {
            view.board.tracks.via_tool = true;
            view.board.tracks.via_target = target;
            view.board.tracks.via_choices = choices;
        }
    }

    /// Capture the current board, exact destination and typed choices without changing project history.
    pub(super) fn begin_via_net_choice(&mut self, source: ViewInput, destination: Destination) {
        if !matches!(self.dialog, Dialog::None)
            || !self.views.view(source.view()).is_some_and(|v| v.accepts(source, &self.session) && !v.board.tracks.committing())
        {
            return;
        }
        let Some(snapshot) = self.session.snapshot() else { return };
        let Some(view) = self.views.view_mut(source.view()) else { return };
        let Some(board) = view.board.target.and_then(|t| snapshot.board_view(t)) else { return };
        view.board.tracks.refresh_net_choices(board, source.revision);
        let choices = view.board.tracks.via_choices.as_ref().map(|(_, _, c)| c.clone()).unwrap_or_default();
        let current = match &destination {
            Destination::Placement => Some(view.board.tracks.via_target.clone()),
            Destination::Vias { ids, .. } => {
                let vias: Vec<_> = board.vias().iter().filter(|v| ids.contains(&v.id)).collect();
                let Some(first) = vias.first() else { return };
                if vias.len() != ids.len() || vias.iter().any(|v| v.locked) {
                    return;
                }
                if vias.iter().any(|v| v.net_assignment != first.net_assignment) {
                    None
                } else {
                    Some(first.net_assignment.map(|a| ClassTarget::Persistent { project: a.project, scope: a.scope, net: a.net }))
                }
            }
        };
        let selected = match current {
            Some(None) => Some(0),
            Some(Some(target)) => choices.iter().position(|c| c.target == target).map(|i| i + 1),
            None => None,
        };
        let browse = Browse::new(choices.len(), selected, PAGE_SIZE, true);
        self.dialog = Dialog::ViaNet(Box::new(Edit { source, host: self.views.host, destination, choices, browse }));
    }

    /// Refuse revision, opening, focus, selection or tool replacement before applying a chooser result.
    fn via_net_choice_current(&self, edit: &Edit) -> bool {
        self.views.view(edit.source.view()).is_some_and(|v| {
            v.accepts(edit.source, &self.session)
                && match &edit.destination {
                    Destination::Placement => v.board.tracks.via_tool,
                    Destination::Vias { selection, .. } => &v.board.tracks.selected == selection,
                }
        })
    }

    /// Compose the existing search, table and fixed modal footer; browsing and cancellation are read-only.
    pub(super) fn via_net_dialog(&mut self, ctx: &egui::Context, mut edit: Edit) {
        if !self.via_net_choice_current(&edit) {
            self.message = Some("View or project changed; reopen the net picker.".into());
            return;
        }
        let mut enter = false;
        let action = pcbcraft_chrome::catalog::property_form_enabled(
            ctx,
            "via_net_picker",
            "Choose via net",
            620.,
            "Use net",
            edit.browse.selected.is_some(),
            |ui| {
                edit.browse.search(ui, "via_net", &edit.choices, |choice| &choice.label);
                // Preserve the modal's existing dialog-wide navigation after the search field
                // processes its own input. The reference popup handles only search-focused keys.
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                    edit.browse.step(true);
                }
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                    edit.browse.step(false);
                }
                enter = ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                edit.browse.pages(ui, "via_net");
                let rows = edit.rows();
                let handles = std::iter::once("via_net:automatic".into())
                    .chain(edit.browse.visible_matches().map(|i| format!("via_net:net:{}", edit.choices[*i].key())))
                    .collect::<Vec<_>>();
                let t = pcbcraft_chrome::Tokens::get();
                let reserved = t.control_height * 5. + t.space_16 * 6. + t.form_footer_height;
                let height = (ctx.content_rect().height() - reserved).clamp(t.control_height * 4., t.control_height * 12.);
                let mut picked = None;
                ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), height), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.push_id(edit.browse.page, |ui| {
                        library_workspace::table_with_reveal(ui, &["Net"], &rows, std::mem::take(&mut edit.browse.reveal), &handles, |action| {
                            if let ItemAction::Select(i) = action {
                                picked = Some(i);
                            }
                        })
                    });
                });
                if let Some(row) = picked {
                    edit.browse.selected =
                        if row == 0 { Some(0) } else { edit.browse.matches.get(edit.browse.page * PAGE_SIZE + row - 1).map(|i| i + 1) };
                }
            },
        );
        if action.close {
            return;
        }
        if (action.primary || enter)
            && self.via_net_choice_current(&edit)
            && let Some(selected) = edit.browse.selected
        {
            let choice = selected.checked_sub(1).and_then(|i| edit.choices.get(i)).map(|c| c.target.clone());
            match &edit.destination {
                Destination::Placement => {
                    if let Some(v) = self.views.view_mut(edit.source.view()) {
                        v.board.tracks.via_target = choice;
                    }
                }
                Destination::Vias { ids, .. } => {
                    let mut params = serde_json::json!({"vias":ids,"expected_revision":edit.source.revision});
                    if let Some(target) = choice {
                        params["target"] = serde_json::json!(target);
                    } else {
                        params["automatic"] = serde_json::json!(true);
                    }
                    if let Some(board) = self.views.view(edit.source.view()).and_then(|v| v.board.target) {
                        params["board"] = serde_json::json!(board.board);
                    }
                    self.prepare_canvas_copper(crate::board_drawing::Command::new(edit.source, pcbcraft_engine::SET_VIA_NET, params));
                }
            }
            self.repaint_editors(ctx);
            return;
        }
        self.dialog = Dialog::ViaNet(Box::new(edit));
    }
}

/// The nets of the zones that contain a refused Via tool click, with that click's `pcb.add_via`
/// parameters. A choice adds only `target`, so the click's `expected_revision` still applies.
#[derive(Debug)]
pub(super) struct ZoneChoice {
    source: ViewInput,
    host: HostId,
    params: Value,
    choices: Vec<pcbcraft_engine::board::via_nets::ZoneNetChoice>,
    canvas: Option<egui::Rect>,
    pointer: Option<egui::Pos2>,
}

impl ZoneChoice {
    /// Capture the refused click, the window that shows its view and that view's canvas rect.
    pub(super) fn new(
        source: ViewInput,
        host: HostId,
        params: Value,
        choices: Vec<pcbcraft_engine::board::via_nets::ZoneNetChoice>,
        canvas: Option<egui::Rect>,
    ) -> Self {
        Self { source, host, params, choices, canvas, pointer: None }
    }

    /// The window that shows the menu: the one that shows the clicked view.
    pub(super) fn host(&self) -> HostId {
        self.host
    }

    /// The clicked view and the revision it showed.
    pub(super) fn source(&self) -> ViewInput {
        self.source
    }
}

/// A menu row: the net name (or the start of its ID when it has none) and the copper layers of
/// its zones that contain the point.
fn zone_choice_label(choice: &pcbcraft_engine::board::via_nets::ZoneNetChoice) -> String {
    let net = match &choice.target {
        ClassTarget::Persistent { net, .. } => net.simple().to_string(),
        ClassTarget::Derived { .. } => String::new(),
    };
    let name = choice.name.clone().unwrap_or_else(|| format!("Unnamed net {}", net.get(..8).unwrap_or_default()));
    let layers: BTreeSet<&str> = choice.zones.iter().map(|zone| zone.layer_name.as_str()).collect();
    let layers = layers.into_iter().collect::<Vec<_>>().join(", ");
    format!("{name} ({layers} {})", if choice.zones.len() > 1 { "zones" } else { "zone" })
}

impl PcbApp {
    /// The captured click still applies: same view input and revision, Via tool still armed.
    fn via_zone_choice_current(&self, choice: &ZoneChoice) -> bool {
        self.views.view(choice.source.view()).is_some_and(|v| v.accepts(choice.source, &self.session) && v.board.tracks.via_tool)
    }

    /// Place the via of the refused click on the chosen net through `pcb.add_via`. The command
    /// keeps the click's view input and `expected_revision`, so any edit since the click refuses it.
    pub(super) fn place_zone_choice(&mut self, choice: ZoneChoice, index: usize) {
        let Some(option) = choice.choices.get(index) else { return };
        let mut params = choice.params;
        params["target"] = serde_json::json!(option.target);
        self.prepare_canvas_copper(crate::board_drawing::Command::new(choice.source, pcbcraft_engine::ADD_VIA, params));
    }

    /// Show the zone nets as a menu at the placement point. A row places the via through
    /// `pcb.add_via` with that net's `target`; Escape or a click outside closes the menu
    /// without an edit. A board, zone or net change since the click closes it too.
    pub(super) fn via_zone_net_menu(&mut self, ctx: &egui::Context, mut choice: ZoneChoice) {
        if !self.via_zone_choice_current(&choice) {
            self.message = Some("The board changed; place the via again.".into());
            return;
        }
        // The via's point in its view, so the menu follows that view; the pointer only without one.
        let point = serde_json::from_value::<pcbcraft_engine::schematic::Point>(choice.params["at"].clone()).ok();
        let view = self.views.view(choice.source.view());
        let at = match (view, choice.canvas, point) {
            (Some(view), Some(canvas), Some(point)) => view.camera.screen(point, canvas),
            _ => *choice.pointer.get_or_insert_with(|| ctx.pointer_latest_pos().unwrap_or(ctx.content_rect().center())),
        };
        let mut open = !ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let mut picked = None;
        egui::Popup::new(egui::Id::unique("via_zone_net"), ctx.clone(), at, egui::LayerId::background())
            .kind(egui::PopupKind::Menu)
            .frame(pcbcraft_chrome::menu::frame())
            .open_bool(&mut open)
            .show(|ui| {
                for (index, option) in choice.choices.iter().enumerate() {
                    let label = zone_choice_label(option);
                    let handle = format!("via_zone_net:{}", serde_json::to_string(&option.target).unwrap_or_default());
                    if pcbcraft_chrome::MenuItem::new(&label).named(&handle).show_response(ui).clicked() {
                        picked = Some(index);
                    }
                }
            });
        if let Some(index) = picked {
            self.place_zone_choice(choice, index);
            self.repaint_editors(ctx);
        } else if open {
            self.dialog = Dialog::ViaZoneNet(Box::new(choice));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        editor_view::Workspace,
        tests::{click, harness},
    };
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::persistence::encode_documents;
    use serde_json::json;

    /// Open the picker from a real command-generated board and one actual named net.
    fn fixture() -> Harness<'static, PcbApp> {
        let mut h = harness();
        h.set_size(egui::vec2(1100., 800.));
        h.state_mut().run("project.new", &json!({"create_board":true}));
        for (command, mut params) in [
            (pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2})),
            (pcbcraft_engine::net_labels::ADD, json!({"name":"GND","style":"global","x_nm":0,"y_nm":0})),
        ] {
            params["expected_revision"] = json!(h.state().session.revision());
            h.state_mut().run(command, &params);
            assert_eq!(h.state().message, None);
        }
        let app = h.state_mut();
        app.views.active.switch(Workspace::Board, &app.session);
        h.run();
        h.state_mut().start_via();
        h.run();
        click(&mut h, "Via placement net");
        h
    }

    /// Thousands of captured metadata rows stay page-bounded; typing changes results without model edits.
    #[test]
    fn thousands_of_net_choices_are_searchable_bounded_and_cancelable() {
        let mut h = fixture();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let Dialog::ViaNet(edit) = &mut h.state_mut().dialog else { panic!() };
        // Give the presentation fixture distinct identities without committing any of them.
        let (project, scope) = match &edit.choices[0].target {
            ClassTarget::Persistent { project, scope, .. } => (*project, *scope),
            ClassTarget::Derived { anchor } => (anchor.project, anchor.scope),
        };
        edit.choices = (0..4096)
            .map(|i| {
                let net = Uuid::from_u128(i + 1);
                NetChoice::new(format!("Signal {i:04}"), ClassTarget::Persistent { project, scope, net }, Some(net)).unwrap()
            })
            .collect();
        edit.browse.matches = (0..edit.choices.len()).collect();
        edit.browse.selected = Some(PAGE_SIZE);
        assert_eq!(edit.rows().len(), PAGE_SIZE + 1);
        h.run();
        h.key_press(egui::Key::ArrowDown);
        h.run();
        let Dialog::ViaNet(edit) = &h.state().dialog else { panic!() };
        assert_eq!(edit.browse.page, 1);
        assert_eq!(edit.browse.selected, Some(PAGE_SIZE + 1));
        assert!(h.query_by_label("Choose net Signal 0050").is_some());
        assert_eq!(edit.rows().len(), PAGE_SIZE + 1);
        click(&mut h, "Next page");
        click(&mut h, "Search nets");
        h.get_by_label("Search nets").type_text("sIgNaL 4095");
        h.run();
        let Dialog::ViaNet(edit) = &h.state().dialog else { panic!() };
        assert_eq!(edit.browse.page, 0);
        assert_eq!(edit.browse.matches, vec![4095]);
        assert_eq!(edit.rows().len(), 2);
        assert!(h.query_by_label("Choose net Signal 4095").is_some());
        assert!(h.query_by_label("Choose net Signal 0000").is_none());
        h.key_press(egui::Key::ArrowDown);
        h.run();
        let Dialog::ViaNet(edit) = &h.state().dialog else { panic!() };
        assert_eq!(edit.browse.selected, Some(4096));
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }

    /// Revision changes invalidate an open chooser before any selection can author intent.
    #[test]
    fn stale_search_form_cannot_set_the_placement_net() {
        let mut h = fixture();
        h.get_by_label("Search nets").type_text("GND");
        h.run();
        click(&mut h, "Choose net GND");
        h.state_mut().session.apply("project.rename", &json!({"name":"Peer revision"})).unwrap();
        let before = h.state().session.snapshot().unwrap();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        assert!(h.state().views.active.board.tracks.via_target.is_none());
    }

    /// A search with no matches cannot reuse a previously selected hidden target on Enter.
    #[test]
    fn empty_results_discard_the_previous_choice() {
        let mut h = fixture();
        click(&mut h, "Choose net GND");
        click(&mut h, "Search nets");
        h.get_by_label("Search nets").type_text("No such net");
        h.run();
        let Dialog::ViaNet(edit) = &h.state().dialog else { panic!() };
        assert!(edit.browse.matches.is_empty());
        assert_eq!(edit.browse.selected, None);
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::ViaNet(_)));
        click(&mut h, "Choose automatic net");
        click(&mut h, "Use net");
        assert!(h.state().views.active.board.tracks.via_target.is_none());
    }

    /// Cancel preserves a prior placement policy; ordinary focus invalidation still disarms it.
    #[test]
    fn picker_cancel_retains_intent_but_focus_loss_does_not() {
        let mut h = fixture();
        click(&mut h, "Choose net GND");
        click(&mut h, "Use net");
        let target = h.state().views.active.board.tracks.via_target.clone();
        assert!(target.is_some());
        click(&mut h, "Via placement net");
        click(&mut h, "Choose automatic net");
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.state().views.active.board.tracks.via_tool);
        assert_eq!(h.state().views.active.board.tracks.via_target, target);
        click(&mut h, "Via placement net");
        h.state_mut().views.active.release_input();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(!h.state().views.active.board.tracks.via_tool);
        assert!(h.state().views.active.board.tracks.via_target.is_none());
    }

    /// A zone menu row names the net, or the start of an unnamed net's ID, and each copper
    /// layer once, with the plural when the net has several zones there.
    #[test]
    fn zone_menu_rows_name_the_net_and_its_zone_layers() {
        use pcbcraft_engine::board::via_nets::{ChoiceZone, ZoneNetChoice};
        let net = Uuid::from_u128(0x1234_5678_9abc_def0_1234_5678_9abc_def0);
        let target: ClassTarget = serde_json::from_value(serde_json::json!({"kind":"persistent","project":Uuid::from_u128(1),
            "scope":{"kind":"board","id":Uuid::from_u128(2)},"net":net}))
        .unwrap();
        let zone = |layer_name: &str| ChoiceZone { zone: Uuid::from_u128(3), layer: Uuid::from_u128(4), layer_name: layer_name.into() };
        let named = ZoneNetChoice { target: target.clone(), name: Some("GND".into()), zones: vec![zone("Top")] };
        assert_eq!(zone_choice_label(&named), "GND (Top zone)");
        let unnamed = ZoneNetChoice { target, name: None, zones: vec![zone("Top"), zone("Bottom"), zone("Top")] };
        assert_eq!(zone_choice_label(&unnamed), "Unnamed net 12345678 (Bottom, Top zones)");
    }
}
