//! Board Browser, grouped Layers and contextual placement readouts.
use crate::{
    PcbApp,
    editor_view::{BoardState, ViewId},
};
use egui::{Id, Rect, Ui};
use pcbcraft_chrome::{board, board_setup::layer_controls, units, workspace};
use pcbcraft_engine::board::{
    correspondence::Source,
    setup::{Layer, LayerPurpose, Stratum},
};
pub(crate) mod pour_inspector;
pub(super) mod properties;
mod reference_settings;
use properties::{copper_properties, footprint_transform};

/// One transient flag per host, consumed at the end of its Properties pass.
fn property_edit_key(ui: &Ui) -> Id {
    Id::unique(("board_property_edit", ui.ctx().viewport_id()))
}

/// Immediate Properties drafts expire after a hidden pass. Collect only this host's
/// focused numeric edits and unapplied form changes while painting the panel.
pub(super) fn mark_property_edit(ui: &Ui) {
    let key = property_edit_key(ui);
    ui.data_mut(|data| data.insert_temp(key, true));
}

/// What the board's side cards drew this frame.
pub(super) struct Drawn {
    /// Browser, Layers, Properties, Router Settings, Net Inspector and Comments, for hit exclusion.
    pub(super) covered: [Rect; 6],
    /// Each card's dock slot before Compact stacking, indexed like the view's panels.
    pub(super) slots: [Rect; crate::workspace_panels::PANEL_COUNT],
    /// Each card's shown rectangle, indexed like the view's panels. Pour Inspector and Selection
    /// filters are drawn later by the workspace, so theirs are empty here.
    pub(super) cards: [Rect; crate::workspace_panels::PANEL_COUNT],
}

impl Drawn {
    fn nothing() -> Self {
        Self {
            covered: [Rect::NOTHING; 6],
            slots: [Rect::NOTHING; crate::workspace_panels::PANEL_COUNT],
            cards: [Rect::NOTHING; crate::workspace_panels::PANEL_COUNT],
        }
    }
}

impl PcbApp {
    /// Let the guest show the ordinary numeric outline properties when a closed outline is selected.
    pub(super) fn embedded_outline_selected(&self) -> bool {
        let state = &self.views.active.board;
        let Some(id) = state.drawing.selected.as_deref() else { return false };
        let Some(board) = self.session.project().and_then(|project| state.target.and_then(|target| project.board_view(target))) else { return false };
        board.drawings().iter().any(|drawing| {
            drawing.id.to_string() == id
                && drawing.closed
                && board.layers().iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Outline)
        })
    }

    /// Render the same board tree at either end of a dock, preserving its identity and selection.
    pub(super) fn board_browser(&mut self, ui: &Ui, area: Rect, browser_area: Rect) -> Rect {
        let Some(project) = self.session.snapshot() else { return Rect::NOTHING };
        let Some(target) = self.views.active.board.target else { return Rect::NOTHING };
        let view_id = self.views.active.id();
        let host = Id::unique(("board_panels", self.views.host));
        let can_close_project = self.can_close_document();
        let can_renumber = crate::board_renumber::source_available(&self.views.active);
        let state = &mut self.views.active.board;
        let browser_selection = state.probe_footprints();
        let previous_hover = state.zones.browser_hover.take();
        let mut pick = None;
        let (browser, collapse, close) = if self.browser.open {
            self.views.active.panels[crate::workspace_panels::BROWSER].show_browser(
                ui,
                host.with("browser"),
                view_id.0,
                area,
                browser_area,
                state.browser_collapsed,
                |ui| {
                    pick = self.browser.tree(
                        ui,
                        project,
                        view_id,
                        crate::editor_view::DocumentTarget::Board(target),
                        &self.views.active.schematic.selection,
                        &browser_selection,
                        self.views.active.filters,
                        &self.views.active.inspection,
                        &state.hidden_layers,
                        Some(&mut state.zones),
                        can_close_project,
                        can_renumber,
                    );
                },
            )
        } else {
            (Rect::NOTHING, false, false)
        };
        if previous_hover != state.zones.browser_hover {
            ui.ctx().request_repaint();
        }
        if close {
            self.browser.open = false;
        }
        if collapse {
            state.browser_collapsed = !state.browser_collapsed;
        }
        if let Some(action) = pick {
            self.queue_view_action(ui.ctx(), view_id, crate::editor_windows::ViewAction::Browse(action));
        }
        browser
    }

    /// Render the focused board's contextual panels inside the host's header-free area, with shared edge anchors.
    /// Browsing explicitly selects and centers a placement; layer and collapse changes are local.
    /// Browser picks, layer color and the Board Setup draft remain available without derived copper connectivity.
    /// Dock slots keep Layers, Properties, Router Settings, Net Inspector, Comments, Pour Inspector
    /// and Selection filters separate on either edge, so opening one never replaces another.
    pub(super) fn board_panels(&mut self, ui: &mut Ui, area: Rect, defer_browser: bool) -> Drawn {
        let embedded = self.embedded_canvas_only();
        self.views.active.board.editing_property = false;
        let settings_enabled = matches!(self.dialog, crate::Dialog::None) && !self.project_action_pending() && !self.files.busy();
        let Some(project) = self.session.snapshot() else {
            return Drawn::nothing();
        };
        let view_id = self.views.active.id();
        let input = self.views.active.input(&self.session);
        let inspection_labels = crate::inspection_selection::labels(&self.session, &self.views.active.inspection);
        let comments_enabled = self.comments_enabled();
        let mut browser_area = area;
        browser_area.max.y = board::browser_bottom(area);
        let browser = if defer_browser { Rect::NOTHING } else { self.board_browser(ui, area, browser_area) };
        let state = &mut self.views.active.board;
        let Some(target) = state.target.and_then(|target| project.board_view(target)) else {
            return Drawn::nothing();
        };
        let host = Id::unique(("board_panels", self.views.host));
        let mut color_pick = None;
        let mut net_color_pick = None;
        let mut setup_open = false;
        let mut preset_action = None;
        let filters = self.views.active.filters;
        let preset_layers = ordered_layers(target);
        let (mut show_all, mut isolate) = (false, false);
        let slot_panels = self.views.active.panels.clone();
        // Reserve space on the chosen edge before Layers or Properties can fill it.
        let drc = if state.drc.open && state.drc.lower_strip(area).is_none() {
            // The leading Browser is measured before slot allocation. Split only the
            // remaining column, otherwise Browser and DRC can squeeze Layers out.
            let browser_on_edge = browser.is_positive() && slot_panels[crate::workspace_panels::BROWSER].position() == state.drc.panel.position();
            let top = if browser_on_edge { browser.bottom() } else { area.top() };
            ((area.bottom() - top).max(0.) / 2.).min(380.)
        } else {
            0.
        };
        let (left, reserve) = match state.drc.panel.position() {
            workspace::panels::Position::Left => (drc, 0.),
            workspace::panels::Position::Right => (0., drc),
            workspace::panels::Position::Floating => (0., 0.),
        };
        // Reference Copper has layer and net selectors above its scrollable findings.
        #[cfg(not(target_arch = "wasm32"))]
        let reserve = if (state.reference_check.open || state.compare.open) && area.width() < crate::workspace_panels::WIDE_VERIFICATION {
            (area.height() / 2.).min(520.)
        } else {
            reserve
        };
        let show_layers = !embedded && !state.layers_panel_hidden;
        let slots = crate::workspace_panels::areas(
            area,
            if defer_browser { area } else { browser },
            &slot_panels,
            [
                show_layers,
                !state.properties_panel_hidden,
                !embedded && self.views.active.filters_open,
                state.router_settings_open,
                self.net_inspector.open,
                self.comments.open,
                state.pour_inspector.open,
            ],
            false,
            [left, reserve],
            None,
        );
        let mut cards = [Rect::NOTHING; crate::workspace_panels::PANEL_COUNT];
        let compact = self.preferences.panel_style == workspace::PanelStyle::Compact;
        let can_isolate = state.active_layer.is_some();
        let mut ratsnest_visible = !state.hidden_layers.contains(crate::editor_view::RATSNEST_KEY);
        let mut net_colors_visible = state.net_colors_visible();
        let mut net_names_visible = !state.hidden_layers.contains(crate::editor_view::NET_NAMES_KEY);
        let mut dim_inactive = state.dim_inactive_layers();
        let mut force_vectors = state.force_vectors_visible();
        let current_preset = state.view_preset.as_ref().and_then(|preset| preset.current(state, filters)).map(str::to_owned);
        let width = workspace::panels::card_width(area, false);
        let panel = &mut self.views.active.panels[crate::workspace_panels::LAYERS];
        let toolbar_height = pcbcraft_chrome::board_setup::layer_actions_height(ui.ctx(), width, panel.position());
        let (layers, collapse, close) = if !show_layers {
            (Rect::NOTHING, false, false)
        } else {
            panel.show_with_toolbar(
                ui,
                host.with("layers"),
                "Layers",
                area,
                slots[crate::workspace_panels::LAYERS],
                state.layers_collapsed,
                width,
                toolbar_height,
                |ui| {
                    layer_controls(
                        ui,
                        |ui| {
                            let setup = pcbcraft_chrome::board_setup::open_button(ui, settings_enabled);
                            pcbcraft_chrome::automation::publish_enabled(ui, &setup, format!("board_layers:{}:setup", view_id.0), settings_enabled);
                            setup_open = setup.clicked();
                        },
                        |ui| {
                            preset_action = crate::board_view_presets::menu_button(
                                ui,
                                view_id,
                                &self.view_presets,
                                current_preset.as_deref(),
                                &preset_layers,
                                &self.keymap,
                            );
                        },
                    );
                    layer_controls(
                        ui,
                        |ui| {
                            let show = pcbcraft_chrome::controls::small_button(ui, "Show all");
                            pcbcraft_chrome::automation::publish(ui, &show, format!("board_layers:{}:show_all", view_id.0));
                            show_all = show.clicked();
                        },
                        |ui| {
                            let isolate_layer =
                                ui.add_enabled_ui(can_isolate, |ui| pcbcraft_chrome::controls::small_button(ui, "Isolate active")).inner;
                            pcbcraft_chrome::automation::publish(ui, &isolate_layer, format!("board_layers:{}:isolate_active", view_id.0));
                            isolate = isolate_layer.clicked();
                        },
                    );
                },
                |ui| {
                    layer_controls(
                        ui,
                        |ui| {
                            pcbcraft_chrome::controls::named_checkbox(
                                ui,
                                &mut net_names_visible,
                                "Net names",
                                format!("board_layers:{}:net_names", view_id.0),
                            );
                        },
                        |ui| {
                            pcbcraft_chrome::controls::named_checkbox(
                                ui,
                                &mut net_colors_visible,
                                "Net colors",
                                format!("board_layers:{}:net_colors", view_id.0),
                            );
                        },
                    );
                    layer_controls(
                        ui,
                        |ui| {
                            pcbcraft_chrome::controls::named_checkbox(
                                ui,
                                &mut dim_inactive,
                                "Dim inactive layers",
                                format!("board_layers:{}:dim_inactive", view_id.0),
                            );
                        },
                        |ui| {
                            if target.has_accepted_connectivity() {
                                let ratsnest = pcbcraft_chrome::board::ratsnest_visibility(ui, &mut ratsnest_visible);
                                pcbcraft_chrome::automation::publish(ui, &ratsnest, format!("board_layers:{}:ratsnest", view_id.0));
                            }
                        },
                    );
                    if target.has_accepted_connectivity() {
                        pcbcraft_chrome::controls::named_checkbox(
                            ui,
                            &mut force_vectors,
                            "Force vectors",
                            format!("board_layers:{}:force_vectors", view_id.0),
                        );
                    }
                    ui.separator();
                    layer_groups(ui, target, state, view_id, &self.board_appearance, &mut color_pick)
                },
            )
        };
        if close {
            state.layers_panel_hidden = true;
        }
        if collapse {
            state.layers_collapsed = !state.layers_collapsed;
        }
        cards[crate::workspace_panels::LAYERS] = layers;
        state.set_ratsnest_visibility(ratsnest_visible);
        state.set_net_names_visibility(net_names_visible);
        state.set_net_colors_visible(net_colors_visible);
        state.set_dim_inactive_layers(dim_inactive);
        state.set_force_vectors_visible(force_vectors);
        if show_all || isolate {
            state.set_layer_visibility(target.layers().iter().map(|layer| layer.id.to_string()), isolate);
        }
        let pad = match self.views.active.inspection.as_slice() {
            [Source::Pad(pad)] if pad.board == target.target => Some(pad.pad),
            _ => None,
        };
        let with_net_ids = self.board_appearance.net_palette(target.target, net_colors_visible).is_some()
            || !state.tracks.selected.is_empty()
            || pad.is_some()
            || self.net_inspector.open;
        let dock = |index: usize, cards: &[Rect; crate::workspace_panels::PANEL_COUNT]| {
            crate::workspace_panels::follow(slots[index], crate::workspace_panels::above(&slot_panels, index, cards), compact)
        };
        let properties_dock = dock(crate::workspace_panels::PROPERTIES, &cards);
        let unit = self.preferences.units;
        let net_presentation = state.copper_connectivity(target, input, with_net_ids);
        let net_presentation = match net_presentation {
            Ok(value) => value,
            Err(error) => {
                ui.label(error);
                if let Some(layer) = color_pick {
                    self.begin_layer_color(view_id, layer);
                    self.repaint_editors(ui.ctx());
                }
                if let Some(action) = preset_action {
                    self.view_preset_action(view_id, action);
                }
                if setup_open {
                    self.begin_board_setup(view_id);
                }
                // Comments need no connectivity.
                use crate::workspace_panels::{COMMENTS, ROUTER};
                let comments_dock = dock(COMMENTS, &cards);
                let author = &mut self.preferences.comment_author;
                self.comments.show(ui, view_id, &mut self.views.active.panels[COMMENTS], area, comments_dock, author, unit, comments_enabled);
                cards[COMMENTS] = self.comments.rect;
                let router_dock = dock(ROUTER, &cards);
                cards[ROUTER] = self.router_settings_panel(ui, area, router_dock);
                return Drawn { covered: [browser, layers, Rect::NOTHING, cards[ROUTER], Rect::NOTHING, cards[COMMENTS]], slots, cards };
            }
        };
        let names_pending = net_presentation.names_pending;
        let selected_net = if let Some(first) = state.tracks.selected.first() {
            net_presentation.copper_net(first).filter(|id| state.tracks.selected.iter().all(|item| net_presentation.copper_net(item) == Some(*id)))
        } else if let Some(pad) = pad {
            let address = pad.inspect();
            address["footprint"].as_str().and_then(|footprint| net_presentation.pad_net(footprint, address["pad"].as_str()?))
        } else {
            None
        };
        let revision = self.session.revision();
        if target.vias().iter().any(|v| state.tracks.selected.contains(&v.id)) {
            state.tracks.refresh_net_choices(target, revision);
        }
        // The ratsnest for this revision, through the same per-input cache the canvas reads.
        let ratsnest = state.ratsnest(target, input);
        let unrouted = ratsnest.as_ref().map(|ratsnest| ratsnest.lines.len());
        let mut copper_edit: Option<(&'static str, serde_json::Value)> = None;
        let mut search = None;
        let mut reference_action = None;
        let mut reference_pick = None;
        let mut net_rules = false;
        let mut via_net_pick = None;
        let mut net_loop_change: Option<(uuid::Uuid, crate::board_appearance::NetLoopOverride)> = None;
        let mut outline_corners_pick: Option<crate::board_outline_corners::OpenRequest> = None;
        let mut decoupling_edit: Option<serde_json::Value> = None;
        let (properties, collapse, close) = if !state.properties_panel_hidden {
            self.views.active.panels[crate::workspace_panels::PROPERTIES].show_dismissible(
                ui,
                host.with("properties"),
                "Properties",
                area,
                properties_dock,
                state.properties_collapsed,
                workspace::panels::card_width(area, false),
                |ui| {
                    if let Some(footprint) = state.reference.selected.as_ref().and_then(|id| target.footprint(id))
                        && let Some(input) = input
                    {
                        let enabled = settings_enabled && !state.editing_footprint();
                        reference_action =
                            state.reference.show(ui, &footprint, input, unit, enabled, pcbcraft_chrome::properties::form_body_height(area));
                        return;
                    }
                    if let Some(pad) = pad {
                        let address = pad.inspect();
                        if let (Some(footprint), Some(number)) = (address["footprint"].as_str(), address["pad"].as_str())
                            && target.pad_properties(footprint, number).is_some()
                        {
                            copper_edit = crate::pad_properties::placed(ui, target, (footprint, number), unit, view_id, settings_enabled);
                            if let Some(net) = selected_net {
                                ui.separator();
                                let mut mode = self.board_appearance.net_loop_override(target.target, net);
                                let changed = ui
                                    .add_enabled_ui(settings_enabled && !state.tracks.committing(), |ui| {
                                        net_loop_override_row(ui, &mut mode, &format!("board_properties:{}:pad:net_loop_override", view_id.0))
                                    })
                                    .inner;
                                if changed {
                                    net_loop_change = Some((net, mode));
                                }
                            }
                            return;
                        }
                    }
                    if let Some(id) = state.drawing.selected.as_deref().and_then(|id| id.parse().ok())
                        && let Some(drawing) = target.drawings_for_ids(&std::collections::BTreeSet::from([id])).pop()
                    {
                        if let Some(mut text) = drawing.text {
                            ui.add_enabled_ui(settings_enabled && !state.editing_footprint(), |ui| {
                                let key = ui.scope_id().with(("board_text", id, revision));
                                let mut draft = ui.data_mut(|data| data.get_temp::<String>(key)).unwrap_or_else(|| text.content.clone());
                                let submit = pcbcraft_chrome::properties::text_action(ui, "Silkscreen text", &mut draft, "Apply", Some("board-text"));
                                ui.data_mut(|data| data.insert_temp(key, draft.clone()));
                                if draft != text.content {
                                    mark_property_edit(ui);
                                }
                                if submit && draft != text.content {
                                    text.content = draft;
                                    copper_edit = Some((
                                        pcbcraft_engine::SET_DRAWING,
                                        serde_json::json!({
                                            "drawing":id, "points":drawing.points, "closed":false, "text":text
                                        }),
                                    ));
                                }
                            });
                            return;
                        }
                        if let Some(code) = &drawing.code {
                            ui.add_enabled_ui(settings_enabled && !state.editing_footprint(), |ui| {
                                copper_edit = crate::board_code::properties_form(ui, target, &drawing, code, unit, revision);
                            });
                            return;
                        }
                        let layer_name = target
                            .layers()
                            .into_iter()
                            .find(|layer| layer.id == drawing.layer)
                            .map_or_else(|| "Drawing".to_owned(), |layer| layer.name);
                        let can_open = settings_enabled && !state.editing_footprint() && input.is_some();
                        egui::ScrollArea::vertical()
                            .id_salt(("drawing_properties", view_id))
                            .max_height(pcbcraft_chrome::properties::form_body_height(area))
                            .show(ui, |ui| {
                                egui::Grid::new("board_drawing_properties").num_columns(2).show(ui, |ui| {
                                    property(ui, "Layer", &layer_name);
                                    property(ui, "Chain", if drawing.closed { "Closed" } else { "Open" });
                                    property(ui, "Vertices", &drawing.points.len().to_string());
                                    if !can_open {
                                        ui.disable();
                                    }
                                    copper_edit = properties::line_width(ui, &drawing, unit, view_id, revision, state.tracks.width_nm);
                                    if drawing.closed {
                                        copper_edit = properties::outline_dimensions(ui, &drawing, unit, view_id, revision).or(copper_edit.take());
                                    }
                                });
                            });
                        if pcbcraft_engine::board::drawing::corners::eligible_corners(&drawing).is_empty() {
                            return;
                        }
                        ui.add_space(6.0);
                        use pcbcraft_engine::board::drawing::CornerStyle;
                        ui.horizontal_wrapped(|ui| {
                            for (style, label, key) in
                                [(CornerStyle::Chamfer, "Chamfer corners…", "open"), (CornerStyle::Round, "Round corners…", "round")]
                            {
                                if style == CornerStyle::Round && !crate::board_outline_corners::can_round(target, &drawing) {
                                    continue;
                                }
                                if pcbcraft_chrome::controls::named_button(ui, can_open, label, format!("outline_corners:{}:{key}", view_id.0))
                                    .clicked()
                                    && let Some(source) = input
                                {
                                    outline_corners_pick =
                                        Some(crate::board_outline_corners::OpenRequest { style, source, drawing: id, corners: None });
                                }
                            }
                        });
                        return;
                    }
                    if state.zones.selected.is_some() {
                        copper_edit = egui::ScrollArea::vertical()
                            .id_salt(("zone_properties", view_id))
                            .max_height(pcbcraft_chrome::properties::form_body_height(area))
                            .show(ui, |ui| {
                                ui.add_enabled_ui(settings_enabled && !state.editing_footprint(), |ui| {
                                    let zone = target.zones().iter().find(|zone| state.zones.selected.as_deref() == Some(&zone.id.to_string()));
                                    let active_zone = zone.filter(|zone| target.zone_net_state(zone.net) == "active");
                                    if let Some(zone) = zone
                                        && ui
                                            .add_enabled_ui(active_zone.is_some(), |ui| pcbcraft_chrome::controls::button(ui, "Net color…"))
                                            .inner
                                            .clicked()
                                    {
                                        net_color_pick = Some((zone.net, zone.layers.first().copied()));
                                    }
                                    // Keep the zone's own fields visible before the optional net-wide override.
                                    let edit = crate::board_zones::properties(ui, target, &mut state.zones, view_id, unit, revision);
                                    if let Some(zone) = active_zone {
                                        let mut mode = self.board_appearance.net_loop_override(target.target, zone.net);
                                        if net_loop_override_row(ui, &mut mode, &format!("board_properties:{}:zone:net_loop_override", view_id.0)) {
                                            net_loop_change = Some((zone.net, mode));
                                        }
                                    }
                                    edit
                                })
                                .inner
                            })
                            .inner;
                        return;
                    }
                    search = crate::precision::search(ui, view_id);
                    let selected: Vec<_> = target.footprints_for_ids(&state.selection).collect();
                    egui::Grid::new("board_properties").num_columns(2).show(ui, |ui| match selected.as_slice() {
                        [footprint] => {
                            property(ui, "Reference", &footprint.reference);
                            property(ui, "Value", &footprint.value);
                            property(ui, "Board", target.name());
                            property(ui, "Footprint", &footprint.definition);
                            ui.label("Silkscreen");
                            let silkscreen = ui.button("Edit silkscreen text");
                            pcbcraft_chrome::automation::publish(
                                ui,
                                &silkscreen,
                                format!("footprint_transform:{}:{}:silkscreen", view_id.0, footprint.id),
                            );
                            if silkscreen.clicked() {
                                reference_pick = Some(footprint.id.clone());
                            }
                            ui.end_row();
                            let nets = footprint.pads.iter().filter_map(|pad| pad.net.as_deref()).collect::<std::collections::BTreeSet<_>>();
                            if !nets.is_empty() {
                                property(ui, "Nets", &nets.into_iter().collect::<Vec<_>>().join(", "));
                            }
                            copper_edit = footprint_transform(ui, footprint, unit, view_id, revision);
                            if settings_enabled
                                && !state.editing_footprint()
                                && input.is_some()
                                && copper_edit.is_none()
                                && crate::board_clipboard::single_footprint(state).is_some()
                            {
                                let stamp = (self.session.history_root_revision(), revision);
                                copper_edit = crate::precision::polar(ui, target, footprint, unit, view_id, stamp);
                            }
                            property(
                                ui,
                                if footprint.pads.iter().any(|pad| pad.copper.is_some()) { "Pads" } else { "Pad centers" },
                                &footprint.pads.len().to_string(),
                            );
                        }
                        [] if !state.tracks.selected.is_empty() => {
                            if state.tracks.committing() {
                                ui.disable();
                            }
                            let nets = state
                                .tracks
                                .selected
                                .iter()
                                .filter_map(|id| net_presentation.nets.get(id))
                                .collect::<std::collections::BTreeSet<_>>();
                            if !nets.is_empty() {
                                property(ui, "Nets", &nets.into_iter().map(String::as_str).collect::<Vec<_>>().join(", "));
                            }
                            let action = copper_properties(
                                ui,
                                target,
                                &state.tracks.selected,
                                unit,
                                view_id,
                                revision,
                                state.tracks.via_choices.as_ref().map(|(_, _, choices)| choices.as_slice()).unwrap_or_default(),
                            );
                            match action {
                                Some(properties::CopperAction::Command(command, params)) => copper_edit = Some((command, params)),
                                Some(properties::CopperAction::ChooseViaNet(ids)) => via_net_pick = Some((ids, state.tracks.selected.clone())),
                                None => {}
                            }
                        }
                        [] if !inspection_labels.is_empty() => {
                            if let [label] = inspection_labels.as_slice() {
                                ui.label(label);
                            } else {
                                ui.label(format!("{} pads selected", inspection_labels.len()));
                            }
                            ui.end_row();
                        }
                        [] => {
                            property(ui, "Board", target.name());
                            match target.outline_bounds() {
                                Some((min, max)) => property(
                                    ui,
                                    "Size",
                                    &format!("{} × {}", units::label(max.x_nm - min.x_nm, unit), units::label(max.y_nm - min.y_nm, unit)),
                                ),
                                None => property(ui, "Size", "No outline"),
                            }
                            if let Some(setup) = target.setup() {
                                property(
                                    ui,
                                    "Copper layers",
                                    &setup.layers().iter().filter(|layer| layer.purpose == LayerPurpose::Copper).count().to_string(),
                                );
                            }
                            property(ui, "Footprints", &target.footprint_ids().len().to_string());
                            property(ui, "Tracks", &target.tracks().len().to_string());
                            property(ui, "Vias", &target.vias().len().to_string());
                            if let Some(lines) = unrouted {
                                property(ui, "Unrouted", &lines.to_string());
                            }
                        }
                        items => property(ui, "Selected footprints", &items.len().to_string()),
                    });
                    if selected.len() > 1 {
                        // Several footprints share one reference text form; each edit is one command.
                        let enabled = settings_enabled && !state.editing_footprint() && input.is_some();
                        ui.add_enabled_ui(enabled, |ui| {
                            copper_edit = reference_settings::show(ui, &selected, unit, view_id, revision);
                        });
                    }
                    if let [footprint] = selected.as_slice() {
                        let enabled = settings_enabled && !state.editing_footprint();
                        let source = (unit, view_id, revision);
                        let outcome =
                            crate::decoupling_ties::placement_constraints(ui, &project, &footprint.component, Some(target), source, enabled);
                        if outcome.editing {
                            mark_property_edit(ui);
                        }
                        decoupling_edit = outcome.edit;
                    }
                    if selected.is_empty()
                        && let Some(via) = properties::sole_via(target, &state.tracks.selected)
                    {
                        let enabled = settings_enabled && !state.tracks.committing();
                        let object = crate::board_test_points::marks::Object::Via(via);
                        let field = |ui: &mut Ui| crate::board_test_points::marks::field(ui, view_id, &object, target, &[]);
                        let mark = ui.add_enabled_ui(enabled, field).inner.map(|params| (pcbcraft_engine::SET_TEST_POINT, params));
                        // A size committed earlier in this frame is published first.
                        copper_edit = copper_edit.take().or(mark);
                    }
                    if names_pending {
                        property(ui, "Net names", "Schematic update pending");
                    }
                    if state.selection.is_empty()
                        && let Some(net) = selected_net
                    {
                        if ui
                            .add_enabled_ui(settings_enabled && !state.tracks.committing(), |ui| pcbcraft_chrome::controls::button(ui, "Net color…"))
                            .inner
                            .clicked()
                        {
                            net_color_pick = Some((net, None));
                        }
                        let mut mode = self.board_appearance.net_loop_override(target.target, net);
                        let changed = ui
                            .add_enabled_ui(settings_enabled && !state.tracks.committing(), |ui| {
                                net_loop_override_row(ui, &mut mode, &format!("board_properties:{}:net_loop_override", view_id.0))
                            })
                            .inner;
                        if changed {
                            net_loop_change = Some((net, mode));
                        }
                    }
                    if !state.tracks.selected.is_empty() {
                        net_rules = ui
                            .add_enabled_ui(settings_enabled && !state.tracks.committing(), |ui| pcbcraft_chrome::controls::button(ui, "Net rules…"))
                            .inner
                            .clicked();
                    }
                },
            )
        } else {
            (Rect::NOTHING, false, false)
        };
        if close {
            state.properties_panel_hidden = true;
        }
        let key = property_edit_key(ui);
        state.editing_property = ui.data_mut(|data| data.remove_temp::<bool>(key)).unwrap_or_default();
        if collapse {
            state.properties_collapsed = !state.properties_collapsed;
        }
        cards[crate::workspace_panels::PROPERTIES] = properties;
        // Net Inspector and Comments stack in their own slots, beside Properties rather than in its place.
        let inspector_action = {
            use crate::workspace_panels::NETS;
            let nets_dock = dock(NETS, &cards);
            let action = self.net_inspector.show_board(
                ui,
                view_id,
                target,
                &net_presentation,
                ratsnest.as_ref().filter(|_| target.has_accepted_connectivity()),
                &state.ratsnest_nets,
                &state.ratsnest_classes,
                &mut self.views.active.panels[NETS],
                area,
                nets_dock,
            );
            cards[NETS] = self.net_inspector.rect;
            action
        };
        {
            use crate::workspace_panels::COMMENTS;
            let comments_dock = dock(COMMENTS, &cards);
            let author = &mut self.preferences.comment_author;
            self.comments.show(ui, view_id, &mut self.views.active.panels[COMMENTS], area, comments_dock, author, unit, comments_enabled);
            cards[COMMENTS] = self.comments.rect;
        }
        match inspector_action {
            Some(crate::net_inspector::BoardAction::Ratsnest(change)) => {
                // The same view-local handler as the board context menu and `view.set_ratsnest_net`.
                // Success clears an earlier filter error, such as the cap that Show all resolves.
                let show_all = matches!(change, crate::editor_view::RatsnestChange::All);
                self.message = state.ratsnest_nets.apply(change).err();
                if self.message.is_none() && show_all {
                    state.ratsnest_classes.show_all();
                }
                self.repaint_editors(ui.ctx());
            }
            Some(crate::net_inspector::BoardAction::RatsnestClass(change)) => {
                self.message = state.ratsnest_classes.apply_live(change, target.net_classes()).err();
                self.repaint_editors(ui.ctx());
            }
            Some(crate::net_inspector::BoardAction::RatsnestClassColor(class)) => {
                self.begin_ratsnest_class_color(view_id, class);
                self.repaint_editors(ui.ctx());
            }
            Some(crate::net_inspector::BoardAction::Highlight(membership)) => {
                let source = Some(crate::net_highlight::Source::Board(membership));
                self.message = self.views.set_net_probe(view_id, &self.session, source, self.preferences.selection_follow).err();
                self.repaint_editors(ui.ctx());
            }
            None => {}
        }
        if let Some(query) = search {
            self.message = self.go_to_part_or_pin(view_id, &query).err();
            self.repaint_editors(ui.ctx());
        }
        if let Some(action) = reference_action {
            self.apply_reference_action(action);
            self.repaint_editors(ui.ctx());
        }
        if let Some(footprint) = reference_pick {
            self.views.select_board_reference(footprint, &self.session, self.preferences.selection_follow);
            self.repaint_editors(ui.ctx());
        }
        if let Some(request) = outline_corners_pick {
            self.begin_outline_corners(request);
        }
        // Placement constraints edit through the Decoupling form's command, one undo step each.
        if let Some(mut params) = decoupling_edit {
            params["expected_revision"] = serde_json::json!(revision);
            self.run(pcbcraft_engine::decoupling::EDIT, &params);
            self.repaint_editors(ui.ctx());
        }
        if let Some((ids, selection)) = via_net_pick
            && let Some(source) = input
        {
            self.begin_via_net_choice(source, crate::board_net_choice::Destination::Vias { ids, selection });
        }
        if let Some((command, mut params)) = copper_edit
            && (command != pcbcraft_engine::board::zones::SET_ZONE
                || (settings_enabled && input.is_some_and(|source| self.views.active.accepts(source, &self.session))))
        {
            params["board"] = serde_json::json!(target.target.board);
            params["expected_revision"] = serde_json::json!(self.session.revision());
            if pcbcraft_engine::board::track::preparation::is_copper_edit(command) {
                if let Some(input) = input {
                    self.prepare_canvas_copper(crate::board_drawing::Command::new(input, command, params));
                }
            } else {
                self.run(command, &params);
            }
            self.repaint_editors(ui.ctx());
        }
        if let Some(layer) = color_pick {
            self.begin_layer_color(view_id, layer);
            self.repaint_editors(ui.ctx());
        }
        if let Some((net, layer)) = net_color_pick {
            self.begin_board_net_color(view_id, net, layer);
            self.repaint_editors(ui.ctx());
        }
        if let Some((net, mode)) = net_loop_change {
            self.message = self.board_appearance.set_net_loop_override(target.target, net, mode).err();
            if self.message.is_none() {
                self.views.active.board.tracks.invalidate_preview_preparation();
            }
            self.repaint_editors(ui.ctx());
        }
        if net_rules {
            self.begin_net_rules();
        }
        if let Some(action) = preset_action {
            self.view_preset_action(view_id, action);
        }
        if setup_open {
            self.begin_board_setup(view_id);
        }
        use crate::workspace_panels::{COMMENTS, NETS, ROUTER};
        let router_dock = dock(ROUTER, &cards);
        cards[ROUTER] = self.router_settings_panel(ui, area, router_dock);
        Drawn { covered: [browser, layers, properties, cards[ROUTER], cards[NETS], cards[COMMENTS]], slots, cards }
    }
}

/// Per-net loop removal override selector shared by PCB Layout Properties and Net Rules.
/// Overrides are saved in editor-local profile storage, not in the shared board file.
pub(super) fn net_loop_override_row(ui: &mut Ui, mode: &mut crate::board_appearance::NetLoopOverride, automation_id: &str) -> bool {
    use crate::board_appearance::NetLoopOverride;
    ui.label("Loop removal").on_hover_text("Saved in this editor profile only; not stored in the board file.");
    let changed = pcbcraft_chrome::menu::named_choice(
        ui,
        "Loop removal",
        mode,
        &[
            (NetLoopOverride::Default, "default", "Follow global"),
            (NetLoopOverride::RemoveLoops, "remove_loops", "Remove loops"),
            (NetLoopOverride::AllowLoops, "allow_loops", "Allow loops"),
        ],
        automation_id,
    );
    ui.add(egui::Label::new(pcbcraft_chrome::shell::dim("Saved in this editor profile only; not stored in the board file.")).wrap());
    changed
}

/// Show values supported by the model without inventing editable geometry or guessed dimensions.
fn property(ui: &mut Ui, label: &str, value: &str) {
    ui.label(label);
    ui.add(egui::Label::new(value).wrap());
    ui.end_row();
}

/// Group names describe presentation only; physical layers remain addressed by their engine IDs.
fn group(purpose: LayerPurpose) -> usize {
    match purpose {
        LayerPurpose::Copper => 0,
        LayerPurpose::Outline | LayerPurpose::Mechanical => 1,
        LayerPurpose::Silkscreen | LayerPurpose::Courtyard | LayerPurpose::Fabrication => 2,
        LayerPurpose::Mask | LayerPurpose::Paste | LayerPurpose::Adhesive => 3,
        LayerPurpose::User => 4,
    }
}

/// Keep copper in stack order and group technical layers consistently in the picker and card.
pub(super) fn ordered_layers(board: pcbcraft_engine::board::view::BoardView<'_>) -> Vec<Layer> {
    ordered_catalog(board.layers(), board.setup())
}

/// Preview catalogs use the same physical copper order and technical groups as the live board.
pub(super) fn ordered_catalog(mut layers: Vec<Layer>, setup: Option<&pcbcraft_engine::board::setup::BoardSetup>) -> Vec<Layer> {
    layers.sort_by_cached_key(|layer| {
        (
            group(layer.purpose),
            setup
                .and_then(|setup| setup.stackup().strata.iter().position(|stratum| matches!(stratum,Stratum::Copper{layer:id,..}if *id==layer.id)))
                .unwrap_or(usize::MAX),
            layer.name.to_lowercase(),
        )
    });
    layers
}

/// Display previous default outline names as Board Outline unless that would duplicate another
/// layer's label. A collision retains authored names; saved names and IDs are never rewritten.
pub(super) fn layer_name<'a>(layer: &'a Layer, layers: &[Layer]) -> &'a str {
    let collision = layers.iter().any(|other| {
        other.id != layer.id
            && (other.name.eq_ignore_ascii_case("Board Outline") || (other.purpose == LayerPurpose::Outline && other.name == "Board Edge"))
    });
    if layer.purpose == LayerPurpose::Outline && matches!(layer.name.as_str(), "Board Edge" | "Board outline") && !collision {
        "Board Outline"
    } else {
        &layer.name
    }
}

/// Layer keys share the effective palette used by their supported canvas geometry.
fn layer_color(layer: &Layer, board: pcbcraft_engine::board::view::BoardView<'_>, appearance: &crate::board_appearance::Appearance) -> egui::Color32 {
    appearance.color(board, layer)
}

/// Copper follows physical stack order; technical layers group by purpose and sort by display
/// name. Renaming or regrouping does not change local visibility keyed by stable layer identity.
/// A new active choice or resized viewport reveals the active row once, without fighting later scrolling.
fn layer_groups(
    ui: &mut Ui,
    board: pcbcraft_engine::board::view::BoardView<'_>,
    state: &mut BoardState,
    view: ViewId,
    appearance: &crate::board_appearance::Appearance,
    pick: &mut Option<String>,
) {
    let id = Id::unique((view, board.target));
    let current = (state.active_layer.clone(), ui.clip_rect().height().to_bits());
    let reveal = ui.ctx().data_mut(|data| {
        let key = id.with("last_active_layer");
        let before = data.get_temp::<(Option<String>, u32)>(key);
        let reveal = before.as_ref() != Some(&current);
        data.insert_temp(key, current);
        reveal
    });
    let layers = ordered_layers(board);
    let groups = [("copper", "Copper"), ("board", "Board"), ("part_details", "Part details"), ("manufacturing", "Manufacturing"), ("user", "User")];
    for (index, (key, title)) in groups.into_iter().enumerate() {
        let items: Vec<_> = layers.iter().filter(|layer| group(layer.purpose) == index).collect();
        if items.is_empty() {
            continue;
        }
        let contains_active = items.iter().any(|layer| state.active_layer.as_deref() == Some(layer.id.to_string().as_str()));
        pcbcraft_chrome::controls::named_collapsing(
            ui,
            id.with(index),
            title,
            index <= 1,
            (reveal && contains_active).then_some(true),
            format!("board_layers:{}:group:{key}", view.0),
            |ui| {
                for layer in items {
                    let reveal_active = reveal && state.active_layer.as_deref() == Some(layer.id.to_string().as_str());
                    let row = layer_row(ui, layer, &layers, state, board, appearance, view);
                    if reveal_active {
                        row.response.scroll_to_me(Some(egui::Align::Center));
                    }
                    if row.icon_clicked {
                        *pick = Some(layer.id.to_string());
                    }
                    side_offer_row(ui, layer, &layers, state, view);
                }
            },
        );
    }
}

/// Under the copper row that raised it, show the pending offer to hide the rest of that side
/// or to show back what an earlier offer hid. Accepting applies exactly the offered set;
/// dismissing leaves every layer as it is. Nothing is shown for other rows or when there is
/// no offer. A newly raised offer scrolls its buttons into view once, so a short Layers card
/// doesn't clip them. Both buttons publish stable live targets.
fn side_offer_row(ui: &mut Ui, layer: &Layer, layers: &[Layer], state: &mut BoardState, view: ViewId) {
    let id = layer.id.to_string();
    let Some(offer) = state.side_offer.as_ref().filter(|offer| offer.copper == id) else { return };
    let side = match offer.side {
        pcbcraft_engine::board::setup::Side::Front => "front",
        pcbcraft_engine::board::setup::Side::Back => "back",
    };
    let count = offer.layers.len();
    let name = layer_name(layer, layers);
    let (message, accept) = if offer.hide {
        (format!("{name} hidden. Also hide the other {side} layers ({count})?"), format!("Hide {count}"))
    } else {
        (format!("{name} shown. Also show the {side} layers hidden with it ({count})?"), format!("Show {count}"))
    };
    let reveal = offer.reveal;
    let (mut accepted, mut dismissed) = (false, false);
    ui.push_id((&id, "side_offer"), |ui| {
        ui.label(message);
        ui.horizontal(|ui| {
            let yes = pcbcraft_chrome::controls::small_button(ui, accept);
            let no = pcbcraft_chrome::controls::small_button(ui, "Keep as is");
            pcbcraft_chrome::automation::publish(ui, &yes, format!("board_layer:{}:{id}:side_offer:accept", view.0));
            pcbcraft_chrome::automation::publish(ui, &no, format!("board_layer:{}:{id}:side_offer:dismiss", view.0));
            if reveal {
                yes.union(no.clone()).scroll_to_me(None);
            }
            accepted = yes.clicked();
            dismissed = no.clicked();
        });
    });
    if let Some(offer) = state.side_offer.as_mut() {
        offer.reveal = false;
    }
    if accepted {
        state.accept_side_offer();
    } else if dismissed {
        state.side_offer = None;
    }
}

/// Visibility and activation have separate hit targets. Eye changes retain the active layer;
/// both copper and technical visibility remain view-local and keyed by stable layer identity.
fn layer_row(
    ui: &mut Ui,
    layer: &Layer,
    layers: &[Layer],
    state: &mut BoardState,
    board: pcbcraft_engine::board::view::BoardView<'_>,
    appearance: &crate::board_appearance::Appearance,
    view: ViewId,
) -> workspace::TreeResponse {
    let id = layer.id.to_string();
    let label = layer_name(layer, layers);
    ui.push_id(&id, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let visible = !state.hidden_layers.contains(&id);
                let visibility = board::layer_visibility(ui, label, visible);
                pcbcraft_chrome::automation::publish(ui, &visibility, format!("board_layer:{}:{id}:visibility", view.0));
                if visibility.clicked() {
                    state.set_layer(&id, false, Some(!visible));
                    state.offer_side(layer, layers);
                }
                let active = state.active_layer.as_ref() == Some(&id);
                let row = workspace::tree_row(
                    ui,
                    ui.scope_id().with("activate"),
                    &workspace::TreeRow {
                        depth: 0,
                        fold: None,
                        icon: Some(workspace::TreeIcon::Layer { color: layer_color(layer, board, appearance), active, editable: true }),
                        label,
                        accessibility_label: Some(&format!("Activate layer {label}")),
                        tip: if active { "Active layer" } else { "Set active layer" },
                        selected: active,
                    },
                );
                pcbcraft_chrome::automation::publish(ui, &row.response, format!("board_layer:{}:{id}:activate", view.0));
                if let Some(color) = &row.icon {
                    pcbcraft_chrome::automation::publish(ui, color, format!("board_layer:{}:{id}:color", view.0));
                }
                if row.clicked {
                    state.set_layer(&id, true, None);
                }
                row
            })
            .inner
        })
        .inner
    })
    .inner
}
