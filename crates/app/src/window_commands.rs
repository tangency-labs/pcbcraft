//! Window commands: the editor's view, window, settings and file controls as named commands, so
//! a live MCP client reaches them through the same handlers as the ribbon, sheet tabs, status
//! bar and Preferences. Appearance edits retain local undo entries without changing project
//! documents or revisions. Each view or window is addressed by the ID inspection reports.

use egui::Context;

use crate::PcbApp;
#[cfg(not(target_arch = "wasm32"))]
pub(super) use live::{check_command, inspect_editor, inspect_editor_with_remap, window_catalog};
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) use live::{fit_optional_detail, net_inspector_row_entries, net_inspector_rows};

/// A contextual panel that a window shows or hides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Panel {
    Browser,
    Parts,
    Nets,
    Comments,
    Properties,
    Filters,
    Layers,
    Pours,
}

impl PcbApp {
    /// Show or hide one of the bound window's panels, as the View ribbon's toggles do. Opening
    /// the Parts Catalog focuses search, like Capture › Symbol; an open chooser is left alone.
    /// Selection filters require a project view; definition-view requests fail without changing state.
    pub(super) fn set_panel(&mut self, ctx: &Context, panel: Panel, open: bool) -> Result<(), String> {
        if panel == Panel::Filters && self.views.active.auxiliary() {
            return Err("Selection filters require a project view".into());
        }
        if matches!(panel, Panel::Layers | Panel::Pours) && (self.views.active.auxiliary() || self.views.active.workspace != crate::Workspace::Board)
        {
            return Err("This panel requires PCB Layout".into());
        }
        match panel {
            Panel::Layers => {
                if !open {
                    self.views.active.panels[crate::workspace_panels::LAYERS].cancel_drag();
                }
                self.views.active.board.layers_panel_hidden = !open;
            }
            Panel::Pours => {
                if !open {
                    self.views.active.panels[crate::workspace_panels::POURS].cancel_drag();
                }
                self.views.active.board.pour_inspector.set_open(open);
            }
            Panel::Browser => {
                if !open {
                    self.views.active.panels[crate::workspace_panels::BROWSER].cancel_drag();
                }
                self.browser.open = open;
            }
            Panel::Parts if open => {
                if !self.parts.open {
                    self.parts.focus_search();
                }
            }
            Panel::Parts => self.parts.close(ctx),
            Panel::Nets => {
                if !open {
                    self.views.active.panels[crate::workspace_panels::NETS].cancel_drag();
                }
                self.net_inspector.open = open;
            }
            Panel::Comments => {
                if !open {
                    self.views.active.panels[crate::workspace_panels::COMMENTS].cancel_drag();
                }
                self.comments.open = open;
            }
            Panel::Properties if self.views.active.workspace == crate::Workspace::Board => {
                if !open {
                    self.views.active.panels[crate::workspace_panels::PROPERTIES].cancel_drag();
                }
                self.views.active.board.properties_panel_hidden = !open;
            }
            Panel::Properties => {
                if !open {
                    self.views.active.panels[crate::workspace_panels::PROPERTIES].cancel_drag();
                    if let Some(inspector) = &mut self.views.active.schematic.properties.wire_appearance {
                        inspector.clear_width_focus();
                    }
                }
                self.properties_open = open;
            }
            Panel::Filters => {
                if !open {
                    self.views.active.panels[crate::workspace_panels::FILTERS].cancel_drag();
                }
                self.views.active.filters_open = open;
            }
        }
        Ok(())
    }

    /// Set the search text of `host`'s Net Inspector as typing in its search field does:
    /// **Search nets or pins** in a schematic view, **Search nets** in PCB Layout. The window's
    /// focused view must be a project view, Home must not cover it and the card must be open and
    /// expanded, as the field is only there to type in; the text must be one line, with no
    /// control character and no Unicode line or paragraph separator. A refusal changes nothing. Folded
    /// rows, keyboard focus, the selection, the project and its history are never touched.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_net_inspector_query(&mut self, host: crate::editor_layout::HostId, query: &str) -> Result<(), String> {
        if !self.views.hosts.get(&host).and_then(|host| self.views.view(host.focused)).is_some_and(|view| !view.auxiliary()) {
            return Err("The Net Inspector is available in a schematic or PCB Layout view.".into());
        }
        if self.home && host == self.views.main {
            return Err("Home is showing. Return to the workspace first (app.set_home).".into());
        }
        if query.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
            return Err("`query` must be one line of text with no control characters, as the Net Inspector's search field holds".into());
        }
        let panels = self.host_panels(host);
        if !panels.nets {
            return Err("Open the Net Inspector with window.set_panel before setting its search text.".into());
        }
        if panels.nets_collapsed {
            return Err("Expand the Net Inspector with window.set_panel before setting its search text.".into());
        }
        self.bind_editor_host(host);
        self.net_inspector.set_query(query);
        self.bind_editor_host(self.views.main);
        Ok(())
    }

    /// Collapse or expand the bound window's card for `panel`, as its header toggle does. Browser
    /// and Properties use the focused view's workspace card; the Net Inspector and Comments belong to
    /// the window. Definition views and the Parts Catalog fail without changing state.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_panel_collapsed(&mut self, panel: Panel, collapsed: bool) -> Result<(), String> {
        if self.views.active.auxiliary() {
            return Err("Card collapse requires a project view".into());
        }
        let board = self.views.active.workspace == crate::Workspace::Board;
        match panel {
            Panel::Layers if board => self.views.active.board.layers_collapsed = collapsed,
            Panel::Pours if board => self.views.active.board.pour_inspector.collapsed = collapsed,
            Panel::Layers | Panel::Pours => return Err("This panel requires PCB Layout".into()),
            Panel::Browser if board => self.views.active.board.browser_collapsed = collapsed,
            Panel::Browser => self.browser.collapsed = collapsed,
            Panel::Properties if board => self.views.active.board.properties_collapsed = collapsed,
            Panel::Properties => self.views.active.schematic.properties.collapsed = collapsed,
            Panel::Nets => self.net_inspector.collapsed = collapsed,
            Panel::Comments => self.comments.collapsed = collapsed,
            Panel::Filters => self.views.active.filters_collapsed = collapsed,
            Panel::Parts => return Err("The Parts Catalog has no card to collapse; use window.set_catalog_mode".into()),
        }
        Ok(())
    }

    /// Set the search text of `host`'s Parts Catalog as typing in its **Search parts** field
    /// does, in the expanded chooser or the compact dock. The window's focused view must be a
    /// schematic and its catalog must be showing, as the field is only there to type in; the
    /// text must be one line. A Parts Library, Manufacturing or 3D pane taken over the schematic
    /// hides the catalog, so it is refused as any other view is, and so is the main window while
    /// Home takes the place of its workspace. A compact dock collapsed to its header shows no
    /// field either and is refused until it is expanded. A refusal changes nothing.
    /// Library, category, presentation, keyboard focus, placement, the project and its history
    /// are never touched.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_catalog_query(&mut self, host: crate::editor_layout::HostId, query: &str) -> Result<(), String> {
        self.catalog_window(host)?;
        if self.views.hosts.get(&host).and_then(|host| self.views.view(host.focused)).is_some_and(|view| view.auxiliary()) {
            return Err("The Parts Catalog is available in a schematic view.".into());
        }
        if self.home && host == self.views.main {
            return Err("Home is showing. Return to the workspace first (app.set_home).".into());
        }
        if query.chars().any(char::is_control) {
            return Err("`query` must be one line of text, as the Search parts field holds".into());
        }
        if !self.host_panels(host).parts {
            return Err("Open the Parts Catalog with window.set_catalog_mode or window.set_panel before setting its search text.".into());
        }
        if self.host_catalog_header_only(host) {
            return Err(
                "The compact Parts Catalog is collapsed to its header. Expand it with window.set_catalog_mode before setting its search text.".into(),
            );
        }
        self.bind_editor_host(host);
        self.parts.set_query(query);
        self.bind_editor_host(self.views.main);
        Ok(())
    }

    /// Choose the library of `host`'s Parts Catalog as its **Libraries** row or its **Library**
    /// list does, in the expanded chooser or the compact dock. The window's focused view must be
    /// a schematic and its catalog must be showing, as the controls are only there to click. A
    /// Parts Library, Manufacturing or 3D pane taken over the schematic hides the catalog, so it
    /// is refused as any other view is, and so is the main window while Home takes the place of
    /// its workspace. A compact dock collapsed to its header shows no list either and is refused
    /// until it is expanded. `collection` must be a choice the controls offer. A refusal changes
    /// nothing. Search text, category, presentation, keyboard focus, placement, library sources,
    /// the project and its history are never touched.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_catalog_collection(&mut self, host: crate::editor_layout::HostId, collection: &str) -> Result<(), String> {
        self.catalog_window(host)?;
        if self.views.hosts.get(&host).and_then(|host| self.views.view(host.focused)).is_some_and(|view| view.auxiliary()) {
            return Err("The Parts Catalog is available in a schematic view.".into());
        }
        if self.home && host == self.views.main {
            return Err("Home is showing. Return to the workspace first (app.set_home).".into());
        }
        if !self.host_panels(host).parts {
            return Err("Open the Parts Catalog with window.set_catalog_mode or window.set_panel before choosing its library.".into());
        }
        if self.host_catalog_header_only(host) {
            return Err(
                "The compact Parts Catalog is collapsed to its header. Expand it with window.set_catalog_mode before choosing its library.".into()
            );
        }
        let sources = self.session.libraries().inspect();
        self.bind_editor_host(host);
        let result = self.parts.set_collection(collection, &sources);
        self.bind_editor_host(self.views.main);
        result
    }

    /// Refuse a window whose focused view is not a project schematic: the Parts Catalog belongs
    /// to schematic capture, and its commands leave every other view alone.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn catalog_window(&self, host: crate::editor_layout::HostId) -> Result<(), String> {
        let schematic = self
            .views
            .hosts
            .get(&host)
            .and_then(|host| self.views.view(host.focused))
            .is_some_and(|view| view.definition.is_none() && view.workspace == crate::Workspace::Schematic);
        if schematic { Ok(()) } else { Err("The Parts Catalog is available in a schematic view.".into()) }
    }

    /// Whether the bound window shows `panel`; parked filter choices in definition views are hidden.
    pub(super) fn panel_open(&self, panel: Panel) -> bool {
        match panel {
            Panel::Layers => !self.views.active.board.layers_panel_hidden,
            Panel::Pours => self.views.active.board.pour_inspector.open,
            Panel::Browser => self.browser.open,
            Panel::Parts => self.parts.open,
            Panel::Nets => self.net_inspector.open,
            Panel::Comments => self.comments.open,
            Panel::Properties if self.views.active.workspace == crate::Workspace::Board => !self.views.active.board.properties_panel_hidden,
            Panel::Properties => self.properties_open,
            Panel::Filters => !self.views.active.auxiliary() && self.views.active.filters_open,
        }
    }

    /// Whether `host` shows a Browser tree now, or the reason it shows none: a project must be
    /// open, Home must not cover the main window, the window's focused view must be a schematic
    /// or PCB Layout view, and the card must be open and expanded. A tree it shows comes with
    /// what its rows depend on, for the Browser to tell them from the rows of an earlier tree.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn browser_shown(&self, host: crate::editor_layout::HostId) -> Result<Option<crate::project_browser::Shows>, &'static str> {
        if self.session.project().is_none() {
            return Err("No project is open. Open or create one first.");
        }
        if self.home && host == self.views.main {
            return Err("Home is showing. Return to the workspace first (app.set_home).");
        }
        let Some(view) = self.views.hosts.get(&host).and_then(|host| self.views.view(host.focused)).filter(|view| !view.auxiliary()) else {
            return Err("The Browser is available in a schematic or PCB Layout view.");
        };
        let panels = self.host_panels(host);
        if !panels.browser {
            return Err("Open the Browser with window.set_panel before folding its rows.");
        }
        let collapsed = if view.workspace == crate::Workspace::Board { view.board.browser_collapsed } else { panels.browser_collapsed };
        if collapsed {
            return Err("Expand the Browser with window.set_panel before folding its rows.");
        }
        Ok(view.target().map(|target| (view.id(), target, view.filters.pins, view.filters.pads)))
    }

    /// Expand or fold one row of `host`'s Browser tree as its disclosure arrow does. `node` is
    /// the row's address: its `ui.handles` name after `browser:<view>:`. The Browser must show
    /// the row, so an unknown or stale address, a row of the other workspace and a row under a
    /// folded parent are refused, also while the window has not drawn since the fold or the
    /// workspace change. A refusal changes nothing. Keyboard focus, the selection, the project
    /// and its history are never touched.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_browser_node(&mut self, host: crate::editor_layout::HostId, node: &str, open: bool) -> Result<(), String> {
        let shows = self.browser_shown(host)?;
        let project = self.session.snapshot();
        self.bind_editor_host(host);
        let found = shows.zip(project).is_some_and(|(shows, project)| self.browser.set_row(shows, &project, node, open));
        self.bind_editor_host(self.views.main);
        if found {
            Ok(())
        } else {
            Err(format!("The Browser of window {} shows no folding row {node:?}. inspect_editor lists the rows it shows as browser_nodes.", host.0))
        }
    }

    /// Navigate the addressed board's layer picker without changing visibility or document history.
    /// Next/previous wrap in the same catalog order as the picker, including technical and hidden
    /// layers; front/back resolve explicit copper side metadata. Unknown views/directions fail atomically.
    pub(super) fn navigate_board_layer(&mut self, id: crate::ViewId, direction: &str) -> Result<(), String> {
        use pcbcraft_engine::board::setup::{LayerPurpose, Side};
        let state = self.views.view(id).filter(|view| view.workspace == crate::Workspace::Board).ok_or("The addressed view must show a board")?;
        let board = self
            .session
            .project()
            .and_then(|project| state.board.target.and_then(|target| project.board_view(target)))
            .ok_or("The view's board is unavailable")?;
        let layers = crate::board_panels::ordered_layers(board);
        if layers.is_empty() {
            return Err("This board has no available layers".into());
        }
        let current = layers.iter().position(|layer| state.board.active_layer.as_deref() == Some(layer.id.to_string().as_str()));
        let chosen = match direction {
            "next" => layers.get(current.map_or(0, |i| (i + 1) % layers.len())),
            "previous" => layers.get(current.map_or(layers.len() - 1, |i| (i + layers.len() - 1) % layers.len())),
            "front" | "back" => layers.iter().find(|layer| {
                layer.purpose == LayerPurpose::Copper && layer.side == Some(if direction == "front" { Side::Front } else { Side::Back })
            }),
            _ => return Err("Layer direction must be next, previous, front or back".into()),
        }
        .ok_or("This board has no copper layer on that side")?
        .id
        .to_string();
        self.views.view_mut(id).ok_or("The addressed view closed")?.board.set_layer(&chosen, true, None);
        Ok(())
    }

    /// The longest net name `window.set_net_inspector_row` takes. The card shows the displayed
    /// name: two nets with one authored name, which is at most 200 characters, each also carry
    /// their sheet path and at times a digest, so a displayed name is longer than its authored one.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) const NET_NAME_LIMIT: usize = 4096;

    /// How many characters of a net name a `window.set_net_inspector_row` refusal quotes.
    #[cfg(not(target_arch = "wasm32"))]
    const NET_NAME_QUOTED: usize = 200;

    /// Whether `host` shows the folding rows of the schematic Net Inspector now, or the reason
    /// it shows none: a project must be open, Home must not cover the main window, the window's
    /// focused view must be a schematic view, and the card must be open and expanded. The PCB
    /// Layout form of the card lists board nets, which do not fold.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn net_inspector_rows_shown(&self, host: crate::editor_layout::HostId) -> Result<(), &'static str> {
        if self.session.project().is_none() {
            return Err("No project is open. Open or create one first.");
        }
        if self.home && host == self.views.main {
            return Err("Home is showing. Return to the workspace first (app.set_home).");
        }
        let focused = self.views.hosts.get(&host).and_then(|host| self.views.view(host.focused));
        if !focused.is_some_and(|view| !view.auxiliary() && view.workspace == crate::Workspace::Schematic) {
            return Err("The Net Inspector folds rows in a schematic view.");
        }
        let panels = self.host_panels(host);
        if !panels.nets {
            return Err("Open the Net Inspector with window.set_panel before folding its rows.");
        }
        if panels.nets_collapsed {
            return Err("Expand the Net Inspector with window.set_panel before folding its rows.");
        }
        Ok(())
    }

    /// The sheet `host`'s focused view shows, as its Net Inspector reads it: the project at
    /// its present revision. A definition pane and a closed window have none.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn host_sheet(&self, host: crate::editor_layout::HostId) -> Option<std::sync::Arc<pcbcraft_engine::Project>> {
        self.views.view(self.views.hosts.get(&host)?.focused)?.snapshot(&self.session)
    }

    /// Expand or fold one net row of `host`'s schematic Net Inspector as its arrow does. The
    /// card must show the row, so an unknown or stale name, a net the search hides, a
    /// connected net without pins and a net of the other section are refused, and so is a name
    /// that two shown connected nets share. The rows are those of the project as it is now,
    /// also when the card has not drawn since an edit. A refusal changes nothing. Keyboard
    /// focus, the selection, the project and its history are never touched.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_net_inspector_row(
        &mut self,
        host: crate::editor_layout::HostId,
        section: crate::net_inspector::Section,
        net: &str,
        open: bool,
    ) -> Result<(), String> {
        self.net_inspector_rows_shown(host)?;
        let project = self.host_sheet(host).ok_or("The Net Inspector folds rows in a schematic view.")?;
        self.bind_editor_host(host);
        let set = self.net_inspector.set_row_of(project, section, net, open);
        self.bind_editor_host(self.views.main);
        set.map_err(|rows| {
            // A displayed name can be long; a refusal quotes its start.
            let quoted = match net.char_indices().nth(Self::NET_NAME_QUOTED) {
                Some((cut, _)) => format!("{:?}...", &net[..cut]),
                None => format!("{net:?}"),
            };
            match rows {
                0 => format!(
                    "The Net Inspector of window {} shows no folding row {quoted} under {}. inspect_editor lists the rows it shows as net_inspector_rows.",
                    host.0,
                    section.name()
                ),
                rows => format!(
                    "The Net Inspector of window {} shows {rows} rows named {quoted} under {}, so the name picks no single row.",
                    host.0,
                    section.name()
                ),
            }
        })
    }

    /// Change one board view's per-net ratsnest filter, as the Net Inspector's eye toggles and
    /// the board context menu do. `action` is `hide`, `show`, `only` or `all`; every action but
    /// `all` needs `net`. `hide` and `only` need a persistent net with pads on the view's board;
    /// `show` also accepts a net the filter still lists after it left the board. Fails without
    /// changing anything for a view without a board or accepted connectivity, an unknown net
    /// or a full filter. Project data, revisions and Undo are never touched.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_ratsnest_net(&mut self, id: crate::ViewId, action: &str, net: Option<uuid::Uuid>) -> Result<(), String> {
        use crate::editor_view::RatsnestChange;
        let change = match (action, net) {
            ("all", None) => RatsnestChange::All,
            ("all", Some(_)) => return Err("`all` shows every net; omit `net`".into()),
            ("hide" | "show" | "only", None) => return Err("Choose a persistent net UUID".into()),
            ("hide", Some(net)) => RatsnestChange::Hide(net),
            ("show", Some(net)) => RatsnestChange::Show(net),
            ("only", Some(net)) => RatsnestChange::Only(net),
            _ => return Err("`action` must be hide, show, only or all".into()),
        };
        let session = &self.session;
        let view = self.views.view_mut(id).filter(|view| view.workspace == crate::Workspace::Board).ok_or("The addressed view must show a board")?;
        let board = view
            .board
            .target
            .and_then(|target| session.project().and_then(|project| project.board_view(target)))
            .ok_or("The view's board is unavailable")?;
        if !board.has_accepted_connectivity() {
            return Err("This board has no accepted connectivity".into());
        }
        if let RatsnestChange::Hide(net) | RatsnestChange::Show(net) | RatsnestChange::Only(net) = change {
            let input = view.input(session);
            let on_board = view.board.copper_connectivity(board, input, true)?.board_nets().contains_key(&net);
            let listed = matches!(change, RatsnestChange::Show(_)) && view.board.ratsnest_nets.nets().contains(&net);
            if !on_board && !listed {
                return Err("Unknown persistent net on this view's board".into());
            }
        }
        let show_all = matches!(change, RatsnestChange::All);
        view.board.ratsnest_nets.apply(change)?;
        if show_all {
            view.board.ratsnest_classes.show_all();
        }
        Ok(())
    }

    /// Change one board view's per-net-class ratsnest visibility filter, as the Net Inspector's
    /// class eye toggles do. `action` is `hide`, `show`, `only` or `all`; every action except
    /// `all` requires `class` (a defined net-class UUID, or for `show` one still listed by the
    /// filter). Per-class airwire colours are preserved. Project data, revisions and Undo are
    /// never touched.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_ratsnest_class(&mut self, id: crate::ViewId, action: &str, class: Option<uuid::Uuid>) -> Result<(), String> {
        use crate::editor_view::RatsnestClassChange;
        let change = match (action, class) {
            ("all", None) => RatsnestClassChange::All,
            ("all", Some(_)) => return Err("`all` shows every net class; omit `class`".into()),
            ("hide" | "show" | "only", None) => return Err("Choose a net-class UUID".into()),
            ("hide", Some(class)) => RatsnestClassChange::Hide(class),
            ("show", Some(class)) => RatsnestClassChange::Show(class),
            ("only", Some(class)) => RatsnestClassChange::Only(class),
            _ => return Err("`action` must be hide, show, only or all".into()),
        };
        let session = &self.session;
        let view = self.views.view_mut(id).filter(|view| view.workspace == crate::Workspace::Board).ok_or("The addressed view must show a board")?;
        let board = view
            .board
            .target
            .and_then(|target| session.project().and_then(|project| project.board_view(target)))
            .ok_or("The view's board is unavailable")?;
        if !board.has_accepted_connectivity() {
            return Err("This board has no accepted connectivity".into());
        }
        if let RatsnestClassChange::Hide(class) | RatsnestClassChange::Show(class) | RatsnestClassChange::Only(class) = change {
            let defined = board.net_classes().get(class).is_some();
            let listed = matches!(change, RatsnestClassChange::Show(_)) && view.board.ratsnest_classes.classes().contains(&class);
            if !defined && !listed {
                return Err("Unknown net class in this project".into());
            }
        }
        view.board.ratsnest_classes.apply_live(change, board.net_classes())
    }

    /// Reveal the counterpart that view `id` highlights from another view's selection, inspected
    /// pin or pad, or report row, as the PCB ribbon's Reveal does. The view pans at its own zoom;
    /// a schematic pane may show the first sheet holding a match, so the caller repaints the
    /// editors. A received pin or pad without exact counterparts moves nothing and puts its
    /// state in the status bar, and a view that highlights nothing is left alone. Focus,
    /// selections, the project and its history stay unchanged.
    pub(super) fn reveal_counterpart(&mut self, id: crate::ViewId) {
        // A received pin without exact lands reveals nothing; say why instead of moving.
        if let Some(status) = crate::inspection_selection::counterpart_status(&self.session, self.views.probe_inspection(id, &self.session)) {
            self.message = Some(status);
        }
        self.views.reveal_highlight(id, &self.session, self.preferences.selection_follow);
    }

    /// Fit the addressed view to the project on its next paint, clear of every visible card.
    /// Unknown views are ignored; the project and other views are unchanged.
    pub(super) fn fit_view(&mut self, id: crate::ViewId) {
        if let Some(view) = self.views.view_mut(id) {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(state) = &mut view.render {
                state.fit();
                return;
            }
            if let Some(state) = &mut view.manufacturing {
                state.fit();
            } else {
                view.camera.request_fit();
            }
        }
    }

    /// Run a canvas navigation bar command on the addressed view's camera only. Zoom in and out
    /// step about the view centre; a failed Zoom to selection reports its reason as the message.
    /// The project, its history and the other views stay unchanged.
    pub(super) fn navigate_view(&mut self, ctx: &Context, id: crate::ViewId, command: pcbcraft_chrome::canvas_navigation::Command) {
        use pcbcraft_chrome::canvas_navigation::Command;
        match command {
            Command::ZoomIn | Command::ZoomOut => {
                if let Some(view) = self.views.view_mut(id) {
                    view.camera.navigate_bar(command);
                }
            }
            Command::Fit => self.fit_view(id),
            Command::ZoomToSelection => self.message = self.zoom_to_selection(ctx, id).err(),
        }
        ctx.request_repaint();
    }

    /// Frame the addressed view on its own selection: the selected objects on its schematic
    /// sheet, including a selected sheet symbol or hierarchical label, the selected objects on
    /// its board, or in a 3D render pane the parts it highlights. Label names are measured as
    /// drawn, so a long or offset name stays in view. This is view state only; the project, its
    /// history and other views stay unchanged. Fails, leaving the camera alone, when the view
    /// closed or shows no sheet or board, when nothing in it is selected, or before its first paint.
    pub(super) fn zoom_to_selection(&mut self, ctx: &Context, id: crate::ViewId) -> Result<(), String> {
        #[cfg(not(target_arch = "wasm32"))]
        if self.views.view(id).is_some_and(|view| view.render.is_some()) {
            return self.zoom_render_to_selection(ctx, id);
        }
        let session = &self.session;
        let view = self.views.view_mut(id).ok_or("The addressed view closed")?;
        let project = view.snapshot(session).ok_or("The addressed view must show a schematic sheet or a board")?;
        let framed = if view.workspace == crate::Workspace::Board {
            let project = session.snapshot().unwrap_or(project);
            let selection = crate::board_clipboard::selection(&view.board, &project);
            view.board
                .target
                .and_then(|target| project.board_view(target))
                .is_some_and(|board| view.camera.zoom_to_board_selection(board, &selection))
        } else {
            let painter = ctx.debug_painter();
            let (selection, hierarchy) = (&view.schematic.selection, view.schematic.selected_hierarchy);
            let measure = |camera: &crate::canvas_camera::Camera| {
                let labels = project.net_labels().iter().filter(|label| selection.net_labels.contains(&label.object_id()));
                labels
                    .map(|label| crate::net_labels::bounds(&project, &painter, camera, egui::Rect::ZERO, label))
                    .chain(hierarchy.map(|(kind, id)| crate::hierarchy::bounds(&painter, &project, camera, egui::Rect::ZERO, kind, id)))
                    .fold(camera.selection_bounds(&project, selection), egui::Rect::union)
            };
            // Label names appear only above a zoom threshold and label outlines keep a minimum
            // size far out, so the drawn extent does not scale with the zoom. Frame twice, so a
            // name shown at the framed zoom is measured, then reframe on the measured extent until
            // it fits the usable canvas. Shrinking the zoom converges on the minimum-size outline;
            // the pass limit ends an alternation at the name threshold and a selection that does
            // not fit at the smallest zoom.
            let mut passes = 0;
            loop {
                if !view.camera.frame_bounds(measure(&view.camera)) {
                    break false;
                }
                passes += 1;
                if passes >= 2 && view.camera.shows(measure(&view.camera)) || passes == 8 {
                    break true;
                }
            }
        };
        framed.then_some(()).ok_or_else(|| "Select something in this view first".into())
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod live {
    use egui::Context;
    use pcbcraft_chrome::{grid, units::Unit, workspace::Placement};
    use pcbcraft_engine::{
        schematic::{MAX_CENTER_NM, Point},
        selection::Selection,
    };
    use serde_json::{Map, Value, json};

    use super::Panel;
    use crate::{
        Dialog, PcbApp, ViewId, Workspace,
        arrangements::{Action, Start},
        canvas_camera::MAX_ZOOM,
        editor_layout::HostId,
        editor_windows::ViewAction,
        preferences::{PaperBackground, Preferences, ScrollAction, SelectionFollow, ThemeChoice, ZoomAround},
        schematic_canvas::Tool,
    };
    use pcbcraft_chrome::workspace::PanelStyle;

    /// Read one offered interval, including JSON's whole-number float spellings. Integer
    /// numbers are checked exactly before floating-point values; only 0, 1, 5 and 10 match.
    fn interval_minutes(value: &Value) -> Option<u8> {
        if let Some(number) = value.as_u64() {
            return u8::try_from(number).ok().filter(|minutes| crate::preferences::valid_interval(*minutes));
        }
        if value.as_i64().is_some() {
            return None;
        }
        let number = value.as_f64()?;
        crate::preferences::INTERVAL_MINUTES.into_iter().find(|minutes| number == f64::from(*minutes))
    }

    /// The kinds of value a window command parameter takes.
    #[derive(Clone, Copy, Debug)]
    enum Kind {
        /// A view ID from inspection.
        View,
        /// A typed engine authoring transaction.
        LibraryAction,
        PinRemaps,
        RemapRuntime,
        RemapToken,
        PartRecord,
        PinMapEdit,
        /// Model record metadata, as `library.prepare_model_import` takes it.
        ModelMetadata,
        /// KiCad symbols chosen for import, each a name and an optional copy ID.
        KicadSymbols,
        PlacementFilter,
        PartReference,
        PartReferenceField,
        /// A runtime document ID from inspect_editor.library_editors.
        LibraryDocument,
        /// A library document revision from inspect_editor.library_editors.
        LibraryRevision,
        /// A stable primitive ID from library inspection.
        LibraryPrimitive,
        /// A bounded group of distinct positive library primitive IDs.
        PrimitiveIds,
        /// A window ID from inspection.
        Window,
        /// An arrangement ID from inspection.
        Arrangement,
        /// An arrangement name: 1 to 80 characters on one line.
        Name,
        /// Text of 1 to the given number of characters, such as a library manifest field.
        Text(usize),
        /// Library search text may be empty to clear a filter.
        Query,
        Bool,
        /// Opaque sRGB #RRGGBB, or null to restore a physical-role default.
        Color,
        /// A built-in or imported theme ID from inspection, or null for the plain palette.
        ThemeId,
        /// The text of a `solidcraft-theme/1` file within the toolkit's import size cap.
        ThemeText,
        /// A canvas colour scheme ID from inspection, or `follow`.
        SchemeId,
        /// The ID of a saved canvas colour scheme from inspection.
        SavedSchemeId,
        /// The text of a `pcbcraft-canvas-scheme/1` file within its size cap.
        SchemeText,
        /// Canvas colour scheme item keys, each to an opaque #RRGGBB.
        SchemeColors,
        Choice(&'static [&'static str]),
        Integer {
            min: i64,
            max: i64,
            step: i64,
        },
        /// An interval in whole minutes that Preferences offers for snapshots and saves; 0 is Off.
        Minutes,
        /// A schematic point in nanometres within the coordinate bounds.
        Point,
        /// Symbol, wire and optional named-net anchor and drawing ID lists, as the project's group commands take.
        Selection,
        /// Qualified terminal/pad addresses, distinct from editable owner selections.
        Inspection,
        NetHighlight,
        ConnectivityTarget,
        /// A list of distinct footprint IDs.
        Footprints,
        /// Persistent document/object UUID, resolved against the addressed view before acting.
        Object,
        /// A flat filename of up to 65,535 bytes, as allowed in a ZIP directory entry.
        ZipMember,
        /// An absolute file system path of at most 4096 characters, as in the published schema.
        Path,
        /// An absolute library folder path within the UTF-8 byte limit of saved registrations.
        LibraryFolderPath,
    }

    impl Kind {
        /// The JSON schema published to MCP clients.
        fn schema(self) -> Value {
            let coordinate = json!({"type": "integer", "minimum": -MAX_CENTER_NM, "maximum": MAX_CENTER_NM});
            let ids = json!({"type": "array", "uniqueItems": true, "items": {"type": "string"}});
            match self {
                Self::PinRemaps => pcbcraft_engine::authoring::remap::schema(),
                Self::PinMapEdit => pcbcraft_engine::library::parts::PinMapEdit::schema(),
                Self::RemapRuntime => pcbcraft_engine::authoring::remap::Scalar::Runtime.schema(),
                Self::RemapToken => pcbcraft_engine::authoring::remap::Scalar::Token.schema(),
                Self::PrimitiveIds => {
                    json!({"type":"array","items":{"type":"integer","minimum":1},"maxItems":pcbcraft_engine::authoring::MAX_FOOTPRINT_OBJECTS,"uniqueItems":true})
                }
                Self::PartReferenceField => {
                    json!({"oneOf":[{"type":"object","properties":{"field":{"enum":["symbol","category","part"]}},"required":["field"],"additionalProperties":false},{"type":"object","properties":{"field":{"enum":["footprint","new_package"]},"package":{"type":"string","maxLength":64}},"required":["field","package"],"additionalProperties":false}]})
                }
                Self::PartReference => {
                    json!({"type":"object","properties":{"library":{"type":"string"},"id":{"type":"string"},"revision":{"type":"integer","minimum":1,"maximum":u32::MAX}},"required":["library","id","revision"],"additionalProperties":false})
                }
                Self::PlacementFilter => {
                    json!({"type":"object","properties":{"enabled":{"type":"boolean"},"manufacturer":{"type":"boolean"},"footprint":{"type":"boolean"},"category":{"type":["object","null"]},"parameters":{"type":"array","maxItems":32,"items":{"type":"object"}},"package_name":{"type":"string","minLength":1,"maxLength":64},"manufacturer_name":{"type":"string","minLength":1,"maxLength":128}},"additionalProperties":false,"description":"Complete placement filter: enabled, manufacturer/MPN required, footprint/map required, optional exact native category record, parameters [{field, requirement?}], and optional package_name and manufacturer_name matched as whole names ignoring case; a choice with no package or no manufacturer record never meets a set name. Requirements use native typed exact/at_least/at_most/range/one_of operators; omitted requirement means presence. Inspect library_preferences.filter for its current shape. This affects placement discovery only."})
                }
                Self::PartRecord => {
                    json!({"type":"object","description":"A bounded native reusable or manufacturer part record; inspection returns the current draft."})
                }
                Self::ModelMetadata => pcbcraft_engine::library::model_import::metadata_schema(),
                Self::KicadSymbols => pcbcraft_engine::kicad_import::symbol_library::import::publication::choices_schema(),
                Self::LibraryAction => {
                    let pad_groups = json!({
                        "type": "array",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "id": {"type": "string"},
                                "pads": {"type": "array", "items": {"type": "string"}}
                            },
                            "required": ["id", "pads"]
                        }
                    });
                    let pin_table_pins = json!({
                        "type": "array",
                        "minItems": 1,
                        "maxItems": pcbcraft_engine::authoring::pin_table::MAX_PINS,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "number": {"type": "string", "minLength": 1, "maxLength": 8},
                                "name": {
                                    "oneOf": [
                                        {"type": "string", "minLength": 1, "maxLength": pcbcraft_engine::authoring::pin_table::MAX_PIN_NAME_CHARS},
                                        {"type": "null"}
                                    ]
                                },
                                "electrical_type": {
                                    "type": "string",
                                    "enum": [
                                        "passive",
                                        "input",
                                        "output",
                                        "bidirectional",
                                        "power_in",
                                        "power_out",
                                        "unspecified",
                                        "tri_state",
                                        "open_collector",
                                        "open_emitter",
                                        "no_connect"
                                    ]
                                },
                                "unit": {"type": "string", "minLength": 1, "maxLength": 64},
                                "side": {"type": "string", "enum": ["left", "right", "top", "bottom"]}
                            },
                            "required": ["number", "electrical_type", "unit", "side"]
                        }
                    });
                    json!({
                        "type": "object",
                        "properties": {
                            "operation": {
                                "type": "string",
                                "enum": [
                                    "insert",
                                    "replace",
                                    "replace_many",
                                    "resize_rectangle",
                                    "edit_pins",
                                    "delete",
                                    "transform",
                                    "set_origin",
                                    "duplicate",
                                    "paste",
                                    "array",
                                    "circular_array",
                                    "metadata",
                                    "set_simulation_parameters",
                                    "set_user_artwork",
                                    "set_footprint_outline",
                                    "set_footprint_fields",
                                    "set_footprint_process",
                                    "set_footprint_assets",
                                    "set_footprint_pad_groups",
                                    "set_footprint_rule_areas",
                                    "set_mechanical_slots",
                                    "generate_courtyard",
                                    "generate_from_pin_table",
                                    "undo",
                                    "redo"
                                ]
                            }
                        },
                        "required": ["operation"],
                        "if": {
                            "properties": {
                                "operation": {"const": "generate_courtyard"}
                            },
                            "required": ["operation"]
                        },
                        "then": {
                            "properties": {
                                "clearance_nm": {
                                    "type": "integer",
                                    "minimum": 0,
                                    "maximum": pcbcraft_engine::authoring::courtyard::MAX_CLEARANCE_NM
                                }
                            },
                            "required": ["clearance_nm"]
                        },
                        "allOf": [{
                            "if": {
                                "properties": {
                                    "operation": {"const": "edit_pins"}
                                },
                                "required": ["operation"]
                            },
                            "then": {
                                "properties": {
                                    "changes": {"type": "array", "minItems": 1, "items": {"type": "object"}}
                                },
                                "required": ["changes"]
                            }
                        }, {
                            "if": {"properties": {"operation": {"const": "set_footprint_pad_groups"}}, "required": ["operation"]},
                            "then": {
                                "properties": {"net_ties": pad_groups, "jumper_groups": pad_groups},
                                "required": ["net_ties", "jumper_groups"]
                            }
                        }, {
                            "if": {"properties": {"operation": {"const": "generate_from_pin_table"}}, "required": ["operation"]},
                            "then": {
                                "properties": {"pins": pin_table_pins},
                                "required": ["pins"]
                            }
                        }],
                        "description": "A typed authoring Action: insert primitive; replace object/primitive; replace_many primitives map keyed by ID; resize_rectangle object/min/max resizes one rectangle and moves the symbol pins whose lead ends on a side that moves, by that side's change, unless optional shape_only is true; edit_pins changes [{change:\"replace\",unit,object,primitive} | {change:\"insert\",unit,primitive} | {change:\"delete\",unit,object}] for symbol pins in any unit as one step, keeping terminal numbers (renumber with app.library_pin_remap); delete objects; transform objects with transform {pivot,offset,quarter_turns,mirror_x,mirror_y}; set_origin at; duplicate objects/offset; paste primitives array/offset; array objects/columns/rows/column_step/row_step and optional numbering {mode:\"ball_grid\",skip_jedec}; circular_array objects (footprint pads) and circle {center,radius_nm,count,start_degrees,direction:\"clockwise\"|\"counterclockwise\",rotate}, where the selected pads become the first copy at start_degrees (whole degrees counterclockwise from +X) and rotate turns each copy with its place; metadata name/license/source/reference_prefix/default_value with optional symbol_settings, footprint_reference, courtyard_required (footprints only) and assembly_label (footprints only: omit to keep the current settings; null or {} resets them to the defaults; otherwise an object with optional position {x_nm,y_nm} (each within ±100 mm), rotation in whole degrees 0-359 and size {height_nm,stroke_width_nm} with a height up to 10 mm and a stroke up to half of it; this edit form differs from the published footprint record, which omits empty settings); set_simulation_parameters requires parameters, a complete name-to-SPICE-scalar map for an existing semiconductor model; set_user_artwork user_layers/layer_artwork; set_footprint_outline outline_cutouts/optional outline_segments; set_footprint_fields fields; set_footprint_process optional process; set_footprint_assets assets/imported_body_models/reference_images (a body's optional offset {x_nm,y_nm,z_nm} and rotation_mdeg {x,y,z}, each angle 0-359999, turn it about all three axes: the linked pcbcraft-default-step body applies Rx(x)·Ry(y)·Rz(z), intrinsic X then Y then Z; every other imported body stores the inverse, Rz(-z)·Ry(-y)·Rx(-x), so a body lying along +X stands up with y:90000; see docs/design/3d-model-records.md); set_footprint_pad_groups net_ties/jumper_groups; set_footprint_rule_areas rule_areas (an area's optional allow_pad_nets lists pads of this footprint whose nets may enter it); set_mechanical_slots mechanical_slots; generate_courtyard clearance_nm (required) and optional source/stroke_nm/replace_existing/discard_height_bands (replacing keeps the one height band the replaced courtyards share; different bands are refused unless discard_height_bands is true); generate_from_pin_table pins [{number,name,electrical_type,unit,side}] replaces a symbol's units with the units laid out from a validated pin table; undo/redo. A pad with a drill or plated slot, and a non_plated_hole's hole, accept optional finished_hole {tolerance:{plus_nm,minus_nm},press_fit:true} with at least one of the two (press_fit on plated holes only). Courtyard outline/artwork primitives accept optional height_min_nm/height_max_nm (integral nm in 0..=100_000_000, min <= max, canonicalized to integer). Points are {x_nm,y_nm}; inspect_editor includes typed primitives."
                    })
                }
                Self::View | Self::Window | Self::Arrangement | Self::LibraryDocument | Self::LibraryRevision | Self::LibraryPrimitive => {
                    json!({"type": "integer", "minimum": 0})
                }
                Self::Object => json!({"type":"string","format":"uuid"}),
                Self::ZipMember => json!({"type":"string","minLength":1,"maxLength":65_535}),
                Self::Path => json!({"type":"string","minLength":1,"maxLength":4096}),
                Self::LibraryFolderPath => json!({"type":"string","minLength":1,"maxLength":crate::native_sources::MAX_PATH_BYTES}),
                Self::Query => json!({"type":"string","maxLength":512}),
                Self::Name => json!({"type": "string", "minLength": 1, "maxLength": 80}),
                Self::Text(max) => json!({"type": "string", "minLength": 1, "maxLength": max}),
                Self::Bool => json!({"type": "boolean"}),
                Self::Color => json!({"oneOf":[{"type":"string","pattern":"^#[0-9A-Fa-f]{6}$"},{"type":"null"}]}),
                Self::ThemeId => json!({"oneOf":[{"type":"string","minLength":1,"maxLength":128},{"type":"null"}]}),
                Self::ThemeText => json!({"type":"string","minLength":1,"maxLength":pcbcraft_chrome::theme::theme_files::MAX_BYTES}),
                Self::SchemeId | Self::SavedSchemeId => {
                    json!({"type":"string","minLength":1,"maxLength":pcbcraft_chrome::canvas_scheme::MAX_ID_BYTES})
                }
                Self::SchemeText => json!({"type":"string","minLength":1,"maxLength":pcbcraft_chrome::canvas_scheme::MAX_BYTES}),
                Self::SchemeColors => {
                    json!({"type":"object","minProperties":1,"maxProperties":128,"additionalProperties":{"type":"string","pattern":"^#[0-9A-Fa-f]{6}$"}})
                }
                Self::Choice(values) => json!({"type": "string", "enum": values}),
                Self::Integer { min, max, step } => json!({"type": "integer", "minimum": min, "maximum": max, "multipleOf": step}),
                Self::Minutes => json!({"type": "integer", "enum": crate::preferences::INTERVAL_MINUTES}),
                Self::Point => {
                    json!({"type": "object", "properties": {"x_nm": coordinate, "y_nm": coordinate}, "required": ["x_nm", "y_nm"], "additionalProperties": false})
                }
                Self::NetHighlight => crate::net_highlight::Request::schema(),
                Self::ConnectivityTarget => pcbcraft_engine::board::connectivity_selection::Target::schema(),
                Self::Inspection => {
                    json!({"type":"array","maxItems":crate::inspection_selection::MAX_TARGETS,"uniqueItems":true,"items":pcbcraft_engine::board::correspondence::Source::schema()})
                }
                Self::Selection => {
                    let mut labels = ids.clone();
                    labels["maxItems"] = json!(pcbcraft_engine::net_labels::MAX_LABELS);
                    let mut graphics = ids.clone();
                    graphics["maxItems"] = json!(pcbcraft_engine::sheet_graphics::MAX_GRAPHICS);
                    let mut buses = ids.clone();
                    buses["maxItems"] = json!(pcbcraft_engine::buses::MAX_BUSES);
                    let mut bus_entries = ids.clone();
                    bus_entries["maxItems"] = json!(pcbcraft_engine::buses::MAX_ENTRIES);
                    json!({"type": "object", "properties": {"symbols": ids, "wires": ids, "net_labels": labels, "graphics": graphics, "buses": buses, "bus_entries": bus_entries, "no_connects": pcbcraft_engine::selection::Selection::marker_schema()}, "required": ["symbols", "wires"], "additionalProperties": false})
                }
                Self::Footprints => ids,
            }
        }

        /// Check a raw value without coercion, giving the reason it doesn't fit.
        fn validate(self, value: &Value) -> Result<(), String> {
            let fits = match self {
                Self::PlacementFilter => return crate::placement_filters::filter_from_value(value).map(|_| ()),
                Self::ModelMetadata => return pcbcraft_engine::library::model_import::Metadata::parse(value).map(|_| ()),
                Self::KicadSymbols => {
                    return pcbcraft_engine::kicad_import::symbol_library::import::publication::parse_choices(value).map(|_| ());
                }
                Self::PinMapEdit => {
                    return serde_json::from_value::<pcbcraft_engine::library::parts::PinMapEdit>(value.clone())
                        .map_err(|error| error.to_string())?
                        .validate();
                }
                Self::PinRemaps => return pcbcraft_engine::authoring::remap::decode(value).map(|_| ()),
                Self::RemapRuntime => return pcbcraft_engine::authoring::remap::Scalar::Runtime.parse(value).map(|_| ()),
                Self::RemapToken => return pcbcraft_engine::authoring::remap::Scalar::Token.parse(value).map(|_| ()),
                Self::PrimitiveIds => value.as_array().is_some_and(|items| {
                    items.len() <= pcbcraft_engine::authoring::MAX_FOOTPRINT_OBJECTS
                        && items.iter().all(|item| item.as_u64().is_some_and(|id| id > 0))
                        && items.iter().filter_map(Value::as_u64).collect::<std::collections::BTreeSet<_>>().len() == items.len()
                }),
                // A package model is chosen in the form or set through `app.part_edit`; adding it to
                // this field's published `oneOf` would be a breaking contract change.
                Self::PartReferenceField => {
                    serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= 256)
                        && serde_json::from_value::<pcbcraft_engine::part_authoring::ReferenceField>(value.clone())
                            .is_ok_and(|field| !matches!(field, pcbcraft_engine::part_authoring::ReferenceField::Model { .. }))
                }
                Self::PartReference => {
                    serde_json::from_value::<pcbcraft_engine::library::parts::Reference>(value.clone()).is_ok_and(|r| r.validate().is_ok())
                }
                Self::PartRecord => {
                    serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= pcbcraft_engine::library::sources::MAX_FILE_BYTES)
                        && serde_json::from_value::<pcbcraft_engine::part_authoring::Record>(value.clone()).is_ok()
                }
                // Name the bad or missing field, as the deserializer reports it, rather than only
                // saying that the action is invalid.
                Self::LibraryAction => {
                    let max = pcbcraft_engine::authoring::MAX_BYTES;
                    if !serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= max) {
                        return Err(format!("must be a native authoring Action of at most {max} bytes of JSON"));
                    }
                    return serde_json::from_value::<pcbcraft_engine::authoring::Action>(value.clone())
                        .map(|_| ())
                        .map_err(|error| format!("must be a valid native authoring Action: {error}"));
                }
                Self::View | Self::Window | Self::Arrangement | Self::LibraryDocument | Self::LibraryRevision | Self::LibraryPrimitive => {
                    value.as_u64().is_some()
                }
                Self::Query => value.as_str().is_some_and(|s| s.len() <= 512),
                Self::Name => value.as_str().is_some(),
                Self::Text(max) => value.as_str().is_some_and(|text| (1..=max).contains(&text.chars().count())),
                Self::Bool => value.is_boolean(),
                Self::Color => value.is_null() || value.as_str().is_some_and(|text| crate::board_appearance::parse_color(text).is_ok()),
                Self::ThemeId => value.is_null() || value.as_str().is_some_and(|id| (1..=128).contains(&id.len())),
                Self::ThemeText => value.as_str().is_some_and(|text| (1..=pcbcraft_chrome::theme::theme_files::MAX_BYTES).contains(&text.len())),
                Self::SchemeId | Self::SavedSchemeId => {
                    value.as_str().is_some_and(|id| (1..=pcbcraft_chrome::canvas_scheme::MAX_ID_BYTES).contains(&id.len()))
                }
                Self::SchemeText => value.as_str().is_some_and(|text| (1..=pcbcraft_chrome::canvas_scheme::MAX_BYTES).contains(&text.len())),
                Self::SchemeColors => scheme_colors(value).is_some(),
                Self::Choice(values) => value.as_str().is_some_and(|value| values.contains(&value)),
                Self::Integer { min, max, step } => value.as_i64().is_some_and(|n| (min..=max).contains(&n) && n % step == 0),
                Self::Minutes => interval_minutes(value).is_some(),
                Self::Point => point(value).is_some(),
                Self::Object => value.as_str().is_some_and(|id| !id.is_empty() && id.len() <= 64),
                Self::ZipMember => value.as_str().is_some_and(|name| !name.is_empty() && name.len() <= 65_535),
                Self::Path => value.as_str().is_some_and(|path| path.chars().count() <= 4096 && std::path::Path::new(path).is_absolute()),
                Self::LibraryFolderPath => {
                    value.as_str().is_some_and(|path| path.len() <= crate::native_sources::MAX_PATH_BYTES && std::path::Path::new(path).is_absolute())
                }
                Self::Inspection => crate::inspection_selection::parse(value).is_ok(),
                Self::NetHighlight => return crate::net_highlight::Request::parse(value).map(|_| ()),
                Self::ConnectivityTarget => pcbcraft_engine::board::connectivity_selection::Target::parse(value).is_ok(),
                Self::Selection => Selection::parse(value).is_some(),
                Self::Footprints => footprints(value).is_some(),
            };
            if fits {
                return Ok(());
            }
            Err(match self {
                Self::PinRemaps => "must contain explicit valid pin correspondences".into(),
                Self::PinMapEdit => "must contain one explicit package pad remap".into(),
                Self::RemapRuntime | Self::RemapToken => "must be a canonical decimal remap identity string".into(),
                Self::PrimitiveIds => "must be a bounded list of distinct positive primitive IDs".into(),
                Self::PartReferenceField => "must identify symbol, category, part or a footprint's stable package".into(),
                Self::PartReference => "must contain an exact native library reference".into(),
                Self::PartRecord => "must contain a bounded native part or manufacturer record".into(),
                Self::PlacementFilter => "must contain valid bounded placement criteria".into(),
                Self::ModelMetadata => "must contain valid model record metadata".into(),
                Self::KicadSymbols => "must list 1 to 500 distinct KiCad symbol names, each with an optional copy_as ID".into(),
                Self::LibraryAction => "must be a valid native authoring Action".into(),
                Self::LibraryDocument => "must be a library document ID from inspect_editor.library_editors".into(),
                Self::LibraryRevision => "must be the library document revision from inspect_editor.library_editors".into(),
                Self::LibraryPrimitive => "must be a primitive ID from library inspection".into(),
                Self::View => "must be a view ID from inspect_editor".to_owned(),
                Self::Window => "must be a window ID from inspect_editor".to_owned(),
                Self::Arrangement => "must be an arrangement ID from inspect_editor".to_owned(),
                Self::Object => "must be an object UUID from project inspection".to_owned(),
                Self::ZipMember => "must be the exact ZIP member name".to_owned(),
                Self::Path => "must be an absolute path of at most 4096 characters".to_owned(),
                Self::LibraryFolderPath => {
                    format!("must be an absolute folder path of at most {} UTF-8 bytes", crate::native_sources::MAX_PATH_BYTES)
                }
                Self::Query => "must be library search text of at most 512 bytes".into(),
                Self::Name => "must be a name".to_owned(),
                Self::Text(max) => format!("must be 1 to {max} characters"),
                Self::Bool => "must be true or false".to_owned(),
                Self::Color => "must be #RRGGBB or null to restore the default".to_owned(),
                Self::ThemeId => "must be a theme ID from inspect_editor preferences.themes, or null".to_owned(),
                Self::ThemeText => "must be the text of a theme file of at most 256 KiB".to_owned(),
                Self::SchemeId => "must be a scheme ID from inspect_editor preferences.canvas_schemes, or follow".to_owned(),
                Self::SavedSchemeId => "must be the ID of a saved scheme from inspect_editor preferences.canvas_schemes".to_owned(),
                Self::SchemeText => "must be the text of a pcbcraft-canvas-scheme/1 file of at most 64 KiB".to_owned(),
                Self::SchemeColors => "must map 1 to 128 scheme item keys to #RRGGBB colours".to_owned(),
                Self::Choice(values) => format!("must be one of {}", values.join(", ")),
                Self::Integer { min, max, step: 1 } => format!("must be a whole number from {min} to {max}"),
                Self::Integer { min, max, step } => format!("must be a multiple of {step} from {min} to {max}"),
                Self::Minutes => "must be 0 (Off), 1, 5 or 10 minutes".to_owned(),
                Self::Point => "must be a point with whole-nanometre x_nm and y_nm within the schematic bounds".to_owned(),
                Self::Inspection => "must be a bounded list of distinct qualified terminal or pad addresses".into(),
                Self::NetHighlight => "must specify one net source or clear".into(),
                Self::ConnectivityTarget => "must specify one board pad, copper UUID or net index".into(),
                Self::Selection => "must contain unique symbol, wire and optional named-net anchor or drawing ID lists".to_owned(),
                Self::Footprints => "must be a list of distinct footprint IDs".to_owned(),
            })
        }
    }

    /// Read a bounded schematic point with exactly `x_nm` and `y_nm`.
    fn point(value: &Value) -> Option<Point> {
        let object = value.as_object().filter(|object| object.len() == 2)?;
        let coordinate = |key: &str| object.get(key)?.as_i64().filter(|n| (-MAX_CENTER_NM..=MAX_CENTER_NM).contains(n));
        Some(Point { x_nm: coordinate("x_nm")?, y_nm: coordinate("y_nm")? })
    }

    /// Read an optional split edge after command parameter validation.
    fn split_side(params: &Value) -> Option<pcbcraft_chrome::editor::DockSide> {
        use pcbcraft_chrome::editor::DockSide;
        match params.get("side").and_then(Value::as_str) {
            Some("left") => Some(DockSide::Left),
            Some("right") => Some(DockSide::Right),
            Some("top") => Some(DockSide::Top),
            Some("bottom") => Some(DockSide::Bottom),
            _ => None,
        }
    }

    /// Read a list of distinct footprint IDs.
    fn footprints(value: &Value) -> Option<std::collections::BTreeSet<String>> {
        let items = value.as_array()?;
        let ids: std::collections::BTreeSet<String> = items.iter().map(|item| item.as_str().map(str::to_owned)).collect::<Option<_>>()?;
        (ids.len() == items.len()).then_some(ids)
    }

    /// One parameter of a window command.
    #[derive(Clone, Copy, Debug)]
    struct Param {
        name: &'static str,
        summary: &'static str,
        required: bool,
        kind: Kind,
    }

    /// A window command as discovery describes it.
    #[derive(Clone, Copy, Debug)]
    struct WindowCommand {
        id: &'static str,
        title: &'static str,
        summary: &'static str,
        params: &'static [Param],
    }

    /// `app.library_source` needs `view` for every action except a refresh that names its
    /// source, which reloads a local folder without a Library pane. Published as the parameters'
    /// `anyOf`, so the generated client requires `view` for `{action: "remove"}` and for a refresh
    /// without `source`, matching the handler's refusals. The `view` alternative is a bare
    /// `required` list (types come from `properties`), which keeps the contract compatible with
    /// the earlier one that always required `view`.
    fn library_source_view_rule() -> Value {
        json!([
            {"required": ["view"]},
            {"properties": {"action": {"const": "refresh"}}, "required": ["action", "source"]},
        ])
    }

    impl WindowCommand {
        /// Describe the command like an engine command, marked as acting on the window.
        fn to_json(self) -> Value {
            let properties: Map<String, Value> = self
                .params
                .iter()
                .map(|param| {
                    let mut schema = param.kind.schema();
                    if schema.get("description").is_none() {
                        schema["description"] = json!(param.summary);
                    }
                    (param.name.to_owned(), schema)
                })
                .collect();
            let required: Vec<&str> = self.params.iter().filter(|param| param.required).map(|param| param.name).collect();
            let mut params = json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false});
            if self.id == "app.library_pin_remap" {
                params["oneOf"] = crate::library_editors::remap::phase_schema();
            } else if self.id == "app.library_source" {
                params["anyOf"] = library_source_view_rule();
            } else if let Some(object) = params.as_object_mut().filter(|_| self.id == "app.part_pin_map") {
                object.insert("oneOf".into(), crate::part_documents::pin_map::phase_schema());
            }
            json!({
                "id": self.id,
                "title": self.title,
                "summary": self.summary,
                "scope": "window",
                "params": params,
            })
        }

        /// Reject unknown, missing and ill-typed parameters before anything changes.
        fn check(self, params: &Value) -> Result<(), String> {
            let empty = Map::new();
            let given = match params {
                Value::Null => &empty,
                Value::Object(object) => object,
                _ => return Err(format!("`{}` takes an object of parameters", self.id)),
            };
            if let Some(extra) = given.keys().find(|key| !self.params.iter().any(|param| param.name == key.as_str())) {
                return Err(format!("`{}` has no parameter `{extra}`", self.id));
            }
            for param in self.params {
                match given.get(param.name) {
                    Some(value) => param.kind.validate(value).map_err(|reason| format!("`{}` {reason}", param.name))?,
                    None if param.required => return Err(format!("`{}` needs `{}`", self.id, param.name)),
                    None => {}
                }
            }
            if self.id == "app.library_pin_remap" {
                crate::library_editors::remap::check_phase(params)?;
            } else if self.id == "app.part_pin_map" {
                crate::part_documents::pin_map::check_phase(params)?;
            }
            Ok(())
        }
    }

    const VIEW: Param = Param { name: "view", summary: "The view's ID, from inspect_editor", required: true, kind: Kind::View };
    const ARRANGEMENT: Param =
        Param { name: "arrangement", summary: "An arrangement ID from inspect_editor", required: true, kind: Kind::Arrangement };
    const WINDOW: Param = Param { name: "window", summary: "The window's ID, from inspect_editor", required: true, kind: Kind::Window };
    const THEMES: &[&str] = &["system", "dark", "light"];
    const UNITS: &[&str] = &["mil", "mm"];
    const FOLLOW: &[&str] = &["off", "both", "secondary_follows_primary", "primary_follows_secondary"];
    const SCROLL: &[&str] = &["zoom", "pan"];
    const ZOOM_AROUND: &[&str] = &["pointer", "center"];
    const PAPER_BACKGROUNDS: &[&str] = &["uniform", "shaded", "custom"];
    const PANEL_PLACEMENTS: &[&str] = &["window_edges", "focused_pane"];
    const PANEL_STYLES: &[&str] = &["floating", "compact"];
    const PANELS: &[&str] = &["browser", "parts", "nets", "comments", "properties", "selection_filters", "layers", "pours"];
    const CATALOG_MODES: &[&str] = &["expanded", "compact"];
    const TABS: &[&str] = &["capture", "layout", "sheets", "analyze", "libraries", "manage", "route", "draw", "manufacture", "view"];
    const WORKSPACES: &[&str] = &["schematic", "board"];
    const PLACEMENTS: &[&str] = &["here", "beside", "window"];
    const BOARD_GRIDS: &[&str] = &["off", "dots", "lines"];

    /// Optional, so one call can change any subset; a call with none changes nothing.
    const fn setting(name: &'static str, summary: &'static str, kind: Kind) -> Param {
        Param { name, summary, required: false, kind }
    }

    const CATALOG: &[WindowCommand] = &[
        WindowCommand {
            id: "app.update_pcb",
            title: "Update PCB from Schematic",
            summary: "Open the reviewed schematic-to-PCB update dialog from an addressed project pane. Board creation and legacy adoption remain explicit actions; opening never applies changes.",
            params: &[VIEW],
        },
        WindowCommand {
            id: "app.compare_board",
            title: "Compare Board",
            summary: "Compare the board in the addressed PCB Layout pane with an earlier copy of the project, which is only read. Opens the Compare boards card; inspect_editor reports the changes as `board.compare` once `busy` is false.",
            params: &[
                VIEW,
                Param {
                    name: "path",
                    summary: "Absolute path of the earlier project folder, entry file or archive",
                    required: true,
                    kind: Kind::Path,
                },
            ],
        },
        WindowCommand {
            id: "app.open_fabrication_package",
            title: "Open Fabrication Package",
            summary: "Start reading a PCBcraft fabrication ZIP in the addressed Manufacturing pane. Inspect the pane for the verified package or a read error.",
            params: &[VIEW, Param { name: "path", summary: "Absolute path of the fabrication ZIP", required: true, kind: Kind::Path }],
        },
        WindowCommand {
            id: "app.set_fabrication_layer",
            title: "Show Fabrication Layer",
            summary: "Show or hide one verified fabrication ZIP member in the addressed Manufacturing pane.",
            params: &[
                VIEW,
                Param { name: "filename", summary: "Exact ZIP member name from inspect_editor", required: true, kind: Kind::ZipMember },
                Param { name: "visible", summary: "Whether to plot this layer", required: true, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "app.set_workspace",
            title: "Choose Workspace",
            summary: "Choose a workspace in an addressed pane (default: focused main pane), here, beside it or in a native window. Definition sessions and project history remain independent.",
            params: &[
                Param {
                    name: "workspace",
                    summary: "Workspace to enter",
                    required: true,
                    kind: Kind::Choice(&[
                        "schematic",
                        "board",
                        "symbol_editor",
                        "footprint_editor",
                        "library",
                        "manufacturing",
                        "render",
                        "simulate",
                    ]),
                },
                Param { name: "view", summary: "Source pane; defaults to focused main pane", required: false, kind: Kind::View },
                Param { name: "placement", summary: "Where to open it", required: false, kind: Kind::Choice(PLACEMENTS) },
            ],
        },
        WindowCommand {
            id: "app.board_image",
            title: "Board Ray Tracing",
            summary: "Enable or disable live GPU ray tracing in a 3D render pane.",
            params: &[
                VIEW,
                Param { name: "action", summary: "Ray-tracing mode action", required: true, kind: Kind::Choice(&["render", "cancel", "preview"]) },
            ],
        },
        WindowCommand {
            id: "app.set_render_board",
            title: "Choose 3D Render Board",
            summary: "Show a board from the open project in the addressed 3D render pane. Layout and project history are unchanged.",
            params: &[VIEW, Param { name: "board", summary: "Physical board UUID from project inspection", required: true, kind: Kind::Name }],
        },
        WindowCommand {
            id: "app.preview_step",
            title: "Preview STEP Enclosure",
            summary: "Start showing a .step or .stp file as a temporary, read-only reference in the addressed 3D render pane, in board coordinates and the file's units. Replies with top-level `step_reference` (`view`, `request_id`, `pending: true`) even with `inspect: false` or when an oversized editor inspection is omitted (`inspection_omitted: true`). Poll `app.inspect_step` (with `inspect: false` for a compact reply, or `inspect_editor`) while `step_reference.request_id` matches and `pending` is true. A changed or missing ID means cancellation or supersession. For a matching completed request, check `error` first: a refused file keeps the reference already shown. No project edits.",
            params: &[
                VIEW,
                Param { name: "path", summary: "Absolute path of a .step or .stp file of at most 8 MiB", required: true, kind: Kind::Path },
                Param {
                    name: "y_up",
                    summary: "Turn the file's +Y to board +Z (default false: the file is already Z-up)",
                    required: false,
                    kind: Kind::Bool,
                },
            ],
        },
        WindowCommand {
            id: "app.inspect_step",
            title: "Inspect STEP Enclosure",
            summary: "Read the temporary STEP reference state for the addressed 3D render pane (`view`, `source`, `occurrences`, `bounds`, `request_id`, `pending`, `progress`, `error`) as top-level `step_reference`. Stays compact with `inspect: false` or when an oversized editor inspection is omitted (`inspection_omitted: true`). Read-only; no project edits.",
            params: &[VIEW],
        },
        WindowCommand {
            id: "app.clear_step",
            title: "Clear STEP Enclosure",
            summary: "Remove the temporary STEP reference from the addressed 3D render pane and cancel its pending import. No project edits.",
            params: &[VIEW],
        },
        WindowCommand {
            id: "app.library_source",
            title: "Manage Library Source",
            summary: "Run Library workspace source management. New/add/relocate open native pickers unless path names the folder; export uses a native picker; Delete requires the same folder/count confirmation as the GUI. Refresh with an explicit source needs no Library pane: omit view to reload that source's local folder from disk (a Git connection needs its pane). Refresh reloads in the background and replies when it starts; with wait: true it replies when the source has reloaded (up to 10 minutes), with library_source {source,name,state,symbols,footprints,models,parts,problems}, or fails with the load error. No project edits.",
            params: &[
                Param {
                    name: "view",
                    summary: "A Library workspace view ID from inspect_editor; required except for refresh with source",
                    required: false,
                    kind: Kind::View,
                },
                Param {
                    name: "action",
                    summary: "Source operation",
                    required: true,
                    kind: Kind::Choice(&["new", "add", "refresh", "relocate", "remove", "delete", "export", "git", "cancel_git"]),
                },
                Param { name: "source", summary: "Registration ID, defaults to selected source", required: false, kind: Kind::Name },
                Param {
                    name: "origin",
                    summary: "git: credential-free HTTPS URL or absolute repository path",
                    required: false,
                    kind: Kind::Text(1024),
                },
                Param {
                    name: "reference",
                    summary: "git: refs/heads/name or refs/tags/name; refresh fetches the same selection",
                    required: false,
                    kind: Kind::Text(256),
                },
                Param { name: "folder", summary: "git: optional relative native library subfolder", required: false, kind: Kind::Text(512) },
                Param {
                    name: "path",
                    summary: "Desktop only: absolute library folder for new, add or relocate, used instead of the picker; at most 4096 UTF-8 bytes. New, as the folder picker, makes an empty folder the library and refuses an occupied one",
                    required: false,
                    kind: Kind::LibraryFolderPath,
                },
                Param { name: "name", summary: "New with path: library name; defaults to the folder name", required: false, kind: Kind::Text(64) },
                Param {
                    name: "library_id",
                    summary: "New with path: library ID; defaults to one derived from the name as the form does",
                    required: false,
                    kind: Kind::Text(64),
                },
                Param {
                    name: "license",
                    summary: "New with path: SPDX license; defaults to the form's MIT OR Apache-2.0",
                    required: false,
                    kind: Kind::Text(128),
                },
                Param {
                    name: "wait",
                    summary: "Refresh of a registered local folder only (not git, cancel_git or a Git connection): reply when the source has reloaded, with its counts or the load error, instead of when the reload starts",
                    required: false,
                    kind: Kind::Bool,
                },
            ],
        },
        WindowCommand {
            id: "app.library_delete_part",
            title: "Delete Library Part",
            summary: "Prepare deletion of all revisions of a selected generic/orderable part in a writable folder. Inspect the token, then explicitly confirm; project pins and drawing dependencies are retained.",
            params: &[
                VIEW,
                Param {
                    name: "phase",
                    summary: "Prepare, confirm the reviewed token, or cancel without deleting",
                    required: false,
                    kind: Kind::Choice(&["prepare", "confirm", "cancel"]),
                },
                Param {
                    name: "token",
                    summary: "Exact confirmation token from inspect_editor.library_item_deletion",
                    required: false,
                    kind: Kind::Query,
                },
            ],
        },
        WindowCommand {
            id: "app.library_delete_symbol",
            title: "Delete Library Symbol",
            summary: "Prepare deletion of all revisions of a selected symbol in a writable folder. Parts in loaded libraries that use it block deletion; libraries that are not loaded cannot be checked. Inspect the token, then explicitly confirm; project pins, parts and footprints are retained.",
            params: &[
                VIEW,
                Param {
                    name: "phase",
                    summary: "Prepare, confirm the reviewed token, or cancel without deleting",
                    required: false,
                    kind: Kind::Choice(&["prepare", "confirm", "cancel"]),
                },
                Param {
                    name: "token",
                    summary: "Exact confirmation token from inspect_editor.library_item_deletion",
                    required: false,
                    kind: Kind::Query,
                },
            ],
        },
        WindowCommand {
            id: "app.library_delete_footprint",
            title: "Delete Library Footprint",
            summary: "Prepare deletion of all revisions of a selected footprint in a writable folder. Parts in loaded libraries whose packages use it block deletion; libraries that are not loaded cannot be checked. Inspect the token, then explicitly confirm; project pins, parts, symbols and library-relative assets are retained.",
            params: &[
                VIEW,
                Param {
                    name: "phase",
                    summary: "Prepare, confirm the reviewed token, or cancel without deleting",
                    required: false,
                    kind: Kind::Choice(&["prepare", "confirm", "cancel"]),
                },
                Param {
                    name: "token",
                    summary: "Exact confirmation token from inspect_editor.library_item_deletion",
                    required: false,
                    kind: Kind::Query,
                },
            ],
        },
        WindowCommand {
            id: "app.library_document_browse",
            title: "Browse Library Beside Document",
            summary: "Show Parts Library beside the symbol or footprint document in a pane and select that document's item when a loaded source holds it. Reuses a Parts Library pane in the same window; the document and its edits stay in place.",
            params: &[VIEW],
        },
        WindowCommand {
            id: "app.library_browse",
            title: "Browse Library",
            summary: "Browse registered sources or exact project pins without changing project revision/history. Inspect its selection through inspect_editor.",
            params: &[
                VIEW,
                Param {
                    name: "scope",
                    summary: "Browse sources or the current project's pinned definitions",
                    required: false,
                    kind: Kind::Choice(&["sources", "project"]),
                },
                Param {
                    name: "library",
                    summary: "Project collection ID, project-only, or empty for all; requires project scope",
                    required: false,
                    kind: Kind::Query,
                },
                Param { name: "source", summary: "Registration ID", required: false, kind: Kind::Name },
                Param {
                    name: "tree_action",
                    summary: "Expand or collapse all Browser branches without changing selection",
                    required: false,
                    kind: Kind::Choice(&["expand_all", "collapse_all"]),
                },
                Param {
                    name: "browser_width",
                    summary: "Requested Browser width in logical points; compact hosts retain it for wider layouts",
                    required: false,
                    kind: Kind::Integer { min: 180, max: 640, step: 1 },
                },
                Param { name: "query", summary: "Search text; empty clears it", required: false, kind: Kind::Query },
                Param {
                    name: "preview_width",
                    summary: "Preferred docked Preview column width in logical points",
                    required: false,
                    kind: Kind::Integer { min: 240, max: 65535, step: 1 },
                },
                Param {
                    name: "type",
                    summary: "0 all, 1 symbols, 2 footprints, 3 generic parts, 4 orderable parts, 5 3D models",
                    required: false,
                    kind: Kind::Integer { min: 0, max: 5, step: 1 },
                },
                Param { name: "item", summary: "Item ID within selected source and Type", required: false, kind: Kind::Name },
                Param {
                    name: "definition_revision",
                    summary: "Exact published revision; requires item, defaults to latest",
                    required: false,
                    kind: Kind::Integer { min: 1, max: u32::MAX as i64, step: 1 },
                },
                Param {
                    name: "preview",
                    summary: "Independent read-only geometry camera",
                    required: false,
                    kind: Kind::Choice(&["symbol", "footprint"]),
                },
                setting("fit", "Reset the selected preview camera", Kind::Bool),
                setting("zoom_percent", "Preview zoom relative to Fit", Kind::Integer { min: 25, max: 1600, step: 1 }),
                setting("pan_x", "Preview horizontal offset in logical points; requires pan_y", Kind::Integer { min: -100000, max: 100000, step: 1 }),
                setting("pan_y", "Preview vertical offset in logical points; requires pan_x", Kind::Integer { min: -100000, max: 100000, step: 1 }),
            ],
        },
        WindowCommand {
            id: "app.part_new",
            title: "New Generic Part",
            summary: "Open a session-only generic part document inside Parts Library, optionally from an exact published symbol.",
            params: &[Param { name: "symbol", summary: "Exact symbol reference", required: false, kind: Kind::PartReference }],
        },
        WindowCommand {
            id: "app.part_orderable",
            title: "Add Orderable Part",
            summary: "Create an orderable draft for an exact resolved published generic part with a package.",
            params: &[Param { name: "part", summary: "Exact published generic part", required: true, kind: Kind::PartReference }],
        },
        WindowCommand {
            id: "app.part_edit",
            title: "Edit Part Document",
            summary: "Replace a captured native part draft through the revision-checked engine session; publication validates complete mappings.",
            params: &[
                Param { name: "document", summary: "Part document ID from inspection", required: true, kind: Kind::LibraryDocument },
                Param { name: "expected_revision", summary: "Current part document revision", required: true, kind: Kind::LibraryRevision },
                Param { name: "record", summary: "Native part or manufacturer draft", required: true, kind: Kind::PartRecord },
            ],
        },
        WindowCommand {
            id: "app.part_pin_map",
            title: "Review Part Pin Map",
            summary: "Review a package pad remap. Preview the change, apply the reviewed edit in one step, or cancel the preview.",
            params: &[
                Param { name: "document", summary: "Part document ID", required: true, kind: Kind::LibraryDocument },
                Param { name: "expected_revision", summary: "Captured document revision", required: true, kind: Kind::LibraryRevision },
                Param { name: "action", summary: "Preview, apply or cancel", required: true, kind: Kind::Choice(&["preview", "apply", "cancel"]) },
                Param {
                    name: "edit",
                    summary: "Exact package and pad edit, required for preview and apply",
                    required: false,
                    kind: Kind::PinMapEdit,
                },
            ],
        },
        WindowCommand {
            id: "app.part_reference",
            title: "Choose Part Reference",
            summary: "Choose an exact loaded definition for a captured part association, clearing only values the changed field owns.",
            params: &[
                Param { name: "document", summary: "Part document ID", required: true, kind: Kind::LibraryDocument },
                Param { name: "expected_revision", summary: "Captured document revision", required: true, kind: Kind::LibraryRevision },
                Param {
                    name: "field",
                    summary: "Native association field, including a stable package ID for footprints",
                    required: true,
                    kind: Kind::PartReferenceField,
                },
                Param {
                    name: "reference",
                    summary: "Exact native reference; omit to clear a symbol or category",
                    required: false,
                    kind: Kind::PartReference,
                },
            ],
        },
        WindowCommand {
            id: "app.part_history",
            title: "Part Document History",
            summary: "Undo or redo a captured part document edit independently of the project.",
            params: &[
                Param { name: "document", summary: "Part document ID", required: true, kind: Kind::LibraryDocument },
                Param { name: "expected_revision", summary: "Current document revision", required: true, kind: Kind::LibraryRevision },
                Param { name: "redo", summary: "Redo instead of Undo", required: false, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "app.part_focus",
            title: "Focus Part Document",
            summary: "Resume a retained part document in the existing Parts Library workspace.",
            params: &[Param { name: "document", summary: "Part document ID", required: true, kind: Kind::LibraryDocument }],
        },
        WindowCommand {
            id: "app.library_new",
            title: "New Library Item",
            summary: "Create an independent symbol or footprint definition workspace without editing project instances.",
            params: &[Param { name: "kind", summary: "Definition kind", required: true, kind: Kind::Choice(&["symbol", "footprint"]) }],
        },
        WindowCommand {
            id: "app.library_catalog_edit",
            title: "Open Published Library Item",
            summary: "Edit the selected symbol or footprint in a Parts Library pane; copy creates a derivative identity.",
            params: &[
                VIEW,
                Param { name: "copy", summary: "Create a copy instead of retaining the published address", required: false, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "app.library_publish",
            title: "Publish Library Item",
            summary: "Publish a captured editor draft to a registered writable native source. No arbitrary filesystem paths; host confirmation binds its identity.",
            params: &[
                Param { name: "document", summary: "Runtime library document ID", required: true, kind: Kind::LibraryDocument },
                Param { name: "expected_revision", summary: "Current authoring document revision", required: true, kind: Kind::LibraryRevision },
                Param { name: "source", summary: "Registered writable destination source ID", required: true, kind: Kind::Name },
                Param {
                    name: "allow_older",
                    summary: "Confirm publishing an older edit may omit intervening changes",
                    required: false,
                    kind: Kind::Bool,
                },
                Param {
                    name: "copy",
                    summary: "Publish under a new item identity; a different library always creates a copy",
                    required: false,
                    kind: Kind::Bool,
                },
            ],
        },
        WindowCommand {
            id: "app.library_import_model",
            title: "Import 3D Model",
            summary: "Import a STEP file from a local path into a registered writable native source as a model record plus its geometry file. The file is read and checked off the editor loop. By default the reply returns once the import starts and the result arrives later in library_editors.notice and publication; with wait: true the reply waits for the import (up to 10 minutes) and returns model_import {state:\"saved\", model {source,library,id,revision,name,sha256,size_bytes}, notice}, or fails with the refusal.",
            params: &[
                Param { name: "source", summary: "Registered writable destination source ID", required: true, kind: Kind::Name },
                Param { name: "path", summary: "Absolute path of a .step or .stp file of at most 64 MiB", required: true, kind: Kind::Path },
                Param { name: "metadata", summary: "Model record metadata", required: true, kind: Kind::ModelMetadata },
                Param {
                    name: "base_revision",
                    summary: "Latest revision of this model ID the import is based on",
                    required: false,
                    kind: Kind::Integer { min: 1, max: u32::MAX as i64, step: 1 },
                },
                Param { name: "allow_older", summary: "Confirm importing without basing on the latest revision", required: false, kind: Kind::Bool },
                Param {
                    name: "wait",
                    summary: "Reply when the import has finished, with the saved model's id, revision and sha256 or the refusal, instead of when it starts",
                    required: false,
                    kind: Kind::Bool,
                },
            ],
        },
        WindowCommand {
            id: "app.library_verify_model_import",
            title: "Verify 3D Model Import",
            summary: "Verify the unconfirmed 3D model import in library_editors.publication: write or confirm that same captured revision, never another. Other imports are refused until it is verified.",
            params: &[],
        },
        WindowCommand {
            id: "app.library_import_kicad_symbols",
            title: "Import KiCad Symbols",
            summary: "Import chosen symbols of a KiCad symbol library from a local path into a registered writable native source, each as revision 1 of a new native symbol that records its KiCad file, name and content revision. A symbol the destination already holds is reported as available when its content is the same and skipped as different otherwise; copy_as imports it under a new ID instead. Existing symbols never get a new revision. The library is read off the editor loop; the summary arrives in library_editors.publication.kicad_import. While a symbol of an earlier import is unconfirmed, the call, dry run or not, only verifies it without writing: it is confirmed when its record holds the captured bytes and released otherwise.",
            params: &[
                Param { name: "source", summary: "Registered writable destination source ID", required: true, kind: Kind::Name },
                Param {
                    name: "path",
                    summary: "Absolute path of a .kicad_sym file or .kicad_symdir folder; a .kicad_sym file inside a .kicad_symdir folder selects the whole folder",
                    required: true,
                    kind: Kind::Path,
                },
                Param {
                    name: "symbols",
                    summary: "The symbols to import by KiCad name, each with an optional copy_as native ID",
                    required: true,
                    kind: Kind::KicadSymbols,
                },
                Param { name: "dry_run", summary: "Only report what the import would do; write nothing", required: false, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "app.library_copy",
            title: "Copy Library Draft",
            summary: "Create a derivative draft under a fresh item identity using the same editor Edit copy action.",
            params: &[Param { name: "document", summary: "Runtime library document ID", required: true, kind: Kind::LibraryDocument }],
        },
        WindowCommand {
            id: "app.library_apply_local_footprint",
            title: "Apply Local Footprint Variant",
            summary: "Apply a forked footprint draft to its part instance. Runs in one project undo step and returns to the layout.",
            params: &[
                Param { name: "document", summary: "Runtime library document ID", required: true, kind: Kind::LibraryDocument },
                Param { name: "expected_revision", summary: "Current authoring document revision", required: true, kind: Kind::LibraryRevision },
            ],
        },
        WindowCommand {
            id: "app.library_apply_local_symbol",
            title: "Apply Local Symbol Variant",
            summary: "Apply a forked symbol draft to its part instances. Runs in one project undo step and returns to the schematic.",
            params: &[
                Param { name: "document", summary: "Runtime library document ID", required: true, kind: Kind::LibraryDocument },
                Param { name: "expected_revision", summary: "Current authoring document revision", required: true, kind: Kind::LibraryRevision },
            ],
        },
        WindowCommand {
            id: "app.library_fork_selected",
            title: "Edit Definition Copy",
            summary: "Fork the focused symbol or footprint selection under a new identity, leaving its source and project instances unchanged. A symbol copy can apply to the selected part instances.",
            params: &[VIEW, Param { name: "kind", summary: "Definition kind", required: true, kind: Kind::Choice(&["symbol", "footprint"]) }],
        },
        WindowCommand {
            id: "app.library_edit_selected",
            title: "Edit Library Item of Selection",
            summary: "Open the library item pinned by the view's single selected symbol or footprint beside that view, at the pinned revision. An already open item is shown with its edits kept, and a changed document it replaces stays open. Refuses read-only, missing and conflicting items; the project does not change.",
            params: &[VIEW, Param { name: "kind", summary: "Definition kind", required: true, kind: Kind::Choice(&["symbol", "footprint"]) }],
        },
        WindowCommand {
            id: "app.library_edit",
            title: "Edit Library Item",
            summary: "Apply or dry-run one revision-checked authoring transaction on a library document, with its own undo history.",
            params: &[
                Param { name: "document", summary: "Runtime library document ID", required: true, kind: Kind::LibraryDocument },
                Param {
                    name: "expected_revision",
                    summary: "Library document revision from inspection",
                    required: true,
                    kind: Kind::LibraryRevision,
                },
                Param { name: "action", summary: "Typed authoring Action", required: true, kind: Kind::LibraryAction },
                Param {
                    name: "dry_run",
                    summary: "Validate and record the change summary without mutating the document",
                    required: false,
                    kind: Kind::Bool,
                },
            ],
        },
        WindowCommand {
            id: "app.library_pin_remap",
            title: "Review Symbol Pin Remap",
            summary: "Preview placed nets, then apply a remap with the captured token in one library-only undo step; an unchanged map is a no-op, cancel changes nothing.",
            params: &[
                Param { name: "document", summary: "Canonical decimal runtime symbol document ID string", required: true, kind: Kind::RemapRuntime },
                Param {
                    name: "expected_revision",
                    summary: "Canonical decimal library runtime revision string captured by the review",
                    required: true,
                    kind: Kind::RemapRuntime,
                },
                Param {
                    name: "phase",
                    summary: "Preview explicit correspondences, apply the reviewed token, or cancel it",
                    required: true,
                    kind: Kind::Choice(&["preview", "apply", "cancel"]),
                },
                Param {
                    name: "pins",
                    summary: "Explicit unit/object to new terminal correspondences; preview only",
                    required: false,
                    kind: Kind::PinRemaps,
                },
                Param {
                    name: "token",
                    summary: "Positive canonical decimal review token string; apply/cancel only",
                    required: false,
                    kind: Kind::RemapToken,
                },
            ],
        },
        WindowCommand {
            id: "app.library_focus",
            title: "Focus Library Workspace",
            summary: "Focus an open library document; omit document to return to the project, keeping library edits.",
            params: &[Param {
                name: "document",
                summary: "Runtime library document ID; omit for project",
                required: false,
                kind: Kind::LibraryDocument,
            }],
        },
        WindowCommand {
            id: "app.library_view",
            title: "Library View",
            summary: "Select a library primitive or definition metadata and navigate its canvas without changing data or history.",
            params: &[
                Param { name: "document", summary: "Runtime library document ID", required: true, kind: Kind::LibraryDocument },
                Param { name: "view", summary: "Definition pane ID; defaults to its current presentation", required: false, kind: Kind::View },
                Param { name: "selected", summary: "Stable primitive ID from library inspection", required: false, kind: Kind::LibraryPrimitive },
                Param {
                    name: "selected_objects",
                    summary: "Stable IDs for group selection; cannot combine with selected/definition",
                    required: false,
                    kind: Kind::PrimitiveIds,
                },
                Param { name: "definition", summary: "Select definition metadata instead of a primitive", required: false, kind: Kind::Bool },
                Param { name: "fit", summary: "Fit the definition", required: false, kind: Kind::Bool },
                Param { name: "ribbon_tab", summary: "Authoring ribbon tab", required: false, kind: Kind::Choice(&["draw", "library", "view"]) },
                Param { name: "browser", summary: "Whether the definition Browser is visible", required: false, kind: Kind::Bool },
                Param { name: "properties", summary: "Whether compact Properties is visible", required: false, kind: Kind::Bool },
                Param {
                    name: "zoom_percent",
                    summary: "Definition detail zoom percentage",
                    required: false,
                    kind: Kind::Integer { min: 1, max: (MAX_ZOOM * 100.) as i64, step: 1 },
                },
                Param { name: "center", summary: "Center in definition nanometres", required: false, kind: Kind::Point },
                Param {
                    name: "grid_spacing_nm",
                    summary: "Grid spacing offered by this editor, in nanometres",
                    required: false,
                    kind: Kind::Integer { min: 25_000, max: 1_270_000, step: 1 },
                },
            ],
        },
        WindowCommand {
            id: "app.library_close",
            title: "Close Library Item",
            summary: "Close an addressed library document. Unsaved fields or edits require an explicit discard; running file jobs prevent closing.",
            params: &[
                Param { name: "document", summary: "Runtime library document ID", required: true, kind: Kind::LibraryDocument },
                Param { name: "discard", summary: "Explicitly discard unsaved library edits", required: false, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "app.library_open",
            title: "Open Library Item",
            summary: "Open the library item picker; bounded input opens a new document and never replaces unsaved work.",
            params: &[],
        },
        WindowCommand {
            id: "app.library_save",
            title: "Save Library Copy",
            summary: "Choose a new destination for the captured library document. Export writes its native definition; browser downloads do not confirm durable saving.",
            params: &[
                Param { name: "document", summary: "Runtime library document ID", required: true, kind: Kind::LibraryDocument },
                Param { name: "export", summary: "Export native definition rather than editable item", required: false, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "view.open_sheet",
            title: "Open Sheet",
            summary: "Open an explicitly addressed sheet in this pane, as its Browser row does. Other panes retain their targets.",
            params: &[VIEW, Param { name: "sheet", summary: "Sheet UUID from project inspection", required: true, kind: Kind::Object }],
        },
        WindowCommand {
            id: "view.focus",
            title: "Focus View",
            summary: "Make the view its window's focused pane, as clicking its sheet tab does.",
            params: &[VIEW],
        },
        WindowCommand {
            id: "view.split",
            title: "Split",
            summary: "Split or unsplit the view's window, as View › Split does. The view becomes its window's focused pane; unsplitting keeps it.",
            params: &[VIEW, Param { name: "split", summary: "Whether the window shows several panes", required: true, kind: Kind::Bool }],
        },
        WindowCommand {
            id: "view.reorder",
            title: "Move Pane",
            summary: "Move a pane to another pane's position in its window, shifting the panes between and keeping dividers and cameras.",
            params: &[
                VIEW,
                Param { name: "target", summary: "View ID of the destination pane in the same window", required: true, kind: Kind::View },
            ],
        },
        WindowCommand {
            id: "view.open_beside",
            title: "Open Beside",
            summary: "Open another view of the source document inside a destination pane, retaining the original panes. Defaults to splitting the source pane; an optional side fixes the direction.",
            params: &[
                VIEW,
                Param { name: "beside", summary: "Destination pane; defaults to the source pane", required: false, kind: Kind::View },
                Param { name: "side", summary: "New view's split edge", required: false, kind: Kind::Choice(&["left", "right", "top", "bottom"]) },
            ],
        },
        WindowCommand { id: "view.close", title: "Close View", summary: "Close the view. The main window always keeps one view.", params: &[VIEW] },
        WindowCommand {
            id: "view.open_window",
            title: "New Window",
            summary: "Open a new window with the view's window panes, split and cameras, focused on `view`'s pane, or the focused pane when `view` is a cached document. Each pane is an independent view of its document.",
            params: &[VIEW],
        },
        WindowCommand {
            id: "view.detach",
            title: "Detach View",
            summary: "Move the view into its own editor window. Detaching the main window's only view leaves another view behind.",
            params: &[VIEW],
        },
        WindowCommand {
            id: "view.dock",
            title: "Dock View",
            summary: "Move a pane and its cached documents to another pane. An explicit side selects left/right/top/bottom within or across windows; otherwise docking uses adaptive placement in another window. Defaults to the main window's focused pane.",
            params: &[
                VIEW,
                Param { name: "beside", summary: "Destination view ID in this application instance", required: false, kind: Kind::View },
                Param {
                    name: "scope",
                    summary: "Split a pane (default) or the full window; window scope requires beside and side",
                    required: false,
                    kind: Kind::Choice(&["pane", "window"]),
                },
                Param {
                    name: "side",
                    summary: "Explicit split edge; requires beside",
                    required: false,
                    kind: Kind::Choice(&["left", "right", "top", "bottom"]),
                },
            ],
        },
        WindowCommand {
            id: "view.fit",
            title: "Fit",
            summary: "Fit all content on the view's next paint. In 3D Render, keep the orbit camera's orientation and fit the board.",
            params: &[VIEW],
        },
        WindowCommand {
            id: crate::keymap::VIEW_PAN_MODE,
            title: "Pan Mode",
            summary: "Toggle or set pointer-motion Pan Mode on the addressed view.",
            params: &[VIEW, Param { name: "on", summary: "Turn Pan Mode on or off; omit to toggle", required: false, kind: Kind::Bool }],
        },
        WindowCommand {
            id: crate::keymap::VIEW_ORBIT_MODE,
            title: "Orbit Mode",
            summary: "Toggle or set pointer-motion Orbit Mode on the addressed view (no-op on 2D canvases).",
            params: &[VIEW, Param { name: "on", summary: "Turn Orbit Mode on or off; omit to toggle", required: false, kind: Kind::Bool }],
        },
        WindowCommand {
            id: crate::keymap::VIEW_ZOOM_MODE,
            title: "Zoom Mode",
            summary: "Toggle or set pointer-motion Zoom Mode on the addressed view.",
            params: &[VIEW, Param { name: "on", summary: "Turn Zoom Mode on or off; omit to toggle", required: false, kind: Kind::Bool }],
        },
        WindowCommand {
            id: "view.set_render_orientation",
            title: "Orient 3D Render",
            summary: "Set the addressed 3D Render pane's compass orientation. The project and other panes stay unchanged.",
            params: &[
                VIEW,
                Param {
                    name: "orientation",
                    summary: "Compass orientation",
                    required: true,
                    kind: Kind::Choice(&["isometric", "top", "bottom", "front", "back", "left", "right"]),
                },
            ],
        },
        WindowCommand {
            id: "view.set_render_card",
            title: "Set 3D Render Card",
            summary: "Collapse or expand a card in the addressed 3D Render pane.",
            params: &[
                VIEW,
                Param {
                    name: "card",
                    summary: "Render pane card",
                    required: true,
                    kind: Kind::Choice(&["browser", "layers", "visibility_filters", "models"]),
                },
                Param { name: "collapsed", summary: "Whether the card is collapsed", required: true, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "view.set_render_opacity",
            title: "Set 3D Render Opacity",
            summary: "Set the opacity of one layer or geometry category in a 3D Render pane. Layer and category percentages multiply.",
            params: &[
                VIEW,
                Param {
                    name: "filter",
                    summary: "Geometry category instead of a layer",
                    required: false,
                    kind: Kind::Choice(&["substrate", "tracks", "pours", "smd", "through_hole", "vias", "plating", "components"]),
                },
                Param { name: "layer", summary: "Renderable layer UUID instead of a category", required: false, kind: Kind::Object },
                Param {
                    name: "percent",
                    summary: "Opacity from transparent to opaque",
                    required: true,
                    kind: Kind::Integer { min: 0, max: 100, step: 1 },
                },
            ],
        },
        WindowCommand {
            id: "view.set_render_visibility",
            title: "Set 3D Render Visibility Filter",
            summary: "Apply a visibility filter or the layout copper color option in the addressed 3D Render pane.",
            params: &[
                VIEW,
                Param {
                    name: "filter",
                    summary: "Render pane visibility filter",
                    required: true,
                    kind: Kind::Choice(&[
                        "substrate",
                        "tracks",
                        "pours",
                        "smd",
                        "through_hole",
                        "vias",
                        "components",
                        "plating",
                        "layout_copper_colors",
                    ]),
                },
                Param { name: "visible", summary: "Whether to show the category or use layout colors", required: true, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "view.zoom_to_selection",
            title: "Zoom to Selection",
            summary: "Zoom and pan so selected schematic or board objects fill the view, clear of the visible panels. In a 3D render pane, frame the parts it highlights. Fails when nothing in the view is selected.",
            params: &[VIEW],
        },
        WindowCommand {
            id: "view.reveal_counterpart",
            title: "Reveal Highlighted Counterpart",
            summary: "Pan a schematic or PCB view to the counterpart it highlights from another view's selection, inspected pin or pad, or report row, as Analyze › Reveal highlighted counterpart does. Keeps the zoom, focus, selections and history. A schematic view may show the first sheet with a match as another view ID, which the addressed view's `displayed_view` in `inspect_editor` then names. A cached document's ID addresses the document its pane displays. Nothing moves when the view highlights no counterpart; an inspected pin or pad without one reports its state in `message`.",
            params: &[VIEW],
        },
        WindowCommand {
            id: "view.center",
            title: "Center View",
            summary: "Pan a 2D canvas so a document point is at the middle of the uncovered canvas, keeping the zoom.",
            params: &[VIEW, Param { name: "at", summary: "The point to center on", required: true, kind: Kind::Point }],
        },
        WindowCommand {
            id: "view.zoom",
            title: "Zoom",
            summary: "Zoom a 2D canvas about its view center within the shared editor range.",
            params: &[
                VIEW,
                Param {
                    name: "zoom_percent",
                    summary: "The zoom in percent",
                    required: true,
                    kind: Kind::Integer { min: 1, max: (MAX_ZOOM * 100.0) as i64, step: 1 },
                },
            ],
        },
        WindowCommand {
            id: "view.set_grid",
            title: "Grid Spacing",
            summary: "Set the view's snap grid spacing, snapping or both, as the status bar's grid menu does. Later views start from them.",
            params: &[
                VIEW,
                Param {
                    name: "spacing_nm",
                    summary: "The spacing in nanometres (50 mil is 1270000)",
                    required: false,
                    kind: Kind::Integer { min: *grid::SPACING_RANGE_NM.start(), max: *grid::SPACING_RANGE_NM.end(), step: 1 },
                },
                Param {
                    name: "snap",
                    summary: "Snap placement and drags to the grid; false places at the exact pointer position",
                    required: false,
                    kind: Kind::Bool,
                },
            ],
        },
        WindowCommand {
            id: "view.navigate_layer",
            title: "Navigate Layers",
            summary: "Choose the next/previous layer in picker order, or front/back copper, as the PCB shortcuts do. Wraps across technical/hidden layers without changing visibility or document history.",
            params: &[
                VIEW,
                Param {
                    name: "direction",
                    summary: "next, previous, front or back",
                    required: true,
                    kind: Kind::Choice(&["next", "previous", "front", "back"]),
                },
            ],
        },
        WindowCommand {
            id: "view.set_layer",
            title: "Layer",
            summary: "Activate or show/hide a PCB Layout layer, or show/hide a board layer in 3D Render. Changes only the addressed view.",
            params: &[
                VIEW,
                Param { name: "layer", summary: "Layer UUID on this view's board", required: true, kind: Kind::Object },
                Param { name: "active", summary: "Make this the active drawing layer", required: false, kind: Kind::Bool },
                Param { name: "visible", summary: "Show or hide this layer", required: false, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "view.set_ratsnest_visibility",
            title: "Ratsnest Visibility",
            summary: "Show or hide accepted logical connections in this PCB view, without changing project data or undo.",
            params: &[VIEW, Param { name: "visible", summary: "Show accepted connections", required: true, kind: Kind::Bool }],
        },
        WindowCommand {
            id: "view.set_ratsnest_net",
            title: "Net Ratsnest",
            summary: "Hide or show one persistent net's airwires in this PCB view, show only that net's, or show every net's again, as the Net Inspector and board context menu do. DRC, copper and connectivity are unchanged; no project data or undo.",
            params: &[
                VIEW,
                Param {
                    name: "action",
                    summary: "hide, show, only (hide every other net) or all (clear the filter)",
                    required: true,
                    kind: Kind::Choice(&["hide", "show", "only", "all"]),
                },
                Param {
                    name: "net",
                    summary: "Persistent net UUID on the view's board; required except for all",
                    required: false,
                    kind: Kind::Object,
                },
            ],
        },
        WindowCommand {
            id: "view.set_ratsnest_class",
            title: "Net Class Ratsnest Visibility",
            summary: "Hide or show one net class's ratsnest lines in this PCB view, show only that class's, or show every class's again while keeping per-class colors. DRC, copper and connectivity are unchanged; no project data or undo.",
            params: &[
                VIEW,
                Param {
                    name: "action",
                    summary: "hide, show, only (hide every other net class) or all (clear the class visibility filter)",
                    required: true,
                    kind: Kind::Choice(&["hide", "show", "only", "all"]),
                },
                Param {
                    name: "class",
                    summary: "Defined net-class UUID in this project; required except for all",
                    required: false,
                    kind: Kind::Object,
                },
            ],
        },
        WindowCommand {
            id: "view.set_ratsnest_class_color",
            title: "Net Class Ratsnest Color",
            summary: "Set or reset one net class's ratsnest color in this PCB view, stored in the view setup separate from design data. DRC, copper and undo are unchanged.",
            params: &[
                VIEW,
                Param { name: "class", summary: "Defined net-class UUID in this project", required: true, kind: Kind::Object },
                Param { name: "color", summary: "Opaque #RRGGBB or null to use the default ratsnest color", required: true, kind: Kind::Color },
            ],
        },
        WindowCommand {
            id: "view.set_net_names_visibility",
            title: "Show Net Names",
            summary: "Show pad, via and track net names in this PCB view without changing document history.",
            params: &[VIEW, Param { name: "visible", summary: "Show copper net names", required: true, kind: Kind::Bool }],
        },
        WindowCommand {
            id: "view.set_net_colors_visibility",
            title: "Show Net Colors",
            summary: "Show personal net colors or the physical layer palette in one PCB view.",
            params: &[VIEW, Param { name: "visible", summary: "Use personal net colors", required: true, kind: Kind::Bool }],
        },
        WindowCommand {
            id: "view.set_relation_visibility",
            title: "Dimension and Relation Visibility",
            summary: "Show or hide the board's placement dimensions, alignment relations or both in one PCB view, as View > Display does. Project data and undo are unchanged.",
            params: &[
                VIEW,
                Param { name: "dimensions", summary: "Show placement dimensions", required: false, kind: Kind::Bool },
                Param { name: "relations", summary: "Show alignment relations", required: false, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "view.set_test_point_visibility",
            title: "Show Test Points",
            summary: "Show or hide the rings round marked test points in one PCB view, as View > Display does. Project data and undo are unchanged.",
            params: &[VIEW, Param { name: "visible", summary: "Ring marked pads and vias", required: true, kind: Kind::Bool }],
        },
        WindowCommand {
            id: "view.set_dim_inactive_layers",
            title: "Dim Inactive Layers",
            summary: "Dim copper that is not on the active layer in one PCB view, as the Layers card does. Dimmed copper stays visible and selectable; project data and undo are unchanged.",
            params: &[VIEW, Param { name: "dim", summary: "Dim copper off the active layer", required: true, kind: Kind::Bool }],
        },
        WindowCommand {
            id: "view.set_force_vectors",
            title: "Force Vectors",
            summary: "Show or hide force vectors in one PCB view. Draws an arrow from each footprint to where its connections would be shortest, as the Layers card does; advice only, project data and undo are unchanged.",
            params: &[VIEW, Param { name: "visible", summary: "Draw force vectors", required: true, kind: Kind::Bool }],
        },
        WindowCommand {
            id: "view.set_net_color",
            title: "Net Color",
            summary: "Set or reset a personal color for an active persistent net's zones and connected copper on a board.",
            params: &[
                VIEW,
                Param { name: "net", summary: "Active persistent net UUID on the view's board", required: true, kind: Kind::Object },
                Param { name: "color", summary: "Opaque #RRGGBB or null to use the layer palette", required: true, kind: Kind::Color },
            ],
        },
        WindowCommand {
            id: "view.set_board_flipped",
            title: "Flip Board View",
            summary: "View the board from below or above in this PCB view, as Design › Flip view does. Keeps the centered point and zoom; changes no project data or undo history.",
            params: &[VIEW, Param { name: "flipped", summary: "Show the board from below", required: true, kind: Kind::Bool }],
        },
        WindowCommand {
            id: "view.set_layer_color",
            title: "Layer Color",
            summary: "Set or reset a board's personal layer color, through the same handler as its swatch. Shared by every view of that board and saved locally. Changes are undoable in the editor.",
            params: &[
                VIEW,
                Param { name: "layer", summary: "Layer UUID on the view's board", required: true, kind: Kind::Object },
                Param { name: "color", summary: "Opaque #RRGGBB or null to reset", required: true, kind: Kind::Color },
            ],
        },
        WindowCommand {
            id: "view.set_layer_visibility",
            title: "Layer Visibility",
            summary: "Show all layers or isolate the active layer, as the Layers card does. Changes only the addressed board view and cancels unfinished drawing.",
            params: &[
                VIEW,
                Param {
                    name: "mode",
                    summary: "all shows every layer; active reveals only the active layer",
                    required: true,
                    kind: Kind::Choice(&["all", "active"]),
                },
            ],
        },
        WindowCommand {
            id: "view.apply_preset",
            title: "Apply View Preset",
            summary: "Apply a built-in or saved view preset to one board view, as Layers › View presets does: layer visibility and, for a saved one, its overlays, selection filters and active layer. Names are in inspect_editor.view_presets. Changes no project data or undo history.",
            params: &[VIEW, Param { name: "preset", summary: "The preset's name, ignoring case", required: true, kind: Kind::Name }],
        },
        WindowCommand {
            id: "view.save_preset",
            title: "Save View Preset",
            summary: "Save what one board view shows as a named view preset in the person's settings, as Save this view does. An existing saved preset is refused unless replace is true. Up to 32.",
            params: &[
                VIEW,
                Param { name: "name", summary: "Its name, unique ignoring case", required: true, kind: Kind::Name },
                Param { name: "replace", summary: "Replace the saved preset that has this name", required: false, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "view.rename_preset",
            title: "Rename View Preset",
            summary: "Rename a saved view preset. Built-in presets cannot be renamed.",
            params: &[
                Param { name: "preset", summary: "The saved preset's current name", required: true, kind: Kind::Name },
                Param { name: "name", summary: "Its new name, unique ignoring case", required: true, kind: Kind::Name },
            ],
        },
        WindowCommand {
            id: "view.delete_preset",
            title: "Delete View Preset",
            summary: "Delete a saved view preset. Views that show it stay as they are. This can't be undone.",
            params: &[Param { name: "preset", summary: "The saved preset's name", required: true, kind: Kind::Name }],
        },
        WindowCommand {
            id: "view.set_panel_position",
            title: "Panel Position",
            summary: "Float or dock Browser, Layers, Properties, Selection filters, Net Inspector, Comments or Pour Inspector in this view.",
            params: &[
                VIEW,
                Param {
                    name: "panel",
                    summary: "Which contextual card",
                    required: true,
                    kind: Kind::Choice(&[
                        "layers",
                        "properties",
                        "selection_filters",
                        "preview",
                        "net_inspector",
                        "comments",
                        "pour_inspector",
                        "browser",
                    ]),
                },
                Param { name: "position", summary: "Edge anchor or floating", required: true, kind: Kind::Choice(&["left", "right", "floating"]) },
                setting("x", "Floating offset from the canvas left, in logical points", Kind::Integer { min: -100000, max: 100000, step: 1 }),
                setting("y", "Floating offset from the canvas top, in logical points", Kind::Integer { min: -100000, max: 100000, step: 1 }),
                setting(
                    "width",
                    "Floating Browser, Library Preview or inspector width; requires height",
                    Kind::Integer { min: 1, max: 100000, step: 1 },
                ),
                setting(
                    "height",
                    "Floating Browser, Library Preview or inspector height; requires width",
                    Kind::Integer { min: 1, max: 100000, step: 1 },
                ),
            ],
        },
        WindowCommand {
            id: "view.set_selection_filters",
            title: "Selection Filters",
            summary: "Change a project view's selection filters or collapse its filter card. Unsupported workspace categories are refused; document data and history stay unchanged.",
            params: &[
                VIEW,
                setting("symbols", "Select schematic symbols", Kind::Bool),
                setting("pins", "Inspect individual schematic pins", Kind::Bool),
                setting("pads", "Inspect individual PCB pads", Kind::Bool),
                setting("wires", "Select schematic wires", Kind::Bool),
                setting("sheets", "Select hierarchical sheet symbols", Kind::Bool),
                setting("labels", "Select hierarchical labels", Kind::Bool),
                setting("no_connects", "Select no-connect markers", Kind::Bool),
                setting("footprints", "Select board footprints", Kind::Bool),
                setting("include_locked", "Include locked footprints, tracks and vias in selection", Kind::Bool),
                setting("tracks", "Select board tracks", Kind::Bool),
                setting("vias", "Select board vias", Kind::Bool),
                setting("graphics", "Select board graphics, or schematic lines and rectangles", Kind::Bool),
                setting("collapsed", "Collapse the filter card", Kind::Bool),
                setting("open", "Show the filter card", Kind::Bool),
            ],
        },
        WindowCommand {
            id: "view.go_to_part_or_pin",
            title: "Go to Part or Pin",
            summary: "Select and center a part or pad in a PCB Layout view without editing the board.",
            params: &[
                VIEW,
                Param { name: "query", summary: "Part reference or reference-pad, e.g. U1 or U1-6", required: true, kind: Kind::Text(80) },
            ],
        },
        WindowCommand {
            id: "view.select_inspection",
            title: "Inspect Pins or Pads",
            summary: "Select qualified pins or pads for view-only inspection, without owner editing authority or counterpart selection.",
            params: &[
                VIEW,
                Param { name: "targets", summary: "Qualified addresses from project inspection", required: true, kind: Kind::Inspection },
                Param {
                    name: "expected_revision",
                    summary: "Current editor project revision",
                    required: true,
                    kind: Kind::Integer { min: 0, max: i64::MAX, step: 1 },
                },
                Param {
                    name: "history_root_revision",
                    summary: "Current editor project opening",
                    required: true,
                    kind: Kind::Integer { min: 0, max: i64::MAX, step: 1 },
                },
                setting("mode", "Replace, add or toggle targets", Kind::Choice(&["replace", "add", "toggle"])),
            ],
        },
        WindowCommand {
            id: "view.locate_track",
            title: "Locate Straight Track",
            summary: "Center and select one editable straight track on the addressed PCB Layout pane. Copies a track ID from inspection or an analysis result; does not verify the analysis or edit the project.",
            params: &[
                VIEW,
                Param { name: "board", summary: "Physical board UUID from the pane or report", required: true, kind: Kind::Object },
                Param { name: "track", summary: "Exact straight-track UUID", required: true, kind: Kind::Object },
                Param {
                    name: "expected_revision",
                    summary: "Revision of the current track or analysis result",
                    required: true,
                    kind: Kind::Integer { min: 0, max: i64::MAX, step: 1 },
                },
                Param {
                    name: "history_root_revision",
                    summary: "Current editor project opening from inspect_editor",
                    required: true,
                    kind: Kind::Integer { min: 0, max: i64::MAX, step: 1 },
                },
            ],
        },
        WindowCommand {
            id: "view.highlight_net",
            title: "Highlight Net",
            summary: "Highlight a net across schematic, PCB and 3D views, or clear it. Uses a source in the addressed pane and the current project opening and revision. The action follows the existing Follow selection preference, preserving zoom, focus and history.",
            params: &[
                VIEW,
                Param { name: "target", summary: "Wire, sheet net index, pad, routed copper, or clear", required: true, kind: Kind::NetHighlight },
                Param {
                    name: "expected_revision",
                    summary: "Current project revision",
                    required: true,
                    kind: Kind::Integer { min: 0, max: i64::MAX, step: 1 },
                },
                Param {
                    name: "history_root_revision",
                    summary: "Current editor project opening",
                    required: true,
                    kind: Kind::Integer { min: 0, max: i64::MAX, step: 1 },
                },
            ],
        },
        WindowCommand {
            id: "view.select_connectivity",
            title: "Select Connected Copper",
            summary: "Select connected copper in a PCB pane. Pad and routed targets select one connected copper island including ready pours, unsplit zones select their component (split zones are refused), and net targets select the whole net, inspecting pads without selecting whole footprints.",
            params: &[
                VIEW,
                Param { name: "target", summary: "Board pad, copper UUID or net membership", required: true, kind: Kind::ConnectivityTarget },
                Param {
                    name: "expected_revision",
                    summary: "Current project revision",
                    required: true,
                    kind: Kind::Integer { min: 0, max: i64::MAX, step: 1 },
                },
                Param {
                    name: "history_root_revision",
                    summary: "Current project opening",
                    required: true,
                    kind: Kind::Integer { min: 0, max: i64::MAX, step: 1 },
                },
            ],
        },
        WindowCommand {
            id: "view.select",
            title: "Select",
            summary: "Replace a schematic view's selection with these symbols, wires, named-net anchors and no-connect markers, as clicking does. Empty lists clear it. Other views highlight it under the Follow selection setting. PCB views take view.select_footprints.",
            params: &[VIEW, Param { name: "items", summary: "IDs from inspect_project", required: true, kind: Kind::Selection }],
        },
        WindowCommand {
            id: "view.select_footprints",
            title: "Select Footprints",
            summary: "Replace a PCB view's selection with these footprints, or select one footprint's reference text (element=reference). An empty footprint list clears selection. Other views highlight the counterpart symbols under the Follow selection setting. Addressed to a 3D render pane, it selects the footprints in a PCB view of the board the pane shows, as clicking their parts there does.",
            params: &[
                VIEW,
                Param {
                    name: "footprints",
                    summary: "Footprint IDs on the view's board, from inspect_project",
                    required: true,
                    kind: Kind::Footprints,
                },
                Param {
                    name: "element",
                    summary: "Select footprint bodies (default) or one placement's reference text and Properties",
                    required: false,
                    kind: Kind::Choice(&["footprint", "reference"]),
                },
            ],
        },
        WindowCommand {
            id: "view.set_workspace",
            title: "Workspace",
            summary: "Show the schematic or PCB layout as the workspace picker does: here (a tab in this pane, reusing one showing it), beside it, or in a new window. Inspect the editor for the view that shows it.",
            params: &[
                VIEW,
                Param { name: "workspace", summary: "What to show", required: true, kind: Kind::Choice(WORKSPACES) },
                Param { name: "placement", summary: "Where; here when not given", required: false, kind: Kind::Choice(PLACEMENTS) },
            ],
        },
        WindowCommand {
            id: "window.set_net_inspector_query",
            title: "Net Inspector Search Text",
            summary: "Set the Net Inspector's search text as typing in Search nets or pins does (Search nets in PCB Layout); an empty text clears it and shows the rows folded as before. The card must be open and expanded in a schematic or PCB Layout view. Keeps folded rows, keyboard focus and the selection, and leaves the project and its history unchanged. inspect_editor reports each window's net_inspector_query.",
            params: &[
                WINDOW,
                Param {
                    name: "query",
                    summary: "One line of search text of at most 512 UTF-8 bytes; empty clears it",
                    required: true,
                    kind: Kind::Query,
                },
            ],
        },
        WindowCommand {
            id: "window.set_panel",
            title: "Show Panel",
            summary: "Show, hide, collapse or expand the Browser, Parts Catalog, Net Inspector, Comments, Properties, Selection filters or PCB Layers and Pour Inspector. Give `open`, `collapsed` or both; the Parts Catalog cannot collapse.",
            params: &[
                WINDOW,
                Param { name: "panel", summary: "Which panel", required: true, kind: Kind::Choice(PANELS) },
                setting("open", "Whether it shows", Kind::Bool),
                setting("collapsed", "Whether the focused view's card is folded to its header", Kind::Bool),
            ],
        },
        WindowCommand {
            id: "window.set_net_inspector_row",
            title: "Fold Net Inspector Row",
            summary: "Expand or fold one net row of the window's schematic Net Inspector as its arrow does. The card must be open and expanded in a schematic view and must show the row. While a search is active the card shows each matching net open, and the fold shows once the search is cleared. Keeps keyboard focus and the selection, and leaves the project and its history unchanged. inspect_editor reports the folding rows each window shows as net_inspector_rows.",
            params: &[
                WINDOW,
                Param {
                    name: "section",
                    summary: "connected for a net under Connected nets; across_sheets for a net under Across sheets",
                    required: true,
                    kind: Kind::Choice(crate::net_inspector::Section::NAMES),
                },
                Param {
                    name: "net",
                    summary: "The row's net name, from net_inspector_rows",
                    required: true,
                    kind: Kind::Text(PcbApp::NET_NAME_LIMIT),
                },
                Param { name: "open", summary: "true expands the row; false folds it", required: true, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "window.set_catalog_mode",
            title: "Catalog Presentation",
            summary: "Show the Parts Catalog as the expanded chooser or its compact dock, retaining its library, query and selection.",
            params: &[
                WINDOW,
                Param { name: "mode", summary: "Catalog presentation", required: true, kind: Kind::Choice(CATALOG_MODES) },
                Param { name: "repeat", summary: "Keep placing the selected part or power symbol until Escape", required: false, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "window.set_catalog_collection",
            title: "Catalog Library",
            summary: "Choose the library the Parts Catalog lists, as its Libraries row or Library list does, in the expanded chooser or the compact dock. The catalog must be showing in a schematic view. Keeps its search text, category, presentation and keyboard focus, adds or removes no library, places nothing and leaves the project and its history unchanged. inspect_editor reports each window's catalog_collection.",
            params: &[
                WINDOW,
                Param {
                    name: "collection",
                    summary: "`all` or `library:<ID>` of a loaded library, as inspect_editor reports catalog_collection",
                    required: true,
                    kind: Kind::Text(256),
                },
            ],
        },
        WindowCommand {
            id: "window.set_catalog_query",
            title: "Catalog Search Text",
            summary: "Set the Parts Catalog's search text as typing in Search parts does, in the expanded chooser or the compact dock; an empty text clears it. The catalog must be showing in a schematic view. Keeps its library, category, presentation and keyboard focus, places nothing and leaves the project and its history unchanged. inspect_editor reports each window's catalog_query.",
            params: &[
                WINDOW,
                Param {
                    name: "query",
                    summary: "One line of search text of at most 512 UTF-8 bytes; empty clears it",
                    required: true,
                    kind: Kind::Query,
                },
            ],
        },
        WindowCommand {
            id: "window.set_ribbon_tab",
            title: "Ribbon Tab",
            summary: "Show a schematic tab (Capture, Sheets, Analyze, Libraries, View) or PCB tab (Layout, Draw, Analyze, Manufacture, Libraries, View). Manage aliases Sheets; Route aliases Layout.",
            params: &[WINDOW, Param { name: "tab", summary: "Which tab", required: true, kind: Kind::Choice(TABS) }],
        },
        WindowCommand {
            id: "window.set_browser_node",
            title: "Fold Browser Row",
            summary: "Expand or fold one row of the window's Browser tree as its disclosure arrow does. The Browser must be open and expanded in a schematic or PCB Layout view and must show the row. Keeps keyboard focus and the selection, and leaves the project and its history unchanged. inspect_editor reports the folding rows each window shows as browser_nodes.",
            params: &[
                WINDOW,
                Param {
                    name: "node",
                    summary: "The row's address from browser_nodes, which is its ui.handles name after browser:<view>:",
                    required: true,
                    kind: Kind::Text(128),
                },
                Param { name: "open", summary: "true expands the row; false folds it", required: true, kind: Kind::Bool },
            ],
        },
        WindowCommand {
            id: "window.close",
            title: "Close Window",
            summary: "Close one editor window and its views while another stays open. The last window can only be closed in the editor.",
            params: &[WINDOW],
        },
        WindowCommand {
            id: "arrangement.select",
            title: "Show Arrangement",
            summary: "Switch to a named arrangement as clicking its tab does, replacing the current views and windows, which the current arrangement keeps.",
            params: &[ARRANGEMENT],
        },
        WindowCommand {
            id: "arrangement.create",
            title: "New Arrangement",
            summary: "Add a named arrangement and switch to it, as the tabs' plus and Duplicate do: from the current views, just the focused view, or a copy of another. Up to 32.",
            params: &[
                Param { name: "name", summary: "Its name, unique ignoring case", required: true, kind: Kind::Name },
                Param { name: "single_view", summary: "Start with only the focused view", required: false, kind: Kind::Bool },
                Param { name: "copy_of", summary: "The arrangement to copy instead", required: false, kind: Kind::Arrangement },
            ],
        },
        WindowCommand {
            id: "arrangement.rename",
            title: "Rename Arrangement",
            summary: "Rename an arrangement, as its tab's Rename does. Views and windows are unchanged.",
            params: &[ARRANGEMENT, Param { name: "name", summary: "Its new name, unique ignoring case", required: true, kind: Kind::Name }],
        },
        WindowCommand {
            id: "arrangement.delete",
            title: "Delete Arrangement",
            summary: "Delete an arrangement, as its tab's Delete does; the last one stays. Deleting the shown one switches to the first that remains. This can't be undone.",
            params: &[ARRANGEMENT],
        },
        WindowCommand {
            id: "app.set_preferences",
            title: "Preferences",
            summary: "Change any of the person's settings, as the Preferences window does. Settings not given stay as they are; an invalid one changes none.",
            params: &[
                setting("builtin_basic_components", "Include built-in Basic components for new library choices", Kind::Bool),
                setting("builtin_power", "Include built-in Power for new library choices", Kind::Bool),
                setting("builtin_simulation", "Include Simulation in the built-in library choices", Kind::Bool),
                setting(
                    "placement_filter",
                    "Replace the Parts Catalog placement filter; omitted properties use inclusive defaults",
                    Kind::PlacementFilter,
                ),
                setting("theme", "The palette; system follows the desktop", Kind::Choice(THEMES)),
                setting(
                    "theme_file",
                    "A built-in or imported theme by ID from preferences.themes, applied after theme and taking its base; null keeps the plain palette. Stackup material colours keep PCBCraft's own; the PCB canvas follows it through canvas_scheme follow",
                    Kind::ThemeId,
                ),
                setting("theme_import", "Import a solidcraft-theme/1 file's text and use it, as Import theme file… does", Kind::ThemeText),
                setting(
                    "canvas_scheme",
                    "The PCB canvas and footprint editor colour scheme by ID from preferences.canvas_schemes; follow uses the scheme made for the interface theme in use, else Classic with a dark interface and Light with a light one",
                    Kind::SchemeId,
                ),
                setting(
                    "canvas_scheme_import",
                    "Import a pcbcraft-canvas-scheme/1 file's text, keep it with the saved schemes and use it, as Import color scheme… does",
                    Kind::SchemeText,
                ),
                setting("canvas_scheme_save", "Save the scheme in use under this name and use the copy, whose colours can then change", Kind::Name),
                setting(
                    "canvas_scheme_remove",
                    "Remove a saved scheme by ID; if it was in use the canvas follows the interface again",
                    Kind::SavedSchemeId,
                ),
                setting(
                    "canvas_scheme_colors",
                    "Set colours of the saved scheme in use by item key from preferences.canvas_scheme_file.colors, such as copper.front or copper.inner.2; copper.inner.N past the list (up to 30) adds inner colours (built-in schemes refuse)",
                    Kind::SchemeColors,
                ),
                setting("scale_percent", "The interface scale", Kind::Integer { min: 75, max: 200, step: 5 }),
                setting("units", "The unit lengths and coordinates are shown in", Kind::Choice(UNITS)),
                setting("grid_opacity_percent", "How strongly the grid shows; 0 hides it", Kind::Integer { min: 0, max: 100, step: 5 }),
                setting("schematic_grid_visible", "Show the schematic grid; true restores zero opacity", Kind::Bool),
                setting("schematic_grid_outside_paper", "Continue the schematic grid on the canvas outside the sheet's paper", Kind::Bool),
                setting("schematic_paper_background", "Uniform canvas, shaded paper, or a custom sheet color", Kind::Choice(PAPER_BACKGROUNDS)),
                setting(
                    "auto_heal_wires",
                    "Clean up overlaps, returns and replaced loops when the editor draws, places, moves or attaches wires, as the Auto-heal wires toggle does; MCP commands take auto_heal instead",
                    Kind::Bool,
                ),
                setting(
                    "keep_wires_on_delete",
                    "Keep a deleted symbol's wires, ending at its former pins, when the editor deletes it; MCP delete commands take keep_wires instead",
                    Kind::Bool,
                ),
                setting("schematic_canvas_color_light", "Light-theme schematic canvas: opaque #RRGGBB or null to follow the theme", Kind::Color),
                setting("schematic_canvas_color_dark", "Dark-theme schematic canvas: opaque #RRGGBB or null to follow the theme", Kind::Color),
                setting("schematic_paper_color_light", "Light-theme custom sheet color: opaque #RRGGBB or null to follow the theme", Kind::Color),
                setting("schematic_paper_color_dark", "Dark-theme custom sheet color: opaque #RRGGBB or null to follow the theme", Kind::Color),
                setting("board_grid_visible", "Show the PCB grid; true overrides Off and zero opacity", Kind::Bool),
                setting("board_grid_style", "How PCB views draw their grid", Kind::Choice(BOARD_GRIDS)),
                setting("selection_follow", "Which views pan to reveal another view's selection", Kind::Choice(FOLLOW)),
                setting("scroll", "What the mouse wheel does on the canvas", Kind::Choice(SCROLL)),
                setting("reverse_zoom", "Reverse the wheel's zoom direction", Kind::Bool),
                setting("zoom_speed_percent", "Wheel zoom speed", Kind::Integer { min: 50, max: 200, step: 10 }),
                setting("zoom_around", "The point that stays still while zooming", Kind::Choice(ZOOM_AROUND)),
                setting("middle_drag_zoom", "Make middle-button drag zoom instead of panning", Kind::Bool),
                setting("right_drag_pan", "Make right-button drag pan instead of selecting a box", Kind::Bool),
                setting("panel_placement", "Where the focused workspace anchors its panels", Kind::Choice(PANEL_PLACEMENTS)),
                setting("panel_style", "How the ribbon and edge panels are framed", Kind::Choice(PANEL_STYLES)),
                setting(
                    "autosave_minutes",
                    "Minutes between recovery snapshots in the recovery folder; 0 (the default) records nothing",
                    Kind::Minutes,
                ),
                setting(
                    "save_to_project_minutes",
                    "Minutes between automatic saves of a changed project that has a folder or .pc file, through the ordinary save; 0 never saves automatically",
                    Kind::Minutes,
                ),
            ],
        },
        WindowCommand {
            id: "app.set_home",
            title: "Home",
            summary: "Show the Home page in place of the workspace, or return to the workspace. The project stays open.",
            params: &[Param { name: "shown", summary: "Whether Home shows", required: true, kind: Kind::Bool }],
        },
        WindowCommand {
            id: "file.close",
            title: "Close Project",
            summary: "Close the current project and return to Home. If there are unsaved changes, the editor asks the user what to do.",
            params: &[],
        },
        WindowCommand {
            id: "file.save",
            title: "Save",
            summary: "Save the project to the location it was opened from or last saved to, as File › Save does. Inspect the editor for when the save finishes. Use file.save_as while inspect_editor's file.location is null.",
            params: &[],
        },
        WindowCommand {
            id: "file.save_as",
            title: "Save As",
            summary: "Save the project to a new folder or .pc archive, as File › Save As does without the picker. An existing file or project folder is refused; an empty folder is used as the project folder. An Untitled project takes the destination's name. Keep the reply's file.operation.id and poll inspect_editor: read file.last.status only when file.last.id equals it; a greater file.last.id means a later job replaced the result, which is then unavailable.",
            params: &[
                Param {
                    name: "path",
                    summary: "Absolute path of the new project folder or archive; an archive without .pc gets it",
                    required: true,
                    kind: Kind::Path,
                },
                Param {
                    name: "format",
                    summary: "A project folder or a portable .pc archive",
                    required: true,
                    kind: Kind::Choice(&["folder", "archive"]),
                },
            ],
        },
        WindowCommand {
            id: "file.archive_folder",
            title: "Archive Project Folder",
            summary: "Save the open project folder as a compressed .pc at a new path outside it and switch to it. The original folder stays by default. Set trash_source to true to request system Trash after verification. Check file.last for the outcome.",
            params: &[
                Param { name: "path", summary: "Absolute path of the new .pc archive", required: true, kind: Kind::Path },
                Param {
                    name: "trash_source",
                    summary: "Request system Trash for the original folder after verification; defaults to false",
                    required: false,
                    kind: Kind::Bool,
                },
            ],
        },
        WindowCommand {
            id: "file.versions",
            title: "Version History",
            summary: "Open Version History on its Local History tab. Local History lists the versions that earlier saves of the open project replaced, kept on this computer without Git: poll inspect_editor's `versions.local` until `busy` is false, then read `versions.local.versions` or `versions.local.error`. Git History lists the commits and tags of the Git repository that changed the saved project, newest first: poll `versions` until `busy` is false, then read `versions.versions` or `versions.error`, which explains why there is no list when Git is missing, the project is not in a repository or not saved.",
            params: &[],
        },
        WindowCommand {
            id: "file.restore_local_version",
            title: "Restore Local Version as Copy",
            summary: "Write a version from Local History as a separate project at an unused destination, as Restore as Copy does, or as a portable project folder with `as_folder`. The open project and its files are not changed. Version History shows its Local History tab while the copy is written; poll inspect_editor's `versions.local` until `busy` is false, then read `copied` or `error`. Each listed version's `copy_to` is the destination Restore as Copy would use.",
            params: &[
                Param {
                    name: "id",
                    summary: "The version ID, as `versions.local.versions` lists it after file.versions",
                    required: true,
                    kind: Kind::Text(64),
                },
                Param {
                    name: "destination",
                    summary: "Absolute path of the new project folder or .pc archive; it must not exist yet",
                    required: true,
                    kind: Kind::Path,
                },
                Param {
                    name: "as_folder",
                    summary: "Write a portable project folder even when the version is stored as an archive; defaults to false, which keeps the stored format",
                    required: false,
                    kind: Kind::Bool,
                },
            ],
        },
        WindowCommand {
            id: "file.restore_version",
            title: "Restore Version",
            summary: "Replace the open project's content with a version from its Git repository, in one undo step. The saved files stay as they are until the next save. Version History is open while the version is read. Keep `version_restore.operation.id` from this command's reply, which carries inspect_editor unless `inspect` is false, and poll until `version_restore.last.id` equals it: `last.status` is `done` with the new `revision`, or `failed` or `cancelled` with the `error`. A greater `last.id` means a later restore replaced the result.",
            params: &[Param {
                name: "commit",
                summary: "The full commit ID, as inspect_editor lists it after file.versions",
                required: true,
                kind: Kind::Text(64),
            }],
        },
        WindowCommand {
            id: "file.open",
            title: "Open",
            summary: "Open a project folder, entry point or .pc archive in place of the current project, as File › Open does without the picker. Refused while the current project has unsaved changes. Keep the reply's file.operation.id and poll inspect_editor: read file.last.status only when file.last.id equals it; a greater file.last.id means a later job replaced the result, which is then unavailable.",
            params: &[Param {
                name: "path",
                summary: "Absolute path of the project folder, entry point or archive",
                required: true,
                kind: Kind::Path,
            }],
        },
        WindowCommand {
            id: "file.open_example",
            title: "Open Example",
            summary: "Open an unsaved copy of a bundled example project in place of the current one, as Home's Example projects cards do. The copy has no location: file.save is refused until file.save_as gives it one, and the bundled example is never changed. Refused while the current project has unsaved changes. Track the background result by file.operation.id and file.last in inspect_editor, as with file.open.",
            params: &[Param {
                name: "example",
                summary: "The example's stable ID: sensor-node, dual-led or stm32-led-controller",
                required: true,
                kind: Kind::Choice(crate::example_projects::IDS),
            }],
        },
        WindowCommand {
            id: "file.new_from_template",
            title: "New from Template",
            summary: "Start a new unsaved project from any saved project in place of the current one, as File › New from Template does. The copy has its own project ID, the given name and empty Revision and Date parameters; everything else is as in the template, whose files are only read. Set parameters with parameter.set and save with file.save_as. Refused while the current project has unsaved changes. Track the background result by file.operation.id and file.last in inspect_editor, as with file.open.",
            params: &[
                Param {
                    name: "path",
                    summary: "Absolute path of the template's project folder, entry point or archive",
                    required: true,
                    kind: Kind::Path,
                },
                Param { name: "name", summary: "The new project's name", required: true, kind: Kind::Text(200) },
            ],
        },
        WindowCommand {
            id: "file.import_kicad",
            title: "Import KiCad Project",
            summary: "Import a KiCad project with its companions, a schematic hierarchy, or a standalone board into a new unsaved project. Refuses to replace unsaved changes. Track the background result using file.operation.id and file.last in inspect_editor.",
            params: &[
                Param {
                    name: "path",
                    summary: "Absolute path of a .kicad_pro, root .kicad_sch or standalone .kicad_pcb",
                    required: true,
                    kind: Kind::Path,
                },
                Param { name: "board", summary: "Absolute path of the matching .kicad_pcb", required: false, kind: Kind::Path },
            ],
        },
        WindowCommand {
            id: "file.abandon",
            title: "Stop waiting",
            summary: "Stop waiting for a running open, KiCad import or EasyEDA import, such as one stalled on a slow disk, so other commands can run. Its late result is discarded and the current project is unchanged; file.last reports it abandoned. Saves are refused, since they may still be writing; the person can close PCBCraft without waiting in the editor.",
            params: &[Param {
                name: "operation",
                summary: "The file.operation.id inspect_editor reported for the open or import; a different running job is left alone",
                required: true,
                kind: Kind::Integer { min: 1, max: i64::MAX, step: 1 },
            }],
        },
        WindowCommand {
            id: crate::kicad_import_ui::CLOSE_REPORT,
            title: "Close import report",
            summary: "Close the completed or failed KiCad import report, as its Close button does, without UI input or window focus. The imported project, revision and history are unchanged. Refused when no KiCad import report is open.",
            params: &[],
        },
        WindowCommand {
            id: "file.import_easyeda",
            title: "Import EasyEDA Pro Board",
            summary: "Import an EasyEDA Pro .epru row database or .epro2 archive board into a new unsaved project. Refuses to replace unsaved changes. Track the background result using file.operation.id and file.last in inspect_editor.",
            params: &[Param { name: "path", summary: "Absolute path of an EasyEDA Pro .epru or .epro2 file", required: true, kind: Kind::Path }],
        },
        WindowCommand {
            id: crate::easyeda_import_ui::CLOSE_REPORT,
            title: "Close EasyEDA import report",
            summary: "Close the completed or failed EasyEDA Pro import report, as its Close button does, without UI input or window focus. The imported project, revision and history are unchanged. Refused when no EasyEDA import report is open.",
            params: &[],
        },
    ];

    /// Every window command, described for live discovery.
    pub(crate) fn window_catalog() -> Vec<Value> {
        CATALOG.iter().map(|command| command.to_json()).collect()
    }

    /// Refuse an unknown window command or parameters its description rules out, with the
    /// codes engine commands use, before any handler runs.
    pub(crate) fn check_command(id: &str, params: &Value) -> Result<(), pcbcraft_mcp::Failure> {
        use pcbcraft_engine::error_codes::ErrorCode;
        let command = CATALOG
            .iter()
            .find(|command| command.id == id)
            .ok_or_else(|| pcbcraft_mcp::Failure::new(ErrorCode::UnknownCommand, format!("unknown command `{id}`")))?;
        command.check(params).map_err(|message| pcbcraft_mcp::Failure::new(ErrorCode::InvalidParams, message))
    }

    /// Canvas scheme item colours as `canvas_scheme_colors` takes them: 1 to 128 keys, each to an
    /// opaque #RRGGBB. Whether each key names an item is checked when they are applied.
    fn scheme_colors(value: &Value) -> Option<Vec<(String, egui::Color32)>> {
        let object = value.as_object().filter(|object| (1..=128).contains(&object.len()))?;
        object
            .iter()
            .map(|(key, color)| {
                let [r, g, b] = crate::board_appearance::parse_color(color.as_str()?).ok()?;
                Some((key.clone(), egui::Color32::from_rgb(r, g, b)))
            })
            .collect()
    }

    /// Show a theme the way window commands name it.
    fn theme_name(theme: ThemeChoice) -> &'static str {
        match theme {
            ThemeChoice::System => "system",
            ThemeChoice::Dark => "dark",
            ThemeChoice::Light => "light",
        }
    }

    /// Show the selection-follow policy the way window commands name it.
    fn follow_name(follow: SelectionFollow) -> &'static str {
        match follow {
            SelectionFollow::Off => "off",
            SelectionFollow::Both => "both",
            SelectionFollow::SecondaryFollowsPrimary => "secondary_follows_primary",
            SelectionFollow::PrimaryFollowsSecondary => "primary_follows_secondary",
        }
    }

    /// Report settings with the names and values `app.set_preferences` takes.
    fn inspect_preferences(preferences: &Preferences) -> Value {
        json!({
            "theme": theme_name(preferences.theme),
            "theme_file": preferences.active_theme_file().map(|file| file.id.as_str()),
            "canvas_scheme": preferences.canvas_scheme_id(),
            "canvas_schemes": pcbcraft_chrome::canvas_scheme_picker::choices(&preferences.custom_canvas_schemes, pcbcraft_chrome::canvas_scheme::classic())
                .into_iter()
                .filter(|choice| choice.source != pcbcraft_chrome::canvas_scheme_picker::Source::Follow)
                .map(|choice| json!({"id": choice.id, "name": choice.name, "dark": choice.dark, "saved": choice.source == pcbcraft_chrome::canvas_scheme_picker::Source::Saved}))
                .collect::<Vec<_>>(),
            "canvas_scheme_file": pcbcraft_chrome::canvas_scheme::to_value(&preferences.resolved_canvas_scheme(pcbcraft_chrome::theme::is_dark())),
            "themes": pcbcraft_chrome::theme_picker::choices(&preferences.custom_themes, true)
                .into_iter()
                .filter(|choice| choice.source != pcbcraft_chrome::theme_picker::Source::Mode)
                .map(|choice| json!({"id": choice.id, "name": choice.name, "dark": choice.dark, "imported": choice.source == pcbcraft_chrome::theme_picker::Source::Imported}))
                .collect::<Vec<_>>(),
            "scale_percent": preferences.scale_percent,
            "units": preferences.units.symbol(),
            "grid_opacity_percent": preferences.grid_opacity_percent,
            "schematic_grid_visible": preferences.schematic_grid_visible,
            "schematic_grid_outside_paper": preferences.schematic_grid_outside_paper,
            "auto_heal_wires": preferences.auto_heal_wires,
            "keep_wires_on_delete": preferences.keep_wires_on_delete,
            "schematic_paper_background": match preferences.schematic_paper_background { PaperBackground::Uniform => "uniform", PaperBackground::Shaded => "shaded", PaperBackground::Custom => "custom" },
            "schematic_canvas_color_light": preferences.schematic_canvas_color_light.map(|[r,g,b]|crate::board_appearance::hex(egui::Color32::from_rgb(r,g,b))),
            "schematic_canvas_color_dark": preferences.schematic_canvas_color_dark.map(|[r,g,b]|crate::board_appearance::hex(egui::Color32::from_rgb(r,g,b))),
            "schematic_paper_color_light": preferences.schematic_paper_color_light.map(|[r,g,b]|crate::board_appearance::hex(egui::Color32::from_rgb(r,g,b))),
            "schematic_paper_color_dark": preferences.schematic_paper_color_dark.map(|[r,g,b]|crate::board_appearance::hex(egui::Color32::from_rgb(r,g,b))),
            "board_grid_visible": preferences.board_grid_visible,
            "board_grid_style": match preferences.board_grid_style {
                grid::Style::Off => "off",
                grid::Style::Dots => "dots",
                grid::Style::Lines => "lines",
            },
            "selection_follow": follow_name(preferences.selection_follow),
            "scroll": match preferences.navigation.scroll { ScrollAction::Zoom => "zoom", ScrollAction::Pan => "pan" },
            "reverse_zoom": preferences.navigation.reverse_zoom,
            "zoom_speed_percent": preferences.navigation.zoom_speed_percent,
            "zoom_around": match preferences.navigation.zoom_around { ZoomAround::Pointer => "pointer", ZoomAround::Center => "center" },
            "middle_drag_zoom": preferences.navigation.middle_drag_zoom,
            "right_drag_pan": preferences.navigation.right_drag_pan,
            "panel_placement": preferences.panel_placement,
            "panel_style": match preferences.panel_style { PanelStyle::Floating => "floating", PanelStyle::Compact => "compact" },
            "autosave_minutes": preferences.autosave_minutes,
            "save_to_project_minutes": preferences.save_to_project_minutes,
        })
    }

    /// Apply validated settings, then explicit visibility requests. Visibility wins over an
    /// accompanying Off style or zero opacity, restoring dots/default opacity when needed.
    /// Without a visibility request, explicit style and opacity remain unchanged.
    /// A theme: `theme` first, then a `theme_import`ed file, then `theme_file` by ID, which takes
    /// its base. An unknown ID or a file that does not read refuses the whole change.
    /// A canvas scheme: `canvas_scheme_import`, then `canvas_scheme` by ID, then
    /// `canvas_scheme_save` of the scheme in use, `canvas_scheme_remove` and finally
    /// `canvas_scheme_colors` on the scheme in use; any refusal refuses the whole change.
    /// Saving a followed scheme copies the one the interface base after `theme` picks, for a
    /// desktop or browser reporting `system` as its theme.
    /// Also returns the IDs of the saved schemes `canvas_scheme_import` and `canvas_scheme_save`
    /// created or replaced, so an open Preferences window's Cancel can keep them as this call
    /// left them.
    fn updated_preferences_in(
        mut preferences: Preferences,
        params: &Value,
        system: Option<egui::Theme>,
    ) -> Result<(Preferences, Vec<String>), String> {
        let text = |key: &str| params.get(key).and_then(Value::as_str);
        let number = |key: &str| params.get(key).and_then(Value::as_u64);
        if let Some(theme) = text("theme") {
            preferences.theme = match theme {
                "system" => ThemeChoice::System,
                "light" => ThemeChoice::Light,
                _ => ThemeChoice::Dark,
            };
            preferences.theme_file = None;
        }
        if let Some(file) = text("theme_import") {
            preferences.import_theme(file)?;
        }
        match params.get("theme_file") {
            Some(Value::String(id)) => preferences.select_theme(id)?,
            Some(Value::Null) => preferences.theme_file = None,
            _ => {}
        }
        let mut kept_schemes = Vec::new();
        if let Some(file) = text("canvas_scheme_import") {
            kept_schemes.push(preferences.import_canvas_scheme(file)?);
        }
        if let Some(id) = text("canvas_scheme") {
            preferences.select_canvas_scheme(id)?;
        }
        if let Some(name) = text("canvas_scheme_save") {
            let dark = preferences.is_dark(system);
            kept_schemes.push(preferences.save_canvas_scheme(name, dark)?);
        }
        if let Some(id) = text("canvas_scheme_remove") {
            preferences.remove_canvas_scheme(id)?;
        }
        if let Some(colors) = params.get("canvas_scheme_colors") {
            preferences.set_canvas_scheme_colors(&scheme_colors(colors).ok_or("canvas_scheme_colors must map item keys to #RRGGBB")?)?;
        }
        if let Some(scale) = number("scale_percent").and_then(|n| u16::try_from(n).ok()) {
            preferences.scale_percent = scale;
        }
        if let Some(units) = text("units") {
            preferences.units = if units == "mm" { Unit::Mm } else { Unit::Mil };
        }
        if let Some(opacity) = number("grid_opacity_percent").and_then(|n| u8::try_from(n).ok()) {
            preferences.grid_opacity_percent = opacity;
        }
        if let Some(style) = text("board_grid_style") {
            preferences.board_grid_style = match style {
                "dots" => grid::Style::Dots,
                "lines" => grid::Style::Lines,
                _ => grid::Style::Off,
            };
        }
        if let Some(outside) = params.get("schematic_grid_outside_paper").and_then(Value::as_bool) {
            preferences.schematic_grid_outside_paper = outside;
        }
        if let Some(heal) = params.get("auto_heal_wires").and_then(Value::as_bool) {
            preferences.auto_heal_wires = heal;
        }
        if let Some(keep) = params.get("keep_wires_on_delete").and_then(Value::as_bool) {
            preferences.keep_wires_on_delete = keep;
        }
        if let Some(mode) = text("schematic_paper_background") {
            preferences.schematic_paper_background = match mode {
                "shaded" => PaperBackground::Shaded,
                "custom" => PaperBackground::Custom,
                _ => PaperBackground::Uniform,
            };
        }
        for (key, slot) in [
            ("schematic_canvas_color_light", &mut preferences.schematic_canvas_color_light),
            ("schematic_canvas_color_dark", &mut preferences.schematic_canvas_color_dark),
            ("schematic_paper_color_light", &mut preferences.schematic_paper_color_light),
            ("schematic_paper_color_dark", &mut preferences.schematic_paper_color_dark),
        ] {
            if let Some(value) = params.get(key) {
                *slot = value.as_str().and_then(|color| crate::board_appearance::parse_color(color).ok());
            }
        }
        for (key, board) in [("board_grid_visible", true), ("schematic_grid_visible", false)] {
            if let Some(visible) = params.get(key).and_then(Value::as_bool) {
                preferences.set_grid_visible(board, visible);
            }
        }
        if let Some(follow) = text("selection_follow") {
            preferences.selection_follow = match follow {
                "both" => SelectionFollow::Both,
                "secondary_follows_primary" => SelectionFollow::SecondaryFollowsPrimary,
                "primary_follows_secondary" => SelectionFollow::PrimaryFollowsSecondary,
                _ => SelectionFollow::Off,
            };
        }
        if let Some(scroll) = text("scroll") {
            preferences.navigation.scroll = if scroll == "pan" { ScrollAction::Pan } else { ScrollAction::Zoom };
        }
        if let Some(reverse) = params.get("reverse_zoom").and_then(Value::as_bool) {
            preferences.navigation.reverse_zoom = reverse;
        }
        if let Some(speed) = number("zoom_speed_percent").and_then(|n| u16::try_from(n).ok()) {
            preferences.navigation.zoom_speed_percent = speed;
        }
        if let Some(around) = text("zoom_around") {
            preferences.navigation.zoom_around = if around == "center" { ZoomAround::Center } else { ZoomAround::Pointer };
        }
        if let Some(zoom) = params.get("middle_drag_zoom").and_then(Value::as_bool) {
            preferences.navigation.middle_drag_zoom = zoom;
        }
        if let Some(pan) = params.get("right_drag_pan").and_then(Value::as_bool) {
            preferences.navigation.right_drag_pan = pan;
        }
        if let Some(placement) = text("panel_placement") {
            use crate::preferences::PanelPlacement;
            preferences.panel_placement = if placement == "focused_pane" { PanelPlacement::FocusedPane } else { PanelPlacement::WindowEdges };
        }
        if let Some(style) = text("panel_style") {
            preferences.panel_style = if style == "compact" { PanelStyle::Compact } else { PanelStyle::Floating };
        }
        if let Some(minutes) = params.get("autosave_minutes").and_then(interval_minutes) {
            preferences.autosave_minutes = minutes;
        }
        if let Some(minutes) = params.get("save_to_project_minutes").and_then(interval_minutes) {
            preferences.save_to_project_minutes = minutes;
        }
        Ok((preferences, kept_schemes))
    }

    /// [`updated_preferences_in`] with no answer from the system, which reads as dark.
    #[cfg(test)]
    fn updated_preferences(preferences: Preferences, params: &Value) -> Result<Preferences, String> {
        updated_preferences_in(preferences, params, None).map(|(preferences, _)| preferences)
    }

    /// Name the view's unfinished gesture, if any.
    fn tool_name(tool: &Tool) -> &'static str {
        match tool {
            Tool::NoConnect { .. } => "no_connect",
            Tool::Field { .. } => "move_symbol_field",
            Tool::NetLabel { .. } => "net_label",
            Tool::Text { .. } => "text",
            Tool::Graphic { draft: crate::sheet_graphics::Draft::Draw { kind, .. }, .. } => kind.name(),
            Tool::Graphic { .. } => "reshape_graphic",
            Tool::SheetGesture { .. } => "sheet_geometry",
            Tool::Hierarchy { .. } => "hierarchy",
            Tool::PlaceSymbol { .. } => "place_symbol",
            Tool::Wire { .. } => "wire",
            Tool::BoxSelect { .. } => "box_select",
            Tool::MoveItems { .. } => "move_items",
            Tool::Move { .. } => "move_symbol",
            Tool::Reshape { .. } => "reshape_wire",
            Tool::Bus { .. } => "bus",
            Tool::BusEntry { .. } => "bus_entry",
            Tool::BusMove { .. } => "move_bus_item",
        }
    }

    /// The header state of a window's collapsible cards, for its focused view as `window.set_panel`
    /// addresses them; null while a definition view has focus.
    /// The most folding Browser rows `inspect_editor` lists for one window.
    const BROWSER_NODE_LIMIT: usize = 64;

    /// The folding rows `host`'s Browser shows, top to bottom, as `{node, open}` entries, and
    /// how many more it shows past [`BROWSER_NODE_LIMIT`]. A window that shows no tree has none,
    /// and neither has one whose last drawn tree is not the tree it shows now.
    fn browser_nodes(app: &PcbApp, host: HostId) -> (Vec<Value>, usize) {
        let Some((browser, shows, project)) =
            app.browser_shown(host).ok().flatten().and_then(|shows| Some((app.host_browser(host)?, shows, app.session.snapshot()?)))
        else {
            return (Vec::new(), 0);
        };
        let rows = browser.rows(shows, &project);
        let omitted = rows.len().saturating_sub(BROWSER_NODE_LIMIT);
        (rows.take(BROWSER_NODE_LIMIT).map(|(node, open)| json!({"node": node, "open": open})).collect(), omitted)
    }

    fn panels_collapsed(app: &PcbApp, focused: ViewId, panels: &crate::editor_windows::HostPanels) -> Value {
        let Some(view) = app.views.view(focused).filter(|view| !view.auxiliary()) else {
            return Value::Null;
        };
        let board = view.workspace == Workspace::Board;
        json!({
            "browser": if board { view.board.browser_collapsed } else { panels.browser_collapsed },
            "nets": panels.nets_collapsed,
            "comments": panels.comments_collapsed,
            "properties": if board { view.board.properties_collapsed } else { view.schematic.properties.collapsed },
            "selection_filters": view.filters_collapsed,
            "layers": board && view.board.layers_collapsed,
            "pours": board && view.board.pour_inspector.collapsed,
        })
    }

    /// The most Net Inspector rows `inspect_editor` lists for one window.
    const NET_INSPECTOR_ROW_LIMIT: usize = 64;

    /// The share of one editor reply that the Net Inspector rows of all windows may take
    /// together, in encoded bytes. A shown net name has no small upper bound, so a row count
    /// alone does not bound the reply.
    const NET_INSPECTOR_ROW_BYTES: usize = pcbcraft_mcp::live::MAX_REPLY_BYTES / 16;

    /// List `rows`, one window's folding rows top to bottom, as `{section, net, open, folded}`
    /// entries, and count the rows left out. A row is listed while its window has fewer than
    /// [`NET_INSPECTOR_ROW_LIMIT`] and `budget` covers the entry as the reply encodes it, with
    /// its escapes and its separating comma; `budget` then goes down by those bytes. From the
    /// first row left out every later row is counted too, so the list is always the top of
    /// the card.
    pub(crate) fn net_inspector_row_entries(
        rows: &mut dyn Iterator<Item = crate::net_inspector::Row<'_>>,
        budget: &mut usize,
    ) -> (Vec<Value>, usize) {
        let mut listed = Vec::new();
        let mut omitted = 0;
        for row in rows {
            if omitted == 0 && listed.len() < NET_INSPECTOR_ROW_LIMIT {
                let entry = json!({"section": row.section.name(), "net": row.net, "open": row.open, "folded": row.folded});
                let bytes = entry.to_string().len() + 1;
                if bytes <= *budget {
                    *budget -= bytes;
                    listed.push(entry);
                    continue;
                }
            }
            omitted += 1;
        }
        (listed, omitted)
    }

    /// For every window in ID order, the folding rows its schematic Net Inspector shows and how
    /// many more it shows than are listed. The windows share `budget` encoded bytes: a window
    /// lists rows from what the windows before it left. A window that shows no such rows has
    /// none. The rows are those of the project as it is now, also when the card has not drawn
    /// since an edit.
    pub(crate) fn net_inspector_rows(app: &PcbApp, mut budget: usize) -> Vec<(Vec<Value>, usize)> {
        app.views
            .hosts
            .keys()
            .map(|host| {
                let shown = app.net_inspector_rows_shown(*host).ok().and_then(|()| app.host_net_inspector(*host).zip(app.host_sheet(*host)));
                shown.map_or_else(Default::default, |(nets, project)| nets.with_rows(&project, |rows| net_inspector_row_entries(rows, &mut budget)))
            })
            .collect()
    }

    /// The share of one editor reply that all views' counterpart reports may take together.
    const COUNTERPART_REPORT_BYTES: usize = pcbcraft_mcp::live::MAX_REPLY_BYTES / 16;

    /// Leave optional detail out of an editor reply that does not fit its live reply frame with
    /// it, so that detail never costs the editor state, a window command's acknowledgement or a
    /// pin remap preview. The counterpart reports go first. If the reply still does not fit, the
    /// Net Inspector rows go too, and each window counts the rows it listed as omitted. A reply
    /// that carries neither is not measured.
    pub(crate) fn fit_optional_detail(inspection: &mut Value, fits: impl Fn(&Value) -> bool) {
        let reported = |view: &Value| view.get("inspection_counterparts").is_some_and(|report| !report.is_null());
        let lists = |window: &Value| window["net_inspector_rows"].as_array().is_some_and(|rows| !rows.is_empty());
        let reports = inspection["views"].as_array().is_some_and(|views| views.iter().any(reported));
        let rows = inspection["windows"].as_array().is_some_and(|windows| windows.iter().any(lists));
        if !(reports || rows) || fits(inspection) {
            return;
        }
        if reports {
            for view in inspection.get_mut("views").and_then(Value::as_array_mut).into_iter().flatten() {
                if let Some(report) = view.get_mut("inspection_counterparts") {
                    *report = Value::Null;
                }
            }
            if !rows || fits(inspection) {
                return;
            }
        }
        for window in inspection.get_mut("windows").and_then(Value::as_array_mut).into_iter().flatten() {
            let listed = window["net_inspector_rows"].as_array().map_or(0, Vec::len);
            let omitted = window["net_inspector_rows_omitted"].as_u64().unwrap_or(0);
            window["net_inspector_rows"] = json!([]);
            window["net_inspector_rows_omitted"] = json!(omitted.saturating_add(u64::try_from(listed).unwrap_or(u64::MAX)));
        }
    }

    /// The editor's windows, visible views, panels and settings, with the IDs window commands
    /// take. Parked views of a collapsed split are not listed; they return when it reopens.
    /// Report inline text editing, dialogs and file operations that can hold live commands.
    pub(crate) fn inspect_editor(app: &PcbApp) -> Value {
        inspect_editor_with_remap(app, None)
    }

    /// Include the prospective review and dialog in the same inspection the editor will return
    /// after publishing a pin remap preview for the given library document. Without a preview,
    /// report the current state.
    pub(crate) fn inspect_editor_with_remap(app: &PcbApp, pin_remap: Option<(u64, Value)>) -> Value {
        let dialog_open = pin_remap.is_some() || !matches!(app.dialog, Dialog::None);
        #[cfg(not(target_arch = "wasm32"))]
        let dialog = match &pin_remap {
            Some((document, _)) => Some(app.pin_remap_dialog_report(*document)),
            None => app.dialog_report(),
        };
        let mut net_rows = net_inspector_rows(app, NET_INSPECTOR_ROW_BYTES).into_iter();
        let windows: Vec<Value> = app
            .views
            .hosts
            .iter()
            .map(|(id, host)| {
                let (net_inspector_rows, net_inspector_rows_omitted) = net_rows.next().unwrap_or_default();
                let panels = app.host_panels(*id);
                let (browser_nodes, browser_nodes_omitted) = browser_nodes(app, *id);
                json!({
                    "id": id.0,
                    "main": *id == app.views.main,
                    "views": host.layout.views().iter().map(|view| view.0).collect::<Vec<_>>(),
                    "focused_view": host.focused.0,
                    "split": host.split(),
                    "panels": {"browser": panels.browser, "parts": panels.parts, "nets": panels.nets, "comments": panels.comments, "properties":app.views.view(host.focused).filter(|view| view.workspace == Workspace::Board).map_or(panels.properties, |view| !view.board.properties_panel_hidden),
                        "layers": app.views.view(host.focused).is_some_and(|view| view.workspace == Workspace::Board && !view.auxiliary() && !view.board.layers_panel_hidden),
                        "pours": app.views.view(host.focused).is_some_and(|view| view.workspace == Workspace::Board && !view.auxiliary() && view.board.pour_inspector.open),
                        "selection_filters": app.views.view(host.focused).is_some_and(|view| !view.auxiliary() && view.filters_open)},
                    "net_inspector_query": app.host_net_inspector_query(*id),
                    "panels_collapsed": panels_collapsed(app, host.focused, &panels),
                    "catalog_mode": panels.catalog_mode,
                    "catalog_collection": app.host_catalog_collection(*id),
                    "catalog_query": app.host_catalog_query(*id),
                    "repeat_placement": panels.repeat_placement,
                    "net_inspector_rows": net_inspector_rows,
                    "net_inspector_rows_omitted": net_inspector_rows_omitted,
                    "ribbon_tab": app.inspect_library_view(host.focused).map(|v|v["ribbon_tab"].clone()).unwrap_or_else(|| json!(match panels.ribbon {
                        0 if app.views.view(host.focused).is_some_and(|view| view.workspace == Workspace::Board) => "layout",
                        0 => "capture",
                        slot => crate::ribbon::tab_name(slot),
                    })),
                    "browser_nodes": browser_nodes,
                    "browser_nodes_omitted": browser_nodes_omitted,
                })
            })
            .collect();
        let (ids, mut views): (Vec<_>, Vec<Value>) = app
            .views
            .hosts
            .iter()
            .flat_map(|(id, host)| host.layout.views().into_iter().map(move |view| (*id, host.focused == view, view)))
            .filter_map(|(window, focused, id)| {
                let view = app.views.view(id)?;
                let mut entry = json!({
                    "id": id.0,
                    "window": window.0,
                    "focused": focused,
                    "primary": id == app.views.primary(),
                    "workspace": if view.is_simulation() {"simulate"} else if view.render.is_some() {"render"} else if view.manufacturing.is_some() {"manufacturing"} else if view.library.is_some() {"library"} else {view.definition.and_then(|id|app.library_kind(id)).map(|kind|if kind==pcbcraft_engine::authoring::Kind::Symbol {"symbol_editor"} else {"footprint_editor"}).unwrap_or(match view.workspace {Workspace::Schematic=>"schematic",Workspace::Board=>"board"})},
                    "definition":view.definition,
                    "library_view":app.inspect_library_view(id),
                    "manufacturing":view.manufacturing.as_ref().map(|state| state.inspect(&app.manufacturing_files, &app.manufacturing_checks, id)),
                    "render":view.render.as_ref().map(|state| app.inspect_render(id, state)),
                    "library_workspace":view.library.as_ref().map(|state|app.inspect_library_workspace(state)),
                    "sheet": view.sheet_path(&app.session),
                    "sheet_id": match view.target() {Some(crate::editor_view::DocumentTarget::Sheet(sheet))=>Some(sheet.id()),_=>None},
                    "grid_spacing_nm": view.camera.snap_nm(),
                    "selection_filters": view.filters.inspect(view.workspace),
                    "selection_filters_collapsed": view.filters_collapsed,
                    "selection_filters_open": !view.auxiliary() && view.filters_open,
                    "panel_positions": crate::workspace_panels::inspect(&view.panels),
                    "zoom_percent": (view.camera.zoom() * 100.0).round(),
                    "center": view.camera.center(),
                    "inspection_selection": crate::inspection_selection::inspect(&view.inspection),
                    "history_root_revision": app.session.history_root_revision(),
                    "selection": view.schematic.selection,
                    "selected_segment": view.schematic.selected_leg.as_ref().map(|leg| json!({"wire": leg.wire, "from": leg.route.get(leg.leg), "to": leg.route.get(leg.leg + 1)})),
                    "tool": view.schematic.tool.as_ref().map(tool_name),
                    "board": (view.workspace == Workspace::Board).then(|| json!({
                        "selection": view.board.selection,
                        "reference_selection": view.board.reference.selected,
                        "hidden_layers": view.board.hidden_layers,
                        "net_names_visible": !view.board.hidden_layers.contains(crate::editor_view::NET_NAMES_KEY),
                        "net_colors_visible": view.board.net_colors_visible(),
                        "net_colors": view.board.target.and_then(|target| app.board_appearance.net_palette(target, true))
                            .map(|palette| palette.iter().map(|(net, color)| json!({"net":net,"color":crate::board_appearance::hex(*color)})).collect::<Vec<_>>())
                            .unwrap_or_default(),
                        "ratsnest_visible": view.board.target.and_then(|target| app.session.project().and_then(|project| project.board_view(target)))
                            .filter(|board| board.has_accepted_connectivity()).map(|_| !view.board.hidden_layers.contains(crate::editor_view::RATSNEST_KEY)),
                        "active_layer": view.board.active_layer,
                        "flipped": view.camera.mirrored(),
                        "layer_colors": view.board.target.and_then(|target|app.session.project().and_then(|project|project.board_view(target)))
                            .map(|board|board.layers().iter().map(|layer|json!({"layer":layer.id,"color":crate::board_appearance::hex(app.board_appearance.color(board,layer)),"overridden":app.board_appearance.overridden(board.target,&layer.id.to_string())})).collect::<Vec<_>>()),
                        "copper_colors": view.board.target.and_then(|target|app.session.project().and_then(|project|project.board_view(target)))
                            .map(|board|board.layers().iter().filter(|layer|layer.purpose==pcbcraft_engine::board::setup::LayerPurpose::Copper)
                                .map(|layer|json!({"layer":layer.id,"color":crate::board_appearance::hex(app.board_appearance.color(board,layer)),"overridden":app.board_appearance.overridden(board.target,&layer.id.to_string())})).collect::<Vec<_>>()),
                        "drawing_selection": view.board.drawing.selected,
                        "drawing_tool": view.board.drawing.tool.map(|tool| match tool {crate::board_drawing::Tool::Lines=>"lines",crate::board_drawing::Tool::Rectangle=>"rectangle",crate::board_drawing::Tool::Circle=>"circle",crate::board_drawing::Tool::Arc=>"arc",crate::board_drawing::Tool::Code=>"code"}),
                    })),
                });
                // Added outside the literal above, which is at serde_json's macro recursion limit.
                entry["grid_snap"] = json!(view.camera.snap_enabled());
                // A pane lists its cached documents too; this names the one it displays.
                entry["displayed_view"] = json!(app.views.displayed(id).map(|shown| shown.0));
                if let Some(board) = entry["board"].as_object_mut() {
                    board.insert("dim_inactive_layers".into(), json!(view.board.dim_inactive_layers()));
                    board.insert("force_vectors_visible".into(), json!(view.board.force_vectors_visible()));
                    board.insert("dimensions_visible".into(), json!(view.board.dimensions_visible()));
                    board.insert("relations_visible".into(), json!(view.board.relations_visible()));
                    board.insert("test_points_visible".into(), json!(view.board.test_points_visible()));
                    board.insert("compare".into(), view.board.compare.inspect());
                }
                entry["selected_hierarchy"] = json!(view.schematic.selected_hierarchy.map(|(kind, id)| json!({"kind": kind.name(), "id": kind.object_id(id)})));
                entry["selected_bus"] = json!(view.schematic.selected_bus().map(crate::bus::Item::object_id));
                if view.workspace == Workspace::Board && !view.auxiliary() {
                    entry["board"]["target"] = json!(view.board.target);
                    entry["board"]["edit_selection"] = json!(view.board.target.and_then(|target| app.session.project()?.board_view(target))
                        .map(|board| crate::board_clipboard::selection_in(&view.board, board)));
                    // The armed routing tool, as `drawing_tool` names the drawing one: `track`
                    // (Route › Track), `via`, `pair`, `track_group`, `tune`, `follow_circle`, `radius` or null.
                    let tracks = &view.board.tracks;
                    entry["board"]["route_tool"] = json!(if tracks.pair.tool {
                        Some("pair")
                    } else if tracks.bundle.tool {
                        Some("track_group")
                    } else if tracks.tune.tool {
                        Some("tune")
                    } else if tracks.radius.active {
                        Some(if tracks.radius.guided { "follow_circle" } else { "radius" })
                    } else if tracks.via_tool {
                        Some("via")
                    } else {
                        tracks.tool.then_some("track")
                    });
                    // `only` lists the nets still drawn; otherwise `nets` lists the hidden ones.
                    entry["board"]["ratsnest_nets"] =
                        json!({"only": view.board.ratsnest_nets.only(), "nets": view.board.ratsnest_nets.nets()});
                    entry["board"]["ratsnest_classes"] = json!({
                        "only": view.board.ratsnest_classes.only(),
                        "classes": view.board.ratsnest_classes.classes(),
                        "colors": view.board.ratsnest_classes.colors_hex(),
                    });
                    entry["board"]["selected_straight_track"] = json!(view.board.target
                        .and_then(|target| app.session.project()?.board_view(target))
                        .and_then(|board| crate::board_clipboard::selected_straight_track(view, board)));
                }
                entry["highlighted_net"] = crate::net_highlight::probe_target(view).and_then(|target| {
                    app.views.net_probe_for(id, &app.session).map(|probe| probe.inspect(id, target))
                }).unwrap_or(Value::Null);
                Some((id, entry))
            })
            .unzip();
        for (view, report) in views.iter_mut().zip(app.views.inspect_counterparts(&ids, &app.session, COUNTERPART_REPORT_BYTES)) {
            view["inspection_counterparts"] = report;
        }
        let mut inspection = json!({
            "revision": app.session.revision(),
            "unsaved": app.files.dirty(&app.session),
            "file_operation": app.files.busy(),
            "file": app.files.inspect(&app.session),
            "last_fabrication_export": app.fabrication_exports.latest(&app.session).map(|path| path.display().to_string()),
            "dialog_open": dialog_open,
            "text_editing": app.views.editing_text(),
            "home": app.home,
            "workspace": app.workspace_key(),
            "message": app.message,
            "windows": windows,
            "library_editors":pin_remap.map_or_else(|| app.library_editors.inspect(), |(_, review)| app.library_editors.inspect_with_remap(review)),
            "library_destinations":app.inspect_library_destinations(),
            "library_item_deletion":app.inspect_library_item_deletion(),
            "library_git":app.library_sources.git_status(),
            "part_dependency_updates":app.part_updates,
            "views": views,
            "arrangements": {
                "active": app.arrangements.active(),
                "tabs": app.arrangements.tabs().into_iter().map(|(id, name)| json!({"id": id, "name": name})).collect::<Vec<_>>(),
            },
            "preferences": inspect_preferences(&app.preferences),
            "library_preferences": app.library_preferences,
        });
        // Added outside the literal above, which is near serde_json's macro recursion limit.
        inspection["view_presets"] = app.view_presets.inspect();
        #[cfg(not(target_arch = "wasm32"))]
        {
            inspection["library_sources"] = app.library_sources.folder_status(app.session.libraries());
            inspection["versions"] = app.inspect_versions();
            inspection["version_restore"] = app.inspect_version_restores();
        }
        // The dialog report is desktop-only, like live control; the browser build reports null.
        #[cfg(not(target_arch = "wasm32"))]
        {
            inspection["dialog"] = dialog.map_or(Value::Null, |report| report.to_json());
        }
        #[cfg(target_arch = "wasm32")]
        {
            inspection["dialog"] = Value::Null;
        }
        fit_optional_detail(&mut inspection, |reply| pcbcraft_mcp::live::check_reply_size(reply).is_ok());
        inspection
    }

    impl PcbApp {
        /// The window that shows `id`, or a reason naming the stale ID.
        pub(crate) fn view_window(&self, id: ViewId) -> Result<HostId, String> {
            self.views.owner(id).ok_or_else(|| format!("There is no open view {}. Inspect the editor for the current view IDs.", id.0))
        }

        /// Check an arrangement command as the tabs and their forms do, so a refusal names its
        /// reason; the accepted action is applied after the windows draw, like a tab click.
        fn arrangement_action(&self, id: &str, params: &Value) -> Result<Action, String> {
            if let Some(error) = self.arrangement_unavailable() {
                return Err(error.into());
            }
            if self.home {
                return Err("Home is showing. Return to the workspace first (app.set_home).".to_owned());
            }
            let tabs = self.arrangements.tabs();
            if tabs.is_empty() {
                return Err("The project's arrangements aren't ready yet. Try again.".to_owned());
            }
            let known = |key: &str| -> Result<Option<u64>, String> {
                match params.get(key).and_then(Value::as_u64) {
                    Some(arrangement) if !tabs.iter().any(|(tab, _)| *tab == arrangement) => {
                        Err(format!("There is no arrangement {arrangement}. Inspect the editor for the current arrangement IDs."))
                    }
                    found => Ok(found),
                }
            };
            let target = known("arrangement")?;
            let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
            let named = |except| self.arrangements.name_error(name, except).map_or(Ok(()), |error| Err(error.to_owned()));
            match (id, target) {
                ("arrangement.select", Some(arrangement)) => Ok(Action::Select(arrangement)),
                ("arrangement.rename", Some(arrangement)) => {
                    named(Some(arrangement))?;
                    Ok(Action::Rename { id: arrangement, name: name.trim().to_owned() })
                }
                ("arrangement.delete", Some(_)) if tabs.len() <= 1 => Err("This is the only arrangement, which stays.".to_owned()),
                ("arrangement.delete", Some(arrangement)) => Ok(Action::Remove(arrangement)),
                ("arrangement.create", _) => {
                    named(None)?;
                    if tabs.len() >= 32 {
                        return Err("An arrangement collection can contain up to 32 arrangements.".to_owned());
                    }
                    let single = params.get("single_view").and_then(Value::as_bool) == Some(true);
                    let start = match known("copy_of")? {
                        Some(_) if single => return Err("Give single_view or copy_of, not both.".to_owned()),
                        Some(source) => Start::Copy(source),
                        None if single => Start::SingleView,
                        None => Start::Current,
                    };
                    Ok(Action::Create { name: name.trim().to_owned(), start })
                }
                _ => Err(format!("unknown command `{id}`")),
            }
        }

        /// Run `act` with `host`'s panels and focused view bound, then rebind the main window,
        /// as drawing a detached window does.
        fn in_window(&mut self, host: HostId, act: impl FnOnce(&mut Self)) {
            self.bind_editor_host(host);
            act(self);
            self.bind_editor_host(self.views.main);
        }

        /// Start a STEP preview from `app.preview_step` and return its compact start acknowledgment
        /// so live clients receive `request_id` even when inspection is omitted or disabled.
        fn run_preview_step_command(&mut self, ctx: &Context, params: &Value) -> Result<Value, String> {
            let view = ViewId(params["view"].as_u64().ok_or("Choose a 3D render pane.")?);
            self.view_window(view)?;
            let path = std::path::PathBuf::from(params["path"].as_str().ok_or("Choose a STEP path.")?);
            let request_id = self.preview_step(ctx, view, Some(path), params["y_up"].as_bool() == Some(true))?;
            Ok(json!({"step_reference": {"view": view.0, "request_id": request_id, "pending": true}}))
        }

        /// Read the current STEP reference state for `app.inspect_step` and return it as top-level
        /// `step_reference` so live clients can poll completion even when full `inspect_editor`
        /// exceeds the live wire limit.
        fn run_inspect_step_command(&mut self, ctx: &Context, params: &Value) -> Result<Value, String> {
            let view = ViewId(params["view"].as_u64().ok_or("Choose a 3D render pane.")?);
            self.view_window(view)?;
            let status = self.inspect_step(ctx, view)?;
            Ok(json!({"step_reference": status}))
        }

        /// Validate and run one window command, returning any compact command-specific
        /// acknowledgment fields to merge into both inspected and `inspect: false` live replies.
        pub fn run_window_command_result(&mut self, ctx: &Context, id: &str, params: &Value) -> Result<Option<Value>, String> {
            if matches!(id, "app.preview_step" | "app.inspect_step") {
                let command = CATALOG.iter().find(|command| command.id == id).ok_or_else(|| format!("unknown command `{id}`"))?;
                command.check(params)?;
                return if id == "app.preview_step" {
                    self.run_preview_step_command(ctx, params).map(Some)
                } else {
                    self.run_inspect_step_command(ctx, params).map(Some)
                };
            }
            self.run_window_command(ctx, id, params).map(|()| None)
        }

        /// Validate and run one window command through the handler its control uses. Call it on
        /// the editor thread with the main window bound. The live refusal normally requires no
        /// dialog/file operation; addressed remap and item-deletion phases are modal exceptions.
        /// A refused command changes nothing.
        pub fn run_window_command(&mut self, ctx: &Context, id: &str, params: &Value) -> Result<(), String> {
            let command = CATALOG.iter().find(|command| command.id == id).ok_or_else(|| format!("unknown command `{id}`"))?;
            command.check(params)?;
            if id == "app.compare_board" {
                let view = ViewId(params["view"].as_u64().ok_or("Choose a PCB Layout pane.")?);
                self.view_window(view)?;
                let path = std::path::PathBuf::from(params["path"].as_str().ok_or("Choose a project path.")?);
                return self.compare_board(ctx, view, Some(path));
            }
            if id == "app.open_fabrication_package" || id == "app.set_fabrication_layer" {
                let id_view = ViewId(params["view"].as_u64().ok_or("Choose a Manufacturing pane.")?);
                self.view_window(id_view)?;
                if id == "app.open_fabrication_package" {
                    let path = std::path::PathBuf::from(params["path"].as_str().ok_or("Choose a ZIP path.")?);
                    return self.open_fabrication_package(ctx, id_view, Some(path));
                }
                let state = self.views.view_mut(id_view).and_then(|view| view.manufacturing.as_mut()).ok_or("Choose a Manufacturing pane.")?;
                state.set_layer(
                    params["filename"].as_str().ok_or("Choose a fabrication layer.")?,
                    params["visible"].as_bool().ok_or("Choose whether to show this layer.")?,
                )?;
                self.repaint_editors(ctx);
                return Ok(());
            }
            if id == "app.board_image" {
                let view = ViewId(params["view"].as_u64().ok_or("Choose a 3D render pane.")?);
                self.view_window(view)?;
                return self.board_image_action(ctx, view, params["action"].as_str().ok_or("Choose a board render action.")?);
            }
            if id == "app.preview_step" {
                return self.run_preview_step_command(ctx, params).map(|_| ());
            }
            if id == "app.inspect_step" {
                return self.run_inspect_step_command(ctx, params).map(|_| ());
            }
            if id == "app.clear_step" {
                let view = ViewId(params["view"].as_u64().ok_or("Choose a 3D render pane.")?);
                self.view_window(view)?;
                return self.clear_step(ctx, view);
            }
            if id == "app.set_render_board" {
                let view = ViewId(params["view"].as_u64().ok_or("Choose a 3D render pane.")?);
                self.view_window(view)?;
                let board = params["board"].as_str().ok_or("Choose a board.")?;
                let project = self.session.project().ok_or("Open a project first.")?;
                let target = project.resolve_board(Some(board)).map_err(|error| error.to_string())?;
                return self.set_render_board(ctx, view, target);
            }
            if id == "app.set_workspace" {
                let source = ViewId(params["view"].as_u64().unwrap_or_else(|| self.views.hosts[&self.views.main].focused.0));
                let host = self.views.owner(source).ok_or("Unknown source view ID.")?;
                self.bind_editor_host(host);
                self.activate_editor(ctx, source);
                let placement = match params["placement"].as_str() {
                    Some("beside") => pcbcraft_chrome::workspace::Placement::Beside,
                    Some("window") => pcbcraft_chrome::workspace::Placement::Window,
                    _ => pcbcraft_chrome::workspace::Placement::Here,
                };
                let result = self.enter_workspace(ctx, params["workspace"].as_str().unwrap_or_default(), placement);
                self.bind_editor_host(self.views.main);
                return result;
            }
            if matches!(
                id,
                "app.library_source"
                    | "app.library_browse"
                    | "app.library_catalog_edit"
                    | "app.library_delete_part"
                    | "app.library_delete_symbol"
                    | "app.library_delete_footprint"
            ) {
                return self.library_workspace_command(ctx, id, params);
            }
            if id.starts_with("app.part_") {
                return self.part_document_command(ctx, id, params);
            }
            if id.starts_with("app.library_") {
                return self.library_command(ctx, id, params);
            }
            if (id.starts_with("arrangement.")
                || id == "window.set_panel"
                || id == "window.set_net_inspector_query"
                || id == "window.set_catalog_collection"
                || id == "window.set_catalog_mode"
                || id == "window.set_catalog_query"
                || (id.starts_with("view.")
                    && !matches!(
                        id,
                        "view.focus"
                            | "view.split"
                            | "view.reorder"
                            | "view.open_beside"
                            | "view.open_window"
                            | "view.detach"
                            | "view.dock"
                            | "view.close"
                            | "view.fit"
                            | "view.pan_mode"
                            | "view.orbit_mode"
                            | "view.zoom_mode"
                            | "view.set_panel_position"
                    )))
                && self.session.project().is_none()
            {
                return Err("No project is open. Open or create one first.".to_owned());
            }
            self.bind_editor_host(self.views.main);
            let view = params.get("view").and_then(Value::as_u64).map(ViewId);
            let window = params.get("window").and_then(Value::as_u64).map(HostId);
            let window = match window {
                Some(window) if !self.views.hosts.contains_key(&window) => {
                    return Err(format!("There is no open window {}. Inspect the editor for the current window IDs.", window.0));
                }
                window => window,
            };
            let view = match view {
                Some(view) => Some((view, self.view_window(view)?)),
                None => None,
            };
            if let Some((view, _)) = view {
                let state = self.views.view(view).ok_or("The addressed view closed")?;
                if !state.auxiliary() && self.session.project().is_none() {
                    return Err("No project is open.".into());
                }
                // A cached document's ID addresses its pane, so the displayed document decides.
                if id == "view.reveal_counterpart"
                    && self.views.displayed(view).and_then(|shown| self.views.view(shown)).is_none_or(|shown| shown.auxiliary())
                {
                    return Err("Reveal needs a schematic or PCB Layout view. Inspect the editor for one.".into());
                }
                let render = state.render.is_some();
                if render && matches!(id, "view.center" | "view.zoom") {
                    return Err(
                        "This command requires a 2D canvas. For 3D Render, use view.fit, view.zoom_to_selection or view.set_render_orientation."
                            .into(),
                    );
                }
                let render_command = render
                    && matches!(
                        id,
                        "view.set_render_orientation"
                            | "view.set_render_card"
                            | "view.set_render_visibility"
                            | "view.highlight_net"
                            | "view.set_render_opacity"
                            | "view.set_layer"
                            | "view.zoom_to_selection"
                            | "view.select_footprints"
                    );
                if state.auxiliary()
                    && !render_command
                    && !matches!(
                        id,
                        "view.focus"
                            | "view.split"
                            | "view.reorder"
                            | "view.open_beside"
                            | "view.open_window"
                            | "view.detach"
                            | "view.dock"
                            | "view.close"
                            | "view.fit"
                            | "view.pan_mode"
                            | "view.orbit_mode"
                            | "view.zoom_mode"
                            | "view.set_panel_position"
                            | "view.set_workspace"
                    )
                {
                    return Err("Use app.library_view for definition selection and navigation.".into());
                }
            }
            match (id, view, window) {
                ("app.update_pcb", Some((view, _)), _) => self.begin_board_update(view)?,
                ("view.focus", Some((view, host)), _) => self.in_window(host, |app| app.activate_editor(ctx, view)),
                ("view.split", Some((view, host)), _) => {
                    let split = params["split"].as_bool() == Some(true);
                    self.in_window(host, |app| {
                        app.activate_editor(ctx, view);
                        app.split_editors(ctx, split);
                    });
                }
                ("view.reorder", Some((view, host)), _) => {
                    let target = ViewId(params["target"].as_u64().unwrap_or_default());
                    if self.view_window(target)? != host
                        || self.views.hosts.get(&host).and_then(|host| host.layout.group(view)).is_some_and(|group| group.views().contains(&target))
                    {
                        return Err("Choose another pane in the same window.".into());
                    }
                    let target =
                        self.views.view(target).and_then(|view| view.control_input(&self.session)).ok_or("The destination pane is unavailable.")?;
                    self.apply_view_action(ctx, view, ViewAction::Reorder(target));
                }
                ("view.close", Some((view, host)), _) if host == self.views.main && !self.views.hosts.get(&host).is_some_and(|host| host.split()) => {
                    return Err(format!("View {} is the main window's only view, which stays open. Close another view or window instead.", view.0));
                }
                ("view.open_beside", Some((view, _)), _) if params.get("beside").is_some() => {
                    let target = ViewId(params["beside"].as_u64().unwrap_or_default());
                    self.view_window(target)?;
                    let target =
                        self.views.view(target).and_then(|view| view.control_input(&self.session)).ok_or("The destination pane is unavailable.")?;
                    self.apply_view_action(ctx, view, ViewAction::OpenInto(target, split_side(params)));
                }
                ("view.dock", Some((view, host)), _)
                    if params.get("beside").is_some() || params.get("side").is_some() || params.get("scope").is_some() =>
                {
                    let target = ViewId(params.get("beside").and_then(Value::as_u64).ok_or("Choose a destination pane with `beside`.")?);
                    let side = split_side(params);
                    let window = params["scope"].as_str() == Some("window");
                    if window && side.is_none() {
                        return Err("Choose a side for the full-window split.".into());
                    }
                    if window && self.view_window(target)? == host && self.views.hosts[&host].layout.visible_views().len() == 1 {
                        return Err("A full-window move requires another pane in the window.".into());
                    }
                    if self.view_window(target)? == host && side.is_none() {
                        return Err("Docking requires a destination pane in another window of this instance.".into());
                    }
                    if !window
                        && self.views.hosts.get(&host).and_then(|host| host.layout.group(view)).is_some_and(|group| group.views().contains(&target))
                    {
                        return Err("Choose another pane as the split destination.".into());
                    }
                    let target =
                        self.views.view(target).and_then(|view| view.control_input(&self.session)).ok_or("The destination pane is unavailable.")?;
                    let action = if window {
                        ViewAction::MoveToWindow(target, side.ok_or("Choose a side for the full-window split.")?)
                    } else {
                        side.map_or(ViewAction::MoveBeside(target), |side| ViewAction::MoveTo(target, side))
                    };
                    self.apply_view_action(ctx, view, action);
                }
                ("view.dock", Some((view, host)), _) if host == self.views.main => {
                    return Err(format!("View {} is already in the main window.", view.0));
                }
                ("view.open_beside" | "view.close" | "view.open_window" | "view.detach" | "view.dock", Some((view, _)), _) => {
                    let action = match id {
                        "view.open_beside" => split_side(params).map_or(ViewAction::OpenBeside, ViewAction::OpenAt),
                        "view.close" => ViewAction::Close,
                        "view.open_window" => ViewAction::NewWindow,
                        "view.detach" => ViewAction::Detach,
                        _ => ViewAction::Dock,
                    };
                    self.apply_view_action(ctx, view, action);
                }
                ("view.fit", Some((view, _)), _) => {
                    if let Some(document) = self.bind_library_view(view) {
                        self.fit_library_document(document);
                    } else {
                        // This fit wins over a reveal still waiting for the view's paint.
                        self.views.drop_pending_reveal(view);
                        self.fit_view(view);
                    }
                }
                (id, Some((view, _)), _) if crate::nav_mode::toggle_mode(id).is_some() => {
                    if let Some(mode) = crate::nav_mode::toggle_mode(id)
                        && let Some(view) = self.views.view_mut(view)
                    {
                        // The Parts Library browser and the unavailable-document placeholder have no canvas
                        // to navigate, and `nav_mode_shortcuts` skips both, so Escape could not stop a mode.
                        if view.library.is_some() {
                            return Err("Pan, Orbit and Zoom Mode are not available in the Parts Library browser.".into());
                        }
                        if view.shows_unavailable_document() {
                            return Err("Pan, Orbit and Zoom Mode are not available while the view's document is unavailable.".into());
                        }
                        let on = params.get("on").and_then(Value::as_bool);
                        view.nav_toggle.apply_command(mode, on, None);
                    }
                }
                (
                    "view.set_render_orientation" | "view.set_render_card" | "view.set_render_visibility" | "view.set_render_opacity",
                    Some((view, _)),
                    _,
                ) => {
                    return self.set_render_presentation(ctx, view, id, params);
                }
                ("view.zoom_to_selection", Some((view, _)), _) => {
                    self.zoom_to_selection(ctx, view)?;
                    // This framing wins over a reveal still waiting for the view's paint.
                    self.views.drop_pending_reveal(view);
                }
                // Every editor repaints below, which also paints a newly shown sheet.
                ("view.reveal_counterpart", Some((view, _)), _) => self.reveal_counterpart(self.views.displayed(view).unwrap_or(view)),
                ("view.center", Some((view, _)), _) => {
                    let at = point(&params["at"]).ok_or("`at` must be a point")?;
                    // This centering wins over a reveal still waiting for the view's paint.
                    self.views.drop_pending_reveal(view);
                    if let Some(view) = self.views.view_mut(view) {
                        view.camera.center_on(at);
                    }
                }
                ("view.zoom", Some((view, _)), _) => {
                    let percent = params["zoom_percent"].as_u64().unwrap_or(100);
                    if let Some(view) = self.views.view_mut(view) {
                        view.camera.set_zoom(percent as f32 / 100.0);
                    }
                }
                ("view.navigate_layer", Some((view, _)), _) => self.navigate_board_layer(view, params["direction"].as_str().unwrap_or_default())?,
                ("view.set_ratsnest_visibility", Some((view, _)), _) => {
                    let state =
                        self.views.view(view).filter(|view| view.workspace == Workspace::Board).ok_or("The addressed view must show a board")?;
                    let board = state
                        .board
                        .target
                        .and_then(|target| self.session.project().and_then(|project| project.board_view(target)))
                        .ok_or("The view's board is unavailable")?;
                    if !board.has_accepted_connectivity() {
                        return Err("This board has no accepted connectivity".into());
                    }
                    self.views
                        .view_mut(view)
                        .ok_or("The addressed view closed")?
                        .board
                        .set_ratsnest_visibility(params["visible"].as_bool() == Some(true));
                }
                ("view.set_ratsnest_net", Some((view, _)), _) => {
                    let net = params
                        .get("net")
                        .map(|net| uuid::Uuid::parse_str(net.as_str().unwrap_or_default()).map_err(|_| "Expected a persistent net UUID"))
                        .transpose()?;
                    self.set_ratsnest_net(view, params["action"].as_str().unwrap_or_default(), net)?;
                }
                ("view.set_ratsnest_class", Some((view, _)), _) => {
                    let class = params
                        .get("class")
                        .map(|class| uuid::Uuid::parse_str(class.as_str().unwrap_or_default()).map_err(|_| "Expected a net-class UUID"))
                        .transpose()?;
                    self.set_ratsnest_class(view, params["action"].as_str().unwrap_or_default(), class)?;
                }
                ("view.set_ratsnest_class_color", Some((view, _)), _) => {
                    let class = uuid::Uuid::parse_str(params["class"].as_str().unwrap_or_default()).map_err(|_| "Expected a net-class UUID")?;
                    let rgb = params["color"].as_str().map(crate::board_appearance::parse_color).transpose()?;
                    self.set_ratsnest_class_color(view, class, rgb)?;
                }
                ("view.set_net_names_visibility", Some((view, _)), _) => {
                    let state =
                        self.views.view_mut(view).filter(|view| view.workspace == Workspace::Board).ok_or("The addressed view must show a board")?;
                    state.board.set_net_names_visibility(params["visible"].as_bool() == Some(true));
                }
                ("view.set_net_colors_visibility", Some((view, _)), _) => {
                    let state =
                        self.views.view_mut(view).filter(|view| view.workspace == Workspace::Board).ok_or("The addressed view must show a board")?;
                    state.board.set_net_colors_visible(params["visible"].as_bool() == Some(true));
                }
                ("view.set_relation_visibility", Some((view, _)), _) => {
                    let (dimensions, relations) = (params["dimensions"].as_bool(), params["relations"].as_bool());
                    if dimensions.is_none() && relations.is_none() {
                        return Err("Give `dimensions`, `relations` or both".into());
                    }
                    let state =
                        self.views.view_mut(view).filter(|view| view.workspace == Workspace::Board).ok_or("The addressed view must show a board")?;
                    if let Some(visible) = dimensions {
                        state.board.set_dimensions_visible(visible);
                    }
                    if let Some(visible) = relations {
                        state.board.set_relations_visible(visible);
                    }
                }
                ("view.set_test_point_visibility", Some((view, _)), _) => {
                    let state =
                        self.views.view_mut(view).filter(|view| view.workspace == Workspace::Board).ok_or("The addressed view must show a board")?;
                    state.board.set_test_points_visible(params["visible"].as_bool() == Some(true));
                }
                ("view.set_dim_inactive_layers", Some((view, _)), _) => {
                    let state =
                        self.views.view_mut(view).filter(|view| view.workspace == Workspace::Board).ok_or("The addressed view must show a board")?;
                    state.board.set_dim_inactive_layers(params["dim"].as_bool() == Some(true));
                }
                ("view.set_force_vectors", Some((view, _)), _) => {
                    let state =
                        self.views.view(view).filter(|view| view.workspace == Workspace::Board).ok_or("The addressed view must show a board")?;
                    let board = state
                        .board
                        .target
                        .and_then(|target| self.session.project().and_then(|project| project.board_view(target)))
                        .ok_or("The view's board is unavailable")?;
                    if !board.has_accepted_connectivity() {
                        return Err("This board has no accepted connectivity".into());
                    }
                    self.views
                        .view_mut(view)
                        .ok_or("The addressed view closed")?
                        .board
                        .set_force_vectors_visible(params["visible"].as_bool() == Some(true));
                }
                ("view.set_net_color", Some((view, _)), _) => {
                    let net = uuid::Uuid::parse_str(params["net"].as_str().unwrap_or_default()).map_err(|_| "Expected a persistent net UUID")?;
                    let rgb = params["color"].as_str().map(crate::board_appearance::parse_color).transpose()?;
                    self.set_net_color(view, net, rgb)?;
                }
                ("view.set_board_flipped", Some((view, _)), _) => {
                    let state =
                        self.views.view_mut(view).filter(|view| view.workspace == Workspace::Board).ok_or("The addressed view must show a board")?;
                    state.camera.set_mirrored(params["flipped"].as_bool() == Some(true));
                }
                ("view.set_layer_color", Some((view, _)), _) => {
                    let rgb = params["color"].as_str().map(crate::board_appearance::parse_color).transpose()?;
                    self.set_layer_color(view, params["layer"].as_str().unwrap_or_default(), rgb)?;
                }
                ("view.set_layer_visibility", Some((view, _)), _) => {
                    let state =
                        self.views.view(view).filter(|view| view.workspace == Workspace::Board).ok_or("The addressed view must show a board")?;
                    let target = state.board.target.ok_or("No board is bound to this view")?;
                    let board = self.session.project().and_then(|project| project.board_view(target)).ok_or("The view's board is unavailable")?;
                    let active_only = params["mode"].as_str() == Some("active");
                    if active_only && !board.layers().iter().any(|layer| state.board.active_layer.as_deref() == Some(layer.id.to_string().as_str())) {
                        return Err("Select an active layer first".into());
                    }
                    let layers = board.layers().iter().map(|layer| layer.id.to_string()).collect::<Vec<_>>();
                    self.views.view_mut(view).ok_or("The addressed view closed")?.board.set_layer_visibility(layers, active_only);
                    // An inspected land this hides leaves the inspection before the reply reports it.
                    self.views.sync(&self.session);
                }
                ("view.apply_preset", Some((view, _)), _) => self.apply_view_preset(view, params["preset"].as_str().unwrap_or_default())?,
                ("view.save_preset", Some((view, _)), _) => {
                    self.save_view_preset(view, params["name"].as_str().unwrap_or_default(), params["replace"].as_bool() == Some(true))?;
                }
                ("view.rename_preset", _, _) => {
                    self.rename_view_preset(params["preset"].as_str().unwrap_or_default(), params["name"].as_str().unwrap_or_default())?;
                }
                ("view.delete_preset", _, _) => self.delete_view_preset(params["preset"].as_str().unwrap_or_default())?,
                ("view.set_layer", Some((view, _)), _) => {
                    if self.views.view(view).is_some_and(|view| view.render.is_some()) {
                        if params["active"].as_bool() == Some(true) {
                            return Err("3D Render has no active drawing layer.".into());
                        }
                        let visible = params["visible"].as_bool().ok_or("Choose whether to show the 3D layer.")?;
                        return self.set_render_layer(ctx, view, params["layer"].as_str().unwrap_or_default(), visible);
                    }
                    let target = self
                        .views
                        .view(view)
                        .filter(|view| view.workspace == Workspace::Board)
                        .and_then(|view| view.board.target)
                        .ok_or("The addressed view must show a board")?;
                    let layer = params["layer"].as_str().unwrap_or_default();
                    if !self
                        .session
                        .project()
                        .and_then(|project| project.board_view(target))
                        .is_some_and(|board| board.layers().iter().any(|record| record.id.to_string() == layer))
                    {
                        return Err("Unknown layer on this view's board".into());
                    }
                    self.views.view_mut(view).ok_or("The addressed view closed")?.board.set_layer(
                        layer,
                        params["active"].as_bool() == Some(true),
                        params["visible"].as_bool(),
                    );
                    self.views.sync(&self.session);
                }
                ("view.set_panel_position", Some((view, _)), _) => self.set_panel_position(view, params)?,
                ("view.go_to_part_or_pin", Some((view, _)), _) => self.go_to_part_or_pin(view, params["query"].as_str().unwrap_or_default())?,
                ("view.locate_track", Some((view, _)), _) => {
                    let project = self.session.project().ok_or("Open a project first.")?;
                    let board = project.resolve_board(params["board"].as_str()).map_err(|error| error.to_string())?;
                    let track = params["track"].as_str().and_then(|id| id.parse().ok()).ok_or("Choose a straight track UUID.")?;
                    self.locate_straight_track(
                        view,
                        board,
                        track,
                        params["history_root_revision"].as_u64().ok_or("The project opening is required.")?,
                        params["expected_revision"].as_u64().ok_or("The result revision is required.")?,
                    )?;
                }
                ("view.select_connectivity", Some((id, _)), _) => {
                    if params["expected_revision"].as_u64() != Some(self.session.revision())
                        || params["history_root_revision"].as_u64() != Some(self.session.history_root_revision())
                    {
                        return Err("Connectivity selection requires the current project revision and opening.".into());
                    }
                    self.select_connectivity(id, pcbcraft_engine::board::connectivity_selection::Target::parse(&params["target"])?)?;
                }
                ("view.highlight_net", Some((id, _)), _) => {
                    if params["expected_revision"].as_u64() != Some(self.session.revision())
                        || params["history_root_revision"].as_u64() != Some(self.session.history_root_revision())
                    {
                        return Err("Net highlighting requires the current project revision and opening.".into());
                    }
                    let view = self.views.view(id).ok_or("The source pane is unavailable.")?;
                    let target = crate::net_highlight::Request::parse(&params["target"])?.resolve(view, &self.session)?;
                    self.views.set_net_probe(id, &self.session, target, self.preferences.selection_follow)?;
                }
                ("view.select_inspection", Some((view, _)), _) => {
                    if params["expected_revision"].as_u64() != Some(self.session.revision())
                        || params["history_root_revision"].as_u64() != Some(self.session.history_root_revision())
                    {
                        return Err("Inspection selection requires the current project revision and opening".into());
                    }
                    self.select_inspection(
                        view,
                        crate::inspection_selection::parse(&params["targets"])?,
                        params["mode"].as_str().unwrap_or("replace"),
                    )?;
                }
                ("view.set_selection_filters", Some((view, _)), _) => self.set_selection_filters(view, params)?,
                ("view.set_grid", Some((view, _)), _) => {
                    let (spacing, snap) = (params["spacing_nm"].as_i64(), params["snap"].as_bool());
                    if spacing.is_none() && snap.is_none() {
                        return Err("view.set_grid needs spacing_nm, snap or both".into());
                    }
                    if let Some(spacing) = spacing {
                        self.set_view_grid(view, spacing);
                    }
                    if let Some(snap) = snap {
                        self.set_view_snap(view, snap);
                    }
                }
                ("view.select" | "view.select_footprints", Some((view, _)), _)
                    if self.views.view(view).map(|view| view.workspace)
                        != Some(if id == "view.select" { Workspace::Schematic } else { Workspace::Board })
                        && !(id == "view.select_footprints" && self.views.view(view).is_some_and(|view| view.render.is_some())) =>
                {
                    return Err(if id == "view.select" {
                        format!("View {} shows the PCB layout. Use view.select_footprints, or view.set_workspace to show its schematic.", view.0)
                    } else {
                        format!("View {} shows the schematic. Use view.select, or view.set_workspace to show the PCB layout.", view.0)
                    });
                }
                ("view.select_footprints", Some((view, _)), _) => {
                    let wanted = footprints(&params["footprints"]).ok_or("`footprints` must be a list of distinct footprint IDs")?;
                    let reference = params["element"].as_str() == Some("reference");
                    if reference && wanted.len() != 1 {
                        return Err("Reference selection requires exactly one footprint ID".into());
                    }
                    if self.views.view(view).is_some_and(|state| state.render.is_some()) {
                        if reference {
                            return Err("Reference selection needs a PCB view. Address a view that shows the PCB layout.".into());
                        }
                        self.views.select_from_render(view, wanted, &self.session, self.preferences.selection_follow)?;
                        self.repaint_editors(ctx);
                        return Ok(());
                    }
                    self.views.check_footprint_selection(view, &wanted, &self.session)?;
                    let previous = self.views.active.id();
                    self.views.bind(view);
                    self.views.active.cancel_gesture();
                    if reference {
                        if let Some(footprint) = wanted.into_iter().next() {
                            self.views.select_board_reference(footprint, &self.session, self.preferences.selection_follow);
                        }
                    } else {
                        self.views.select_board(wanted, &self.session, self.preferences.selection_follow);
                    }
                    self.views.bind(previous);
                }
                ("view.open_sheet", Some((view, _)), _) => {
                    let project = self.session.project().ok_or("no project is open")?;
                    let sheet = project.resolve_sheet(params["sheet"].as_str()).map_err(|e| e.to_string())?;
                    self.apply_browser_action(
                        ctx,
                        view,
                        crate::project_browser::Action::OpenDocument(crate::editor_view::DocumentTarget::Sheet(sheet)),
                    );
                }
                ("view.set_workspace", Some((view, _)), _) => {
                    let workspace = if params["workspace"].as_str() == Some("board") { Workspace::Board } else { Workspace::Schematic };
                    let placement = match params["placement"].as_str() {
                        Some("beside") => Placement::Beside,
                        Some("window") => Placement::Window,
                        _ => Placement::Here,
                    };
                    self.apply_view_action(ctx, view, ViewAction::Workspace { workspace, placement });
                }
                ("view.select", Some((view, _)), _) => {
                    let items = Selection::parse(&params["items"])
                        .ok_or("`items` must contain symbol/wire lists and optional named-net anchors or no-connect targets")?;
                    let mut filtered = items.clone();
                    if let Some(state) = self.views.view(view) {
                        state.filters.retain(&mut filtered, state.snapshot(&self.session).as_deref());
                    }
                    if filtered != items {
                        return Err("Some requested object types are disabled by this view's selection filters".into());
                    }
                    let mut present = items.clone();
                    if let Some(project) = self.views.view(view).and_then(|view| view.snapshot(&self.session)) {
                        present.retain(&project);
                    }
                    if present != items {
                        return Err("Some of those items aren't on this view's sheet. Inspect the project for current IDs.".to_owned());
                    }
                    let previous = self.views.active.id();
                    self.views.bind(view);
                    self.views.active.cancel_gesture();
                    self.select(items);
                    self.views.bind(previous);
                }
                (arrangement, _, _) if arrangement.starts_with("arrangement.") => {
                    let action = self.arrangement_action(id, params)?;
                    self.queue_arrangement(ctx, action);
                }
                ("window.set_net_inspector_query", _, Some(host)) => {
                    self.set_net_inspector_query(host, params["query"].as_str().ok_or("`query` must be search text")?)?
                }
                ("window.set_panel", _, Some(host)) => {
                    let panel = match params["panel"].as_str() {
                        Some("layers") => Panel::Layers,
                        Some("pours") => Panel::Pours,
                        Some("browser") => Panel::Browser,
                        Some("parts") => Panel::Parts,
                        Some("properties") => Panel::Properties,
                        Some("selection_filters") => Panel::Filters,
                        Some("comments") => Panel::Comments,
                        _ => Panel::Nets,
                    };
                    let open = params.get("open").and_then(Value::as_bool);
                    let collapsed = params.get("collapsed").and_then(Value::as_bool);
                    if open.is_none() && collapsed.is_none() {
                        return Err("`window.set_panel` needs `open`, `collapsed` or both".into());
                    }
                    let mut result = Ok(());
                    // Collapse first: it refuses every case `set_panel` refuses, so a failed call changes nothing.
                    self.in_window(host, |app| {
                        result = collapsed
                            .map_or(Ok(()), |collapsed| app.set_panel_collapsed(panel, collapsed))
                            .and_then(|()| open.map_or(Ok(()), |open| app.set_panel(ctx, panel, open)));
                    });
                    result?;
                }
                ("window.set_net_inspector_row", _, Some(host)) => self.set_net_inspector_row(
                    host,
                    params["section"]
                        .as_str()
                        .and_then(crate::net_inspector::Section::named)
                        .ok_or("`section` must be connected or across_sheets")?,
                    params["net"].as_str().ok_or("`net` must be a net name")?,
                    params["open"].as_bool().ok_or("`open` must be true or false")?,
                )?,
                ("window.set_catalog_mode", _, Some(host)) => {
                    self.catalog_window(host)?;
                    self.in_window(host, |app| {
                        app.parts.set_compact(ctx, params["mode"] == "compact");
                        if let Some(repeat) = params["repeat"].as_bool() {
                            app.parts.set_repeat(repeat);
                        }
                    });
                }
                ("window.set_catalog_collection", _, Some(host)) => {
                    self.set_catalog_collection(host, params["collection"].as_str().ok_or("`collection` must be a library choice")?)?
                }
                ("window.set_catalog_query", _, Some(host)) => {
                    self.set_catalog_query(host, params["query"].as_str().ok_or("`query` must be search text")?)?
                }
                ("window.set_ribbon_tab", _, Some(host)) => {
                    if self.views.hosts.get(&host).and_then(|host| self.views.view(host.focused)).is_some_and(|view| view.definition.is_some()) {
                        return Err("Use app.library_view to select the authoring ribbon tab.".into());
                    }
                    let name = params["tab"].as_str().unwrap_or_default();
                    let tab = crate::ribbon::tab_slot(name);
                    let board = self
                        .views
                        .hosts
                        .get(&host)
                        .and_then(|host| self.views.view(host.focused))
                        .is_some_and(|view| view.workspace == Workspace::Board);
                    let allowed: &[usize] = if board { &crate::ribbon::BOARD_TAB_ORDER } else { &crate::ribbon::TAB_ORDER };
                    if !allowed.contains(&tab) || (board && name == "capture") || (!board && matches!(name, "layout" | "route")) {
                        return Err(format!("This ribbon tab is available in the {} workspace.", if board { "schematic" } else { "PCB" }));
                    }
                    self.in_window(host, |app| app.ribbon_tab = tab);
                }
                ("window.set_browser_node", _, Some(host)) => self.set_browser_node(
                    host,
                    params["node"].as_str().ok_or("`node` must be a Browser row address")?,
                    params["open"].as_bool().ok_or("`open` must be true or false")?,
                )?,
                ("window.close", _, Some(host)) => {
                    if self.views.hosts.len() == 1 {
                        return Err("This is the last editor window. Close it in the editor, which asks about unsaved changes.".to_owned());
                    }
                    self.close_editor_host(host, ctx);
                }
                ("app.set_preferences", _, _) => {
                    let libraries = self.library_preferences.updated(params)?;
                    let (preferences, kept_schemes) = updated_preferences_in(self.preferences.clone(), params, ctx.system_theme())?;
                    self.preferences = preferences;
                    // As with a scheme saved or imported in Preferences, an open window's Cancel
                    // keeps one this command created or replaced and undoes only later edits.
                    if let Some(window) = self.dialog.preferences_window() {
                        for id in &kept_schemes {
                            window.keep_scheme_for_cancel(&self.preferences, id);
                        }
                        self.preferences_cancel = Some(window.rollback());
                    }
                    self.library_preferences = libraries;
                    self.sync_library_preferences();
                    // Live MCP runs after this frame's style sync, so apply a theme change now
                    // rather than on the next frame.
                    self.sync_style(ctx);
                }
                ("app.set_home", _, _) => {
                    self.library_editors.focus(None)?;
                    if params["shown"].as_bool() == Some(true) {
                        if !self.home {
                            self.show_home();
                        }
                    } else {
                        self.home = false;
                    }
                }
                ("file.close", _, _) => self.request_close_document(ctx)?,
                ("file.versions", _, _) => self.show_versions(ctx)?,
                ("file.restore_version", _, _) => self.restore_version(params["commit"].as_str().unwrap_or_default(), ctx)?,
                ("file.restore_local_version", _, _) => {
                    let destination = std::path::PathBuf::from(params["destination"].as_str().unwrap_or_default());
                    let as_folder = params["as_folder"].as_bool().unwrap_or(false);
                    self.restore_local_version(params["id"].as_str().unwrap_or_default(), destination, as_folder, ctx)?
                }
                ("file.save", _, _) => {
                    if self.session.project().is_none() {
                        return Err("No project is open.".to_owned());
                    }
                    if !self.files.has_location(&self.session) {
                        return Err("This project hasn't been saved to a location yet. Choose Save in the editor to pick one.".to_owned());
                    }
                    self.save_project_file(None, ctx);
                    if let Some(message) = self.message.clone() {
                        return Err(message);
                    }
                }
                ("file.save_as" | "file.archive_folder", _, _) => {
                    if self.session.project().is_none() {
                        return Err("No project is open.".to_owned());
                    }
                    if self.fabrication_exports.package_busy() {
                        return Err("Finish the current fabrication export first.".to_owned());
                    }
                    let format = if id == "file.archive_folder" {
                        if self.files.archive_source(&self.session).is_none() {
                            return Err("Open a project folder to archive it.".to_owned());
                        }
                        crate::SaveFormat::ArchiveFolder { trash_source: params["trash_source"].as_bool().unwrap_or(false) }
                    } else if params["format"] == "archive" {
                        crate::SaveFormat::Archive
                    } else {
                        crate::SaveFormat::Folder
                    };
                    let path = std::path::PathBuf::from(params["path"].as_str().unwrap_or_default());
                    self.files.save_to(&self.session, format, path, ctx)?;
                    self.message = None;
                    self.file_notice = None;
                }
                ("file.import_kicad", _, _) => {
                    if self.files.dirty(&self.session) {
                        return Err("Save the open project's changes before importing a KiCad file.".into());
                    }
                    let path = std::path::PathBuf::from(params["path"].as_str().unwrap_or_default());
                    let board = params["board"].as_str().map(std::path::PathBuf::from);
                    self.begin_kicad_import(crate::project_files::KiCadInput::Paths { source: path, board }, ctx)?;
                }
                ("file.import_easyeda", _, _) => {
                    if self.files.dirty(&self.session) {
                        return Err("Save the open project's changes before importing an EasyEDA file.".into());
                    }
                    let path = std::path::PathBuf::from(params["path"].as_str().unwrap_or_default());
                    self.begin_easyeda_import(crate::project_files::EasyedaInput::Paths { source: path }, ctx)?;
                }
                ("file.new_from_template", _, _) => {
                    // As with file.open, a live client saves first instead of answering the GUI's question.
                    if self.files.dirty(&self.session) {
                        return Err(
                            "The open project has unsaved changes. Save them first, or discard them in the editor, before starting a new project."
                                .to_owned(),
                        );
                    }
                    let template = crate::project_files::Template::Path(params["path"].as_str().unwrap_or_default().into());
                    let name = params["name"].as_str().unwrap_or_default().to_owned();
                    self.files.start_from_template(template, name, None, self.session.revision(), ctx)?;
                    self.message = None;
                    self.file_notice = None;
                }
                ("file.abandon", _, _) => self.stop_waiting_for_file(params["operation"].as_u64())?,
                (crate::kicad_import_ui::CLOSE_REPORT, _, _) => self.close_kicad_import_report()?,
                (crate::easyeda_import_ui::CLOSE_REPORT, _, _) => self.close_easyeda_import_report()?,
                ("file.open_example", _, _) => {
                    // As with file.open, a live client saves first instead of answering the GUI's question.
                    if self.files.dirty(&self.session) {
                        return Err(
                            "The open project has unsaved changes. Save them first, or discard them in the editor, before opening an example."
                                .to_owned(),
                        );
                    }
                    let example = crate::example_projects::find(params["example"].as_str().unwrap_or_default()).ok_or("Unknown example project.")?;
                    self.files.open_example(example, self.session.revision(), ctx)?;
                    self.message = None;
                    self.file_notice = None;
                }
                ("file.open", _, _) => {
                    // The GUI asks Save / Don't Save here; a live client saves first instead.
                    if self.files.dirty(&self.session) {
                        return Err(
                            "The open project has unsaved changes. Save them first, or discard them in the editor, before opening another project."
                                .to_owned(),
                        );
                    }
                    let path = std::path::PathBuf::from(params["path"].as_str().unwrap_or_default());
                    self.files.open_path(path, self.session.revision(), ctx)?;
                    self.message = None;
                    self.file_notice = None;
                }
                _ => return Err(format!("`{id}` can't run now")),
            }
            debug_assert!(self.views.host == self.views.main);
            self.sync_library_focus();
            self.repaint_editors(ctx);
            ctx.request_repaint_of(egui::ViewportId::ROOT);
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Every window command sits in a namespace that MCP routes to the window, and each one
        /// has a handler, so headless sessions refuse them and live discovery runs them all.
        #[test]
        fn window_commands_use_window_namespaces_and_unique_ids() {
            let mut seen = std::collections::BTreeSet::new();
            for command in CATALOG {
                assert!(pcbcraft_mcp::is_window_command(command.id), "{}", command.id);
                assert!(seen.insert(command.id), "{}", command.id);
                assert!(command.params.iter().all(|param| !param.summary.is_empty()));
            }
            assert!(!pcbcraft_engine::catalog().iter().any(|command| pcbcraft_mcp::is_window_command(command.id)));
        }

        /// Window and UI input commands are compared with the committed snapshot. Against an
        /// unchanged snapshot, detected breaking differences require a higher API version and
        /// other detected differences request a refresh; a rewrite needs prior-snapshot comparison.
        #[test]
        fn window_commands_match_the_committed_snapshot() {
            use pcbcraft_engine::command_api::{COMMAND_API_VERSION, SnapshotMismatch, check_snapshot};
            let snapshot: Value = serde_json::from_str(include_str!("../../../docs/schemas/command-contracts.json")).unwrap();
            let mut described = window_catalog();
            described.extend(crate::ui_automation::catalog());
            match check_snapshot(&snapshot, "window_commands", &described, COMMAND_API_VERSION) {
                Ok(()) => {}
                Err(SnapshotMismatch::Breaking(problems)) => panic!("{}", problems.join("\n")),
                Err(SnapshotMismatch::Stale { changes, section, api_version }) => panic!(
                    "{}\nin docs/schemas/command-contracts.json set \"command_api_version\": {api_version} and the \"window_commands\" section to:\n  \"window_commands\": {section}",
                    changes.join("\n")
                ),
            }
        }

        /// A library folder path is admitted by its UTF-8 byte length, the 4096-byte limit the library
        /// folder worker (`folder_locator`) and saved registrations enforce, so a non-ASCII path
        /// of at most 4096 characters but more bytes is refused at admission, not in the worker.
        /// `app.library_source` states the byte rule in its `path` description.
        #[test]
        fn library_folder_paths_use_utf8_bytes_and_file_paths_keep_character_limits() {
            let root = if cfg!(windows) { "C:\\" } else { "/" };
            let long = format!("{root}{}", "庫".repeat(1500));
            assert!(long.chars().count() <= 4096 && long.len() > 4096);
            assert!(Kind::LibraryFolderPath.validate(&json!(long)).is_err());
            assert!(Kind::Path.validate(&json!(long)).is_ok());
            let path_with_len = |length: usize| json!(format!("{root}{}", "a".repeat(length - root.len())));
            assert!(Kind::LibraryFolderPath.validate(&path_with_len(4096)).is_ok());
            assert!(Kind::LibraryFolderPath.validate(&path_with_len(4097)).is_err());
            let described = window_catalog().into_iter().find(|entry| entry["id"] == "app.library_source").expect("app.library_source in catalog");
            let path = &described["params"]["properties"]["path"];
            assert_eq!(path["maxLength"], 4096);
            assert!(path["description"].as_str().unwrap().contains("4096 UTF-8 bytes"), "{path}");
        }

        /// `app.library_source` advertises the library manifest's own limits for `new` + `path`
        /// metadata, so a schema-valid name, ID or license is not refused later by the manifest
        /// check, and admission refuses a longer value before any folder work starts.
        #[test]
        fn library_source_metadata_schema_matches_manifest_limits() {
            let described = window_catalog().into_iter().find(|entry| entry["id"] == "app.library_source").expect("app.library_source in catalog");
            let properties = &described["params"]["properties"];
            for (param, limit) in [("name", 64), ("library_id", 64), ("license", 128)] {
                assert_eq!(properties[param]["maxLength"], limit, "{param}");
                let command = CATALOG.iter().find(|command| command.id == "app.library_source").unwrap();
                let kind = command.params.iter().find(|p| p.name == param).unwrap().kind;
                assert!(kind.validate(&json!("x".repeat(limit))).is_ok(), "{param}");
                assert!(kind.validate(&json!("x".repeat(limit + 1))).is_err(), "{param}");
            }
        }

        /// A malformed `app.library_edit` action names the missing, unknown or mistyped field
        /// rather than only saying that the action is invalid.
        #[test]
        fn library_edit_action_refusals_name_the_field() {
            let command = CATALOG.iter().find(|command| command.id == "app.library_edit").unwrap();
            let refusal = |action: Value| command.check(&json!({"document":1,"expected_revision":1,"action":action})).unwrap_err();
            let assets = |models: Value| json!({"operation":"set_footprint_assets","assets":[],"imported_body_models":models,"reference_images":[]});
            for (action, field) in [
                (json!({"operation":"set_footprint_assets","assets":[],"reference_images":[]}), "missing field `imported_body_models`"),
                (assets(json!([{"asset":"a","rotation_x_mdeg":90000}])), "unknown field `rotation_x_mdeg`"),
                (assets(json!([{"asset":"a","rotation_mdeg":90000}])), "expected struct Axes"),
                (json!({"operation":"set_footprint_asset"}), "unknown variant `set_footprint_asset`"),
            ] {
                let error = refusal(action.clone());
                assert!(error.starts_with("`action` must be a valid native authoring Action: ") && error.contains(field), "{action}: {error}");
            }
        }

        /// Discovery for `app.library_edit` preserves the detailed `Action` field description
        /// (including required `clearance_nm` and optional `source`/`stroke_nm`/`replace_existing`
        /// for `generate_courtyard`), while native `Action` validation still enforces `clearance_nm`.
        #[test]
        fn library_edit_discovery_documents_generate_courtyard_fields_and_requires_clearance() {
            let described = window_catalog().into_iter().find(|entry| entry["id"] == "app.library_edit").expect("app.library_edit in catalog");
            let action = &described["params"]["properties"]["action"];
            let operations = action["properties"]["operation"]["enum"].as_array().expect("operation enum");
            assert!(operations.contains(&json!("generate_courtyard")));
            let description = action["description"].as_str().expect("action description");
            assert!(
                description.contains("generate_courtyard clearance_nm (required) and optional source/stroke_nm/replace_existing"),
                "unexpected description: {description}"
            );
            assert!(Kind::LibraryAction.validate(&json!({"operation": "generate_courtyard"})).is_err());
            assert!(Kind::LibraryAction.validate(&json!({"operation": "generate_courtyard", "clearance_nm": 250_000})).is_ok());
        }

        /// Discovery for `app.library_edit` documents `courtyard_required` on `metadata` and
        /// optional courtyard `height_min_nm`/`height_max_nm` bounds, while `Kind::LibraryAction`
        /// aligns integral JSON numbers with Draft 2020-12 integer semantics and rejects
        /// fractional or string heights.
        #[test]
        fn library_edit_discovery_documents_courtyard_height_and_requirement_fields() {
            let described = window_catalog().into_iter().find(|entry| entry["id"] == "app.library_edit").expect("app.library_edit in catalog");
            let description = described["params"]["properties"]["action"]["description"].as_str().expect("action description");
            assert!(description.contains("courtyard_required"), "missing courtyard_required in description: {description}");
            assert!(
                description.contains("height_min_nm/height_max_nm") && description.contains("0..=100_000_000"),
                "missing courtyard height bounds in description: {description}"
            );
            assert!(
                Kind::LibraryAction
                    .validate(&json!({
                        "operation": "metadata",
                        "name": "R",
                        "license": "MIT",
                        "source": "Original user-authored definition",
                        "reference_prefix": "R",
                        "default_value": "10k",
                        "courtyard_required": true
                    }))
                    .is_ok()
            );
            let replace_outline = |min: Value, max: Value| {
                json!({
                    "operation": "replace",
                    "object": 3,
                    "primitive": {
                        "type": "outline",
                        "graphic": {
                            "purpose": "courtyard",
                            "center": {"x_nm": 0, "y_nm": 0},
                            "width_nm": 2_000_000,
                            "height_nm": 1_000_000,
                            "rotation": 0,
                            "height_min_nm": min,
                            "height_max_nm": max
                        }
                    }
                })
            };
            assert!(Kind::LibraryAction.validate(&replace_outline(json!(1_000_000), json!(2_000_000))).is_ok());
            assert!(Kind::LibraryAction.validate(&replace_outline(json!(1_000_000.0), json!(null))).is_ok());
            assert!(Kind::LibraryAction.validate(&replace_outline(json!(0.0), json!(100_000_000.0))).is_ok());
            assert!(Kind::LibraryAction.validate(&replace_outline(json!(1_000_000.5), json!(null))).is_err());
            assert!(Kind::LibraryAction.validate(&replace_outline(json!("1000000"), json!(null))).is_err());
        }

        /// Discovery documents the metadata `assembly_label` edit, and live validation decodes it as
        /// the engine does: omission keeps the settings, null and `{}` reset them, an object sets
        /// them, and positional records or wrong types are refused before the edit reaches the
        /// document. Out-of-range values decode and are refused when the edit is applied.
        #[test]
        fn library_edit_discovery_documents_and_decodes_the_metadata_assembly_label() {
            let described = window_catalog().into_iter().find(|entry| entry["id"] == "app.library_edit").expect("app.library_edit in catalog");
            let description = described["params"]["properties"]["action"]["description"].as_str().expect("action description");
            assert!(
                description.contains("assembly_label (footprints only: omit to keep the current settings; null or {} resets them to the defaults"),
                "unexpected description: {description}"
            );
            let metadata = |label: Option<Value>| {
                let mut action = json!({
                    "operation": "metadata",
                    "name": "Part",
                    "license": "",
                    "source": "",
                    "reference_prefix": "U",
                    "default_value": ""
                });
                if let Some(label) = label {
                    action["assembly_label"] = label;
                }
                Kind::LibraryAction.validate(&action)
            };
            assert!(metadata(None).is_ok(), "omission keeps the settings");
            assert!(metadata(Some(Value::Null)).is_ok(), "null resets the settings");
            assert!(metadata(Some(json!({}))).is_ok(), "an empty record resets the settings");
            let size = json!({"height_nm": 800_000, "stroke_width_nm": 100_000});
            assert!(metadata(Some(json!({"position": {"x_nm": 1_500_000, "y_nm": 0}, "rotation": 90, "size": size}))).is_ok());
            assert!(metadata(Some(json!({"position": [0, 0]}))).is_err(), "a positional position is refused");
            assert!(metadata(Some(json!({"size": [800_000, 100_000]}))).is_err(), "a positional size is refused");
            assert!(metadata(Some(json!([[0, 0], 90]))).is_err(), "a positional record is refused");
            assert!(metadata(Some(json!({"rotation": "90"}))).is_err(), "a text rotation is refused");
            assert!(metadata(Some(json!({"rotation": -1}))).is_err(), "a negative rotation is refused");
            assert!(metadata(Some(json!({"rotation": null}))).is_err(), "a null member is refused");
            assert!(metadata(Some(json!({"colour": "red"}))).is_err(), "an unknown member is refused");
            assert!(metadata(Some(json!({"rotation": 360}))).is_ok(), "range checks run when the edit is applied");
        }

        /// Group selection reaches every pad of a 26 x 26 ball grid; the published `maxItems` and
        /// validation share the engine's footprint primitive limit, and IDs stay positive and distinct.
        #[test]
        fn primitive_ids_accept_a_full_footprint_and_refuse_one_more() {
            let limit = pcbcraft_engine::authoring::MAX_FOOTPRINT_OBJECTS;
            assert_eq!(Kind::PrimitiveIds.schema()["maxItems"], json!(limit));
            let ids = |count: u64| Value::from((1..=count).collect::<Vec<_>>());
            assert!(Kind::PrimitiveIds.validate(&ids(676)).is_ok());
            assert!(Kind::PrimitiveIds.validate(&ids(limit as u64)).is_ok());
            assert!(Kind::PrimitiveIds.validate(&ids(limit as u64 + 1)).is_err());
            assert!(Kind::PrimitiveIds.validate(&json!([1, 1])).is_err());
            assert!(Kind::PrimitiveIds.validate(&json!([0])).is_err());
        }

        /// Minimal JSON Schema evaluator covering the keywords used in command contracts
        /// (`type`, `const`, `enum`, numeric bounds, object `properties`/`required`/
        /// `additionalProperties`, and combinators `if`/`then`/`else`/`allOf`/`anyOf`/`oneOf`/`not`).
        fn schema_accepts(schema: &Value, instance: &Value) -> bool {
            if let Some(allowed) = schema.as_bool() {
                return allowed;
            }
            let Some(obj) = schema.as_object() else {
                return true;
            };
            if let Some(expected_type) = obj.get("type") {
                let matches_one = |kind: &str| match kind {
                    "object" => instance.is_object(),
                    "array" => instance.is_array(),
                    "string" => instance.is_string(),
                    "boolean" => instance.is_boolean(),
                    "null" => instance.is_null(),
                    "integer" => instance.is_i64() || instance.is_u64(),
                    "number" => instance.is_number(),
                    _ => false,
                };
                let ok = match expected_type {
                    Value::String(kind) => matches_one(kind),
                    Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).any(matches_one),
                    _ => false,
                };
                if !ok {
                    return false;
                }
            }
            if let Some(expected) = obj.get("const")
                && instance != expected
            {
                return false;
            }
            if let Some(allowed) = obj.get("enum").and_then(Value::as_array)
                && !allowed.contains(instance)
            {
                return false;
            }
            if let Some(min) = obj.get("minimum").and_then(Value::as_i64)
                && let Some(actual) = instance.as_i64()
                && actual < min
            {
                return false;
            }
            if let Some(max) = obj.get("maximum").and_then(Value::as_i64)
                && let Some(actual) = instance.as_i64()
                && actual > max
            {
                return false;
            }
            if let Some(map) = instance.as_object() {
                if let Some(required) = obj.get("required").and_then(Value::as_array)
                    && required.iter().filter_map(Value::as_str).any(|key| !map.contains_key(key))
                {
                    return false;
                }
                let props = obj.get("properties").and_then(Value::as_object);
                if let Some(props) = props {
                    for (key, sub) in props {
                        if let Some(val) = map.get(key)
                            && !schema_accepts(sub, val)
                        {
                            return false;
                        }
                    }
                }
                if let Some(additional) = obj.get("additionalProperties") {
                    for (key, val) in map {
                        if props.is_none_or(|p| !p.contains_key(key)) && !schema_accepts(additional, val) {
                            return false;
                        }
                    }
                }
            }
            if let Some(text) = instance.as_str() {
                let len = text.chars().count();
                if let Some(min) = obj.get("minLength").and_then(Value::as_u64)
                    && (len as u64) < min
                {
                    return false;
                }
                if let Some(max) = obj.get("maxLength").and_then(Value::as_u64)
                    && (len as u64) > max
                {
                    return false;
                }
            }
            if let Some(values) = instance.as_array() {
                if let Some(min) = obj.get("minItems").and_then(Value::as_u64)
                    && (values.len() as u64) < min
                {
                    return false;
                }
                if let Some(max) = obj.get("maxItems").and_then(Value::as_u64)
                    && (values.len() as u64) > max
                {
                    return false;
                }
                if let Some(items) = obj.get("items")
                    && !values.iter().all(|value| schema_accepts(items, value))
                {
                    return false;
                }
            }
            if let Some(cond) = obj.get("if") {
                if schema_accepts(cond, instance) {
                    if let Some(then_schema) = obj.get("then")
                        && !schema_accepts(then_schema, instance)
                    {
                        return false;
                    }
                } else if let Some(else_schema) = obj.get("else")
                    && !schema_accepts(else_schema, instance)
                {
                    return false;
                }
            }
            if let Some(all) = obj.get("allOf").and_then(Value::as_array)
                && !all.iter().all(|sub| schema_accepts(sub, instance))
            {
                return false;
            }
            if let Some(any) = obj.get("anyOf").and_then(Value::as_array)
                && !any.iter().any(|sub| schema_accepts(sub, instance))
            {
                return false;
            }
            if let Some(one) = obj.get("oneOf").and_then(Value::as_array)
                && one.iter().filter(|sub| schema_accepts(sub, instance)).count() != 1
            {
                return false;
            }
            if let Some(neg) = obj.get("not")
                && schema_accepts(neg, instance)
            {
                return false;
            }
            true
        }

        /// The published `app.library_source` schema (live discovery and the committed contract
        /// snapshot) needs `view` except for a refresh that names its source, the same split the
        /// handler enforces, so generated clients cannot send `{action: "remove"}` without a view.
        #[test]
        fn library_source_published_schema_needs_a_view_except_for_refresh_with_source() {
            let live = window_catalog().into_iter().find(|entry| entry["id"] == "app.library_source").expect("app.library_source in catalog");
            let snapshot: Value = serde_json::from_str(include_str!("../../../docs/schemas/command-contracts.json")).unwrap();
            let committed = &snapshot["window_commands"]["app.library_source"];
            for (origin, schema) in [("window_catalog", &live["params"]), ("command-contracts.json", &committed["params"])] {
                for refused in [json!({"action": "remove"}), json!({"action": "refresh"}), json!({"action": "add", "source": "lib"})] {
                    assert!(!schema_accepts(schema, &refused), "{origin} accepted {refused}");
                }
                for accepted in [
                    json!({"action": "refresh", "source": "lib"}),
                    json!({"action": "refresh", "source": "lib", "wait": true}),
                    json!({"action": "remove", "view": 3}),
                    json!({"action": "refresh", "view": 3}),
                ] {
                    assert!(schema_accepts(schema, &accepted), "{origin} refused {accepted}");
                }
            }
        }

        /// The published `app.library_edit` action schema (both live discovery and the committed
        /// contract snapshot) must reject `generate_courtyard` without `clearance_nm`, accept it
        /// with a valid `clearance_nm`, and not require `clearance_nm` for other operations.
        #[test]
        fn library_edit_published_schema_requires_clearance_only_for_generate_courtyard() {
            let live_entry = window_catalog().into_iter().find(|entry| entry["id"] == "app.library_edit").expect("app.library_edit in catalog");
            let live_action = &live_entry["params"]["properties"]["action"];
            let snapshot: Value = serde_json::from_str(include_str!("../../../docs/schemas/command-contracts.json")).unwrap();
            let snapshot_action = &snapshot["window_commands"]["app.library_edit"]["params"]["properties"]["action"];

            for (source, schema) in [("window_catalog", live_action), ("command-contracts.json", snapshot_action)] {
                assert!(
                    !schema_accepts(schema, &json!({"operation": "generate_courtyard"})),
                    "{source}: generate_courtyard without clearance_nm must be rejected"
                );
                assert!(
                    !schema_accepts(schema, &json!({"operation": "generate_courtyard", "clearance_nm": "250000"})),
                    "{source}: non-integer clearance_nm must be rejected"
                );
                assert!(
                    !schema_accepts(schema, &json!({"operation": "generate_courtyard", "clearance_nm": -1})),
                    "{source}: negative clearance_nm must be rejected"
                );
                assert!(
                    !schema_accepts(
                        schema,
                        &json!({"operation": "generate_courtyard", "clearance_nm": pcbcraft_engine::authoring::courtyard::MAX_CLEARANCE_NM + 1})
                    ),
                    "{source}: clearance_nm above MAX_CLEARANCE_NM must be rejected"
                );
                assert!(
                    schema_accepts(schema, &json!({"operation": "generate_courtyard", "clearance_nm": 0})),
                    "{source}: generate_courtyard with minimum clearance_nm must be accepted"
                );
                assert!(
                    schema_accepts(schema, &json!({"operation": "generate_courtyard", "clearance_nm": 250_000})),
                    "{source}: generate_courtyard with clearance_nm must be accepted"
                );
                assert!(
                    schema_accepts(
                        schema,
                        &json!({
                            "operation": "generate_courtyard",
                            "clearance_nm": 250_000,
                            "source": "pads_only",
                            "stroke_nm": 50_000,
                            "replace_existing": false
                        })
                    ),
                    "{source}: generate_courtyard with optional fields must be accepted"
                );
                assert!(!schema_accepts(schema, &json!({"clearance_nm": 250_000})), "{source}: missing operation must be rejected");
                let groups = json!({"operation": "set_footprint_pad_groups", "net_ties": [], "jumper_groups": []});
                assert!(schema_accepts(schema, &groups), "{source}: empty group arrays clear both lists");
                for missing in ["net_ties", "jumper_groups"] {
                    let mut incomplete = groups.clone();
                    incomplete.as_object_mut().unwrap().remove(missing);
                    assert!(!schema_accepts(schema, &incomplete), "{source}: {missing} is required");
                }
                for field in ["net_ties", "jumper_groups"] {
                    let mut populated = groups.clone();
                    populated[field] = json!([{"id": "join", "pads": ["1", "2"]}]);
                    assert!(schema_accepts(schema, &populated), "{source}: {field} advertises the group structure");
                    for malformed in [Value::Null, json!({"pads": []}), json!({"id": "join", "pads": "1"}), json!({"id": "join", "pads": [1]})] {
                        populated[field] = json!([malformed]);
                        assert!(!schema_accepts(schema, &populated), "{source}: {field} rejects invalid group items");
                    }
                }
                let edit_pins = json!({"operation": "edit_pins", "changes": [{"change": "delete", "unit": "A", "object": 1}]});
                assert!(schema_accepts(schema, &edit_pins), "{source}: edit_pins with changes must not require clearance_nm");
                assert!(!schema_accepts(schema, &json!({"operation": "edit_pins"})), "{source}: edit_pins without changes must be rejected");
                let pin_with_name = json!({"number": "1", "name": "VCC", "electrical_type": "power_in", "unit": "main", "side": "top"});
                let pin_null_name = json!({"number": "2", "name": null, "electrical_type": "passive", "unit": "main", "side": "bottom"});
                let pin_no_name = json!({"number": "3", "electrical_type": "input", "unit": "main", "side": "left"});
                assert!(
                    schema_accepts(schema, &json!({"operation": "generate_from_pin_table", "pins": [pin_with_name, pin_null_name, pin_no_name]})),
                    "{source}: generate_from_pin_table accepts named, null-named and unnamed pins"
                );
                assert!(
                    schema_accepts(
                        schema,
                        &json!({
                            "operation": "generate_from_pin_table",
                            "pins": vec![pin_no_name.clone(); pcbcraft_engine::authoring::pin_table::MAX_PINS]
                        })
                    ),
                    "{source}: generate_from_pin_table accepts up to MAX_PINS items"
                );
                assert!(
                    !schema_accepts(
                        schema,
                        &json!({
                            "operation": "generate_from_pin_table",
                            "pins": vec![pin_no_name.clone(); pcbcraft_engine::authoring::pin_table::MAX_PINS + 1]
                        })
                    ),
                    "{source}: generate_from_pin_table rejects more than MAX_PINS items"
                );
                assert!(
                    !schema_accepts(schema, &json!({"operation": "generate_from_pin_table"})),
                    "{source}: generate_from_pin_table without pins must be rejected"
                );
                assert!(
                    !schema_accepts(schema, &json!({"operation": "generate_from_pin_table", "pins": []})),
                    "{source}: generate_from_pin_table with empty pins must be rejected"
                );
                for (label, bad_pin) in [
                    ("positional array", json!(["1", "VCC", "power_in", "main", "top"])),
                    ("missing number", json!({"electrical_type": "input", "unit": "main", "side": "left"})),
                    ("missing electrical_type", json!({"number": "1", "unit": "main", "side": "left"})),
                    ("missing unit", json!({"number": "1", "electrical_type": "input", "side": "left"})),
                    ("missing side", json!({"number": "1", "electrical_type": "input", "unit": "main"})),
                    ("unknown field", json!({"number": "1", "electrical_type": "input", "unit": "main", "side": "left", "extra": true})),
                    ("bad side", json!({"number": "1", "electrical_type": "input", "unit": "main", "side": "center"})),
                    ("bad electrical_type", json!({"number": "1", "electrical_type": "analog", "unit": "main", "side": "left"})),
                    ("empty name", json!({"number": "1", "name": "", "electrical_type": "input", "unit": "main", "side": "left"})),
                    ("overlong name", json!({"number": "1", "name": "A".repeat(33), "electrical_type": "input", "unit": "main", "side": "left"})),
                    ("overlong number", json!({"number": "123456789", "electrical_type": "input", "unit": "main", "side": "left"})),
                    ("overlong unit", json!({"number": "1", "electrical_type": "input", "unit": "a".repeat(65), "side": "left"})),
                ] {
                    assert!(
                        !schema_accepts(schema, &json!({"operation": "generate_from_pin_table", "pins": [bad_pin]})),
                        "{source}: generate_from_pin_table rejects malformed pin ({label})"
                    );
                }
                for operation in [
                    "insert",
                    "replace",
                    "replace_many",
                    "resize_rectangle",
                    "delete",
                    "transform",
                    "duplicate",
                    "paste",
                    "array",
                    "metadata",
                    "undo",
                    "redo",
                ] {
                    assert!(
                        schema_accepts(schema, &json!({"operation": operation})),
                        "{source}: operation `{operation}` must not require clearance_nm"
                    );
                }
            }
        }

        /// With host policy permitting dispatch, window and UI catalogs refuse unknown keys
        /// and array parameter lists with `invalid_params`, and unknown ids with
        /// `unknown_command`, before handlers run.
        #[test]
        fn live_window_and_ui_refusals_carry_published_codes() {
            let mut app = PcbApp::default();
            app.session.apply("project.new", &json!({})).unwrap();
            let ctx = egui::Context::default();
            let revision = app.session.revision();
            let mut ids: Vec<String> = CATALOG.iter().map(|command| command.id.to_owned()).collect();
            ids.extend(crate::ui_automation::catalog().iter().map(|command| command["id"].as_str().unwrap().to_owned()));
            let mut code = |command: &str, params: Value| {
                let request = json!({"method": "engine.execute", "params": {"command": command, "params": params}});
                let failure =
                    pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: &mut app, ctx: &ctx }, &request).expect_err(command);
                (failure.code().to_owned(), failure.message().to_owned())
            };
            for id in &ids {
                let unknown = code(id, json!({"no_such_parameter": 1}));
                assert_eq!(unknown, ("invalid_params".into(), format!("`{id}` has no parameter `no_such_parameter`")), "{id}");
                let non_object = code(id, json!([1]));
                assert_eq!(non_object, ("invalid_params".into(), format!("`{id}` takes an object of parameters")), "{id}");
            }
            for id in ["view.no_such_command", "ui.no_such_command"] {
                assert_eq!(code(id, json!({})), ("unknown_command".into(), format!("unknown command `{id}`")));
            }
            assert_eq!(app.session.revision(), revision);
        }

        /// Omitted and null parameters keep the empty-map convention; required keys still apply.
        #[test]
        fn live_null_parameters_keep_the_empty_map_convention() {
            let mut app = PcbApp::default();
            app.session.apply("project.new", &json!({})).unwrap();
            let ctx = egui::Context::default();
            let before = app.session.inspect();
            for given in [None, Some(Value::Null), Some(json!({}))] {
                for id in ["ui.inspect", "ui.cancel", "app.set_preferences", "view.center", "ui.handles"] {
                    let mut request = json!({"method":"engine.execute","params":{"command":id}});
                    if let Some(params) = &given {
                        request["params"]["params"] = params.clone();
                    }
                    let result = pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: &mut app, ctx: &ctx }, &request);
                    if matches!(id, "view.center" | "ui.handles") {
                        let error = result.unwrap_err();
                        assert_eq!(error.code(), "invalid_params");
                        assert!(error.message().starts_with(&format!("`{id}` needs `")), "{error}");
                    } else {
                        result.unwrap();
                    }
                    assert_eq!(app.session.inspect(), before);
                }
            }
        }

        /// Window policy can refuse before catalog classification; UI keeps its separate lifecycle.
        #[test]
        fn live_window_policy_precedes_catalog_classification() {
            let mut app = PcbApp::default();
            app.session.apply("project.new", &json!({})).unwrap();
            let ctx = egui::Context::default();
            let before = app.session.inspect();
            for (id, params, code, reason) in [
                ("view.no_such_command", json!({}), "unknown_command", "unknown command"),
                ("view.center", json!([1]), "invalid_params", "takes an object of parameters"),
            ] {
                let request = json!({"method":"engine.execute","params":{"command":id,"params":params}});
                app.dialog = crate::Dialog::About;
                let blocked =
                    pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: &mut app, ctx: &ctx }, &request).unwrap_err();
                assert_eq!(blocked.code(), "unavailable");
                assert!(blocked.message().starts_with("The About PCBCraft dialog is open in window 0;"), "{blocked}");
                assert_eq!(blocked.details()["blocker"], "dialog", "{blocked:?}");
                assert_eq!(blocked.details()["dialog"]["kind"], "about", "{blocked:?}");
                let ui = json!({"method":"engine.execute","params":{"command":"ui.inspect","params":null}});
                pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: &mut app, ctx: &ctx }, &ui).unwrap();
                app.dialog = crate::Dialog::None;
                let permitted =
                    pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: &mut app, ctx: &ctx }, &request).unwrap_err();
                assert_eq!(permitted.code(), code);
                assert!(permitted.message().contains(reason), "{permitted}");
                assert_eq!(app.session.inspect(), before);
            }
        }

        /// GUI and live discovery preferences share typed validation; refusal changes no state.
        #[test]
        fn library_preferences_command_is_atomic_and_does_not_edit_the_project() {
            let mut app = PcbApp::default();
            app.session.apply("project.new", &json!({})).unwrap();
            let ctx = egui::Context::default();
            let before = app.session.snapshot().unwrap();
            let revision = app.session.revision();
            app.run_window_command(
                &ctx,
                "app.set_preferences",
                &json!({"builtin_basic_components":false,"builtin_simulation":false,"placement_filter":{"enabled":true,"manufacturer":true}}),
            )
            .unwrap();
            assert!(!app.session.libraries().builtin_enabled("basic-components"));
            assert!(!app.session.libraries().builtin_enabled("simulation"));
            assert!(app.library_preferences.filter.manufacturer);
            assert!(std::sync::Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
            assert_eq!(app.session.revision(), revision);
            let saved = app.library_preferences.clone();
            let theme = app.preferences.theme;
            assert!(
                app.run_window_command(
                    &ctx,
                    "app.set_preferences",
                    &json!({"theme":"light","builtin_power":false,"builtin_simulation":true,"placement_filter":{"parameters":[{"field":"missing"}]}})
                )
                .is_err()
            );
            assert_eq!(app.library_preferences, saved);
            assert_eq!(app.preferences.theme, theme);
            assert!(app.session.libraries().builtin_enabled("power"));
        }

        /// Parameters are checked before anything changes, including step and bounds.
        #[test]
        fn parameters_are_checked_strictly() {
            let preferences = CATALOG.iter().find(|command| command.id == "app.set_preferences").unwrap();
            assert!(preferences.check(&json!({"theme": "light", "scale_percent": 125})).is_ok());
            assert!(preferences.check(&Value::Null).is_ok());
            for bad in [json!({"theme": "blue"}), json!({"scale_percent": 126}), json!({"zoom_speed_percent": 40}), json!({"other": 1}), json!([])] {
                assert!(preferences.check(&bad).is_err(), "{bad}");
            }
            assert!(preferences.check(&json!({"auto_heal_wires": false})).is_ok());
            assert_eq!(preferences.check(&json!({"auto_heal_wires": "off"})).unwrap_err(), "`auto_heal_wires` must be true or false");
            let center = CATALOG.iter().find(|command| command.id == "view.center").unwrap();
            assert!(center.check(&json!({"view": 0, "at": {"x_nm": 0, "y_nm": 5}})).is_ok());
            assert!(center.check(&json!({"view": 0, "at": {"x_nm": 0}})).is_err());
            assert!(center.check(&json!({"view": -1, "at": {"x_nm": 0, "y_nm": 0}})).is_err());
            assert!(center.check(&json!({"at": {"x_nm": 0, "y_nm": 0}})).is_err());
        }

        /// The live selection schema advertises the same named-anchor limit its validator
        /// enforces, while legacy symbol/wire requests continue to work without the optional list.
        #[test]
        fn selection_schema_and_validation_agree_on_named_anchor_limit() {
            let schema = Kind::Selection.schema();
            let limit = pcbcraft_engine::net_labels::MAX_LABELS;
            assert_eq!(schema["properties"]["net_labels"]["maxItems"], json!(limit));
            assert!(schema["properties"]["symbols"].get("maxItems").is_none());
            assert!(schema["properties"]["wires"].get("maxItems").is_none());
            let select = CATALOG.iter().find(|command| command.id == "view.select").unwrap();
            assert!(select.check(&json!({"view":0,"items":{"symbols":[],"wires":[]}})).is_ok());
            let mut labels: Vec<_> = (1..=limit).map(|id| format!("net-label-{id}")).collect();
            assert!(select.check(&json!({"view":0,"items":{"symbols":[],"wires":[],"net_labels":labels}})).is_ok());
            labels.push(format!("net-label-{}", limit + 1));
            assert!(select.check(&json!({"view":0,"items":{"symbols":[],"wires":[],"net_labels":labels}})).is_err());
        }

        /// The published selection schema lists drawings with the limit `Selection::parse`
        /// enforces, so a client following it can select a drawing.
        #[test]
        fn selection_schema_lists_drawings() {
            let schema = Kind::Selection.schema();
            assert_eq!(schema["properties"]["graphics"]["maxItems"], json!(pcbcraft_engine::sheet_graphics::MAX_GRAPHICS));
            let select = CATALOG.iter().find(|command| command.id == "view.select").unwrap();
            assert!(select.check(&json!({"view":0,"items":{"symbols":[],"wires":[],"graphics":["graphic-1"]}})).is_ok());
        }

        /// The published selection schema lists buses and bus entries with the limits
        /// `Selection::parse` enforces, so a client can select them for group edits.
        #[test]
        fn selection_schema_lists_buses() {
            let schema = Kind::Selection.schema();
            assert_eq!(schema["properties"]["buses"]["maxItems"], json!(pcbcraft_engine::buses::MAX_BUSES));
            assert_eq!(schema["properties"]["bus_entries"]["maxItems"], json!(pcbcraft_engine::buses::MAX_ENTRIES));
            let select = CATALOG.iter().find(|command| command.id == "view.select").unwrap();
            let items = json!({"symbols":[],"wires":[],"buses":["bus-1"],"bus_entries":["bus-entry-2"]});
            assert!(select.check(&json!({"view":0,"items":items})).is_ok());
            assert!(pcbcraft_engine::selection::Selection::parse(&items).is_some());
        }

        /// Published library commands retain their nonnegative-integer inspection identifiers;
        /// remap routing alone takes exact decimal strings with its own refusal guidance.
        #[test]
        fn library_parameter_refusals_identify_the_correct_inspection_state() {
            for command in CATALOG.iter().filter(|c| c.id.starts_with("app.library_")) {
                for param in command.params {
                    let expected = match param.name {
                        "document" => "must be a library document ID from inspect_editor.library_editors",
                        "expected_revision" => "must be the library document revision from inspect_editor.library_editors",
                        "selected" => "must be a primitive ID from library inspection",
                        _ => continue,
                    };
                    if command.id == "app.library_pin_remap" {
                        assert!(matches!(param.kind, Kind::RemapRuntime));
                        assert_eq!(param.kind.schema(), pcbcraft_engine::authoring::remap::Scalar::Runtime.schema());
                        assert!(param.kind.validate(&json!("0")).is_ok());
                        assert!(param.kind.validate(&json!(u64::MAX.to_string())).is_ok());
                        for bad in [json!(0), json!(u64::MAX), json!(true), json!(1.5), Value::Null] {
                            assert!(param.kind.validate(&bad).unwrap_err().contains("canonical decimal string"));
                        }
                        continue;
                    }
                    assert_eq!(param.kind.schema(), json!({"type":"integer","minimum":0}));
                    assert!(param.kind.validate(&json!(0)).is_ok());
                    assert!(param.kind.validate(&json!(u64::MAX)).is_ok());
                    for bad in [json!(-1), json!("1"), json!(true), json!(1.5), Value::Null] {
                        assert_eq!(param.kind.validate(&bad).unwrap_err(), expected, "{} {}", command.id, param.name);
                    }
                }
            }
        }

        /// Exercise production routing/phase checks and emit cases for independent schema validation.
        /// Structural expectations are separate from row-identity/destination semantic refusals.
        #[test]
        fn pin_remap_live_schema_cases_cover_phases_and_exact_scalars() {
            let command = *CATALOG.iter().find(|command| command.id == "app.library_pin_remap").unwrap();
            let pins = json!([{"unit":"main","object":"1","number":"2"},{"unit":"main","object":"3","number":"1"}]);
            let check = |request: &Value, accepted: bool, reason: &str| {
                let read = command.check(request);
                assert_eq!(read.is_ok(), accepted, "{request}: {read:?}");
                if let Err(error) = read {
                    assert!(error.contains(reason), "{request}: {error}");
                }
                eprintln!("pin_remap_schema_case {}", json!({"schema":command.to_json()["params"],"value":request,"reader_accepts":accepted}));
            };
            for phase in ["preview", "apply", "cancel"] {
                let mut request = json!({"document":"0","expected_revision":"0","phase":phase});
                if phase == "preview" {
                    request["pins"] = pins.clone();
                } else {
                    request["token"] = json!("1");
                }
                check(&request, true, "");
                let fields =
                    if phase == "preview" { vec!["document", "expected_revision", "object"] } else { vec!["document", "expected_revision", "token"] };
                for field in fields {
                    for value in
                        ["0", "1", "9007199254740993", "9223372036854775806", "9223372036854775807", "18446744073709551614", "18446744073709551615"]
                    {
                        let mut row = request.clone();
                        if field == "object" {
                            row["pins"][0][field] = json!(value);
                        } else {
                            row[field] = json!(value);
                        }
                        let valid = value != "0" || matches!(field, "document" | "expected_revision");
                        check(&row, valid, "canonical decimal string");
                    }
                    for value in [
                        Value::Null,
                        json!(true),
                        json!({}),
                        json!([]),
                        json!(0),
                        json!(1),
                        json!(1.0),
                        json!(u64::MAX),
                        json!(""),
                        json!("01"),
                        json!("-0"),
                        json!("-1"),
                        json!("+1"),
                        json!("1e0"),
                        json!("1.0"),
                        json!("1\n"),
                        json!("１"),
                        json!("18446744073709551616"),
                    ] {
                        let mut row = request.clone();
                        if field == "object" {
                            row["pins"][0][field] = value;
                        } else {
                            row[field] = value;
                        }
                        check(&row, false, "canonical decimal string");
                    }
                    for raw in ["1e0", "-0", "1.0000000000000001", "9007199254740993.0", "18446744073709551615.0"] {
                        let mut row = request.clone();
                        let value = serde_json::from_str(raw).unwrap();
                        if field == "object" {
                            row["pins"][0][field] = value;
                        } else {
                            row[field] = value;
                        }
                        check(&row, false, "canonical decimal string");
                    }
                    let mut missing = request.clone();
                    if field == "object" {
                        missing["pins"][0].as_object_mut().unwrap().remove(field);
                    } else {
                        missing.as_object_mut().unwrap().remove(field);
                    }
                    let reason = match field {
                        "object" => "`pins` Each pin remap row requires only unit, object and number.",
                        "document" => "`app.library_pin_remap` needs `document`",
                        "token" => "A pin remap review token is required.",
                        _ => "`app.library_pin_remap` needs `expected_revision`",
                    };
                    check(&missing, false, reason);
                }
                for (field, reason) in [
                    ("phase", "needs `phase`"),
                    (if phase == "preview" { "pins" } else { "token" }, if phase == "preview" { "requires pins" } else { "token is required" }),
                ] {
                    let mut missing = request.clone();
                    missing.as_object_mut().unwrap().remove(field);
                    check(&missing, false, reason);
                }
                for value in [Value::Null, json!(0), json!(""), json!("commit")] {
                    let mut invalid = request.clone();
                    invalid["phase"] = value;
                    check(&invalid, false, "phase");
                }
                if phase == "preview" {
                    for (value, reason) in
                        [(Value::Null, "`pins` Pin remap must be an array."), (json!([]), "`pins` Choose 1 to 128 logical pins to remap.")]
                    {
                        let mut invalid = request.clone();
                        invalid["pins"] = value;
                        check(&invalid, false, reason);
                    }
                    for value in [Value::Null, json!(false), json!(["main", "1", "2"])] {
                        let mut invalid = request.clone();
                        invalid["pins"][0] = value;
                        check(&invalid, false, "`pins` Each pin remap row must be an object.");
                    }
                    for (field, values, reason) in [
                        ("unit", vec!["", "main\n", "Main", "-main", "main-", "１"], "`pins` Invalid pin remap unit."),
                        ("number", vec!["", "1\n", "123456789", " 1", "1 ", "é", "1.0"], "`pins` Invalid destination terminal number."),
                    ] {
                        for value in values {
                            let mut invalid = request.clone();
                            invalid["pins"][0][field] = json!(value);
                            check(&invalid, false, reason);
                        }
                    }
                    for field in ["unit", "number"] {
                        let mut missing = request.clone();
                        missing["pins"][0].as_object_mut().unwrap().remove(field);
                        check(&missing, false, "`pins` Each pin remap row requires only unit, object and number.");
                    }
                    let mut exact = request.clone();
                    exact["pins"][1] = exact["pins"][0].clone();
                    let mut identity = request.clone();
                    identity["pins"][1]["object"] = json!("1");
                    let mut destination = request.clone();
                    destination["pins"][1]["number"] = json!("2");
                    for (row, expected_schema_accepts, reason) in [
                        (exact, false, "duplicate or invalid pin identity"),
                        (identity, true, "duplicate or invalid pin identity"),
                        (destination, true, "duplicate destination"),
                    ] {
                        let error = command.check(&row).unwrap_err();
                        assert!(error.contains(reason), "{row}: {error}");
                        eprintln!(
                            "pin_remap_schema_case {}",
                            json!({"schema":command.to_json()["params"],"value":row,"reader_accepts":false,"reader_refusal":error,"expected_schema_accepts":expected_schema_accepts})
                        );
                    }
                    let mut unknown = request.clone();
                    unknown["pins"][0]["guess"] = json!(true);
                    check(&unknown, false, "`pins` Each pin remap row requires only unit, object and number.");
                    let mut single = request.clone();
                    single["pins"].as_array_mut().unwrap().pop();
                    check(&single, true, "");
                    let mut large = request.clone();
                    large["pins"] = (1..=128).map(|id| json!({"unit":"main","object":id.to_string(),"number":format!("n{id}")})).collect();
                    check(&large, true, "");
                    large["pins"].as_array_mut().unwrap().push(json!({"unit":"main","object":"129","number":"n129"}));
                    check(&large, false, "1 to 128");
                }
                let mut substitution = request.clone();
                if phase == "preview" {
                    substitution["token"] = json!("1");
                } else {
                    substitution["pins"] = pins.clone();
                }
                check(&substitution, false, if phase == "preview" { "not a review token" } else { "replacement pins" });
                let mut unknown = request.clone();
                unknown["path"] = json!("not-an-input");
                check(&unknown, false, "has no parameter `path`");
            }
        }

        /// The names inspection reports are the names the command takes, and unnamed settings stay.
        #[test]
        fn preferences_round_trip_through_their_command_names() {
            let update = |preferences: &Preferences, params: &Value| updated_preferences(preferences.clone(), params).unwrap();
            let changed = update(
                &Preferences::default(),
                &json!({"theme": "light", "units": "mm", "selection_follow": "both", "scroll": "pan", "zoom_around": "center", "middle_drag_zoom": true, "right_drag_pan": true, "grid_opacity_percent": 40, "board_grid_style": "dots", "panel_style": "compact", "panel_placement": "focused_pane", "schematic_grid_outside_paper": false, "keep_wires_on_delete": false, "schematic_paper_background":"custom", "schematic_canvas_color_dark":"#202832", "schematic_canvas_color_light":"#F0F3F7", "schematic_paper_color_dark":"#303840", "schematic_paper_color_light":"#FFFDF0"}),
            );
            assert_eq!(changed.panel_style, PanelStyle::Compact);
            assert!(!changed.schematic_grid_outside_paper);
            assert!(!changed.keep_wires_on_delete);
            assert!(changed.navigation.middle_drag_zoom && changed.navigation.right_drag_pan);
            let inspected = inspect_preferences(&changed);
            assert_eq!(inspected["panel_style"], "compact");
            assert_eq!(inspected["panel_placement"], "focused_pane");
            assert_eq!(inspected["middle_drag_zoom"], true);
            assert_eq!(inspected["right_drag_pan"], true);
            assert_eq!(inspected["schematic_grid_outside_paper"], false);
            assert_eq!(inspected["keep_wires_on_delete"], false);
            assert_eq!(inspected["auto_heal_wires"], true);
            let unhealed = update(&changed, &json!({"auto_heal_wires": false}));
            assert!(changed.auto_heal_wires && !unhealed.auto_heal_wires);
            assert_eq!(inspect_preferences(&unhealed)["auto_heal_wires"], false);
            assert!(!update(&Preferences::default(), &inspect_preferences(&unhealed)).auto_heal_wires);
            assert!(update(&unhealed, &json!({"auto_heal_wires": true})).auto_heal_wires);
            assert_eq!(inspected["schematic_paper_background"], "custom");
            assert_eq!(inspected["schematic_canvas_color_dark"], "#202832");
            assert_eq!(inspected["schematic_paper_color_light"], "#FFFDF0");
            let reset = update(&changed, &json!({"schematic_canvas_color_dark":null,"schematic_paper_color_light":null}));
            assert!(reset.schematic_canvas_color_dark.is_none() && reset.schematic_paper_color_light.is_none());
            assert_eq!(reset.schematic_paper_color_dark, changed.schematic_paper_color_dark);

            assert_eq!(update(&Preferences::default(), &inspected), changed);
            assert_eq!(update(&changed, &json!({})), changed);
            assert_eq!(changed.scale_percent, Preferences::default().scale_percent);
            let hidden = update(&changed, &json!({"schematic_grid_visible":false,"board_grid_visible":false,"grid_opacity_percent":0}));
            assert!(!hidden.grid_visible(false) && !hidden.grid_visible(true));
            assert_eq!(update(&Preferences::default(), &inspect_preferences(&hidden)), hidden);
        }

        /// Themes by ID: a built-in theme takes its base, an import is read and used, and an
        /// unknown ID or a malformed file changes nothing.
        #[test]
        fn preferences_choose_and_import_themes_by_id() {
            pcbcraft_chrome::theme::install_themes();
            let defaults = Preferences::default();
            let nord = updated_preferences(defaults.clone(), &json!({"theme_file": "nord"})).unwrap();
            assert_eq!((nord.theme, nord.theme_id()), (ThemeChoice::Dark, "nord"));
            let inspected = inspect_preferences(&nord);
            assert_eq!(inspected["theme_file"], "nord");
            assert!(inspected["themes"].as_array().unwrap().iter().any(|t| t["id"] == "solarized-light" && t["dark"] == false));
            let light = updated_preferences(nord.clone(), &json!({"theme_file": "solarized-light"})).unwrap();
            assert_eq!((light.theme, light.theme_id()), (ThemeChoice::Light, "solarized-light"));
            let plain = updated_preferences(light, &json!({"theme": "dark"})).unwrap();
            assert_eq!((plain.theme_file.as_deref(), plain.theme_id()), (None, "dark"));
            assert!(updated_preferences(defaults.clone(), &json!({"theme_file": "no-such-theme"})).is_err());
            let file = r##"{"format":"solidcraft-theme/1","name":"Bench","base":"light","colors":{"panel":"#f4efe2"}}"##;
            let imported = updated_preferences(defaults.clone(), &json!({"theme_import": file})).unwrap();
            assert_eq!((imported.theme, imported.theme_id(), imported.custom_themes.len()), (ThemeChoice::Light, "bench", 1));
            assert!(updated_preferences(defaults, &json!({"theme_import": "{\"format\":\"solidcraft-theme/1\"}"})).is_err());
        }

        /// Canvas schemes by ID: choose, import, save, edit and remove through `app.set_preferences`;
        /// inspection lists the schemes and the file of the one in use, and reads back as the same
        /// settings. An unknown ID, a bad file or an edit of a built-in scheme changes nothing.
        #[test]
        fn preferences_choose_import_save_and_edit_canvas_schemes() {
            let defaults = Preferences::default();
            let inspected = inspect_preferences(&defaults);
            assert_eq!(inspected["canvas_scheme"], "follow");
            let listed: Vec<_> = inspected["canvas_schemes"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
            assert_eq!(listed[..5], ["classic", "dark", "light", "realistic", "colour-blind"]);
            assert!(listed.contains(&"solidcraft-95"), "theme-matched schemes are listed by theme ID");
            assert_eq!(inspected["canvas_scheme_file"]["format"], pcbcraft_chrome::canvas_scheme::FORMAT);

            let realistic = updated_preferences(defaults.clone(), &json!({"canvas_scheme": "realistic"})).unwrap();
            assert_eq!(realistic.canvas_scheme_id(), "realistic");
            let read_back = updated_preferences(defaults.clone(), &inspect_preferences(&realistic)).unwrap();
            assert_eq!((read_back.canvas_scheme, read_back.custom_canvas_schemes), (realistic.canvas_scheme.clone(), Vec::new()));
            assert_eq!(updated_preferences(realistic.clone(), &json!({"canvas_scheme": "follow"})).unwrap(), defaults);

            // Save a copy of the scheme in use, then change two of its colours in the same call.
            let saved = updated_preferences(
                realistic.clone(),
                &json!({"canvas_scheme_save": "Bench", "canvas_scheme_colors": {"copper.front": "#112233", "copper.inner.1": "#445566"}}),
            )
            .unwrap();
            let scheme = saved.active_canvas_scheme().unwrap();
            assert_eq!(
                (scheme.id.as_str(), scheme.copper_front, scheme.inner(0)),
                ("bench", egui::Color32::from_rgb(0x11, 0x22, 0x33), egui::Color32::from_rgb(0x44, 0x55, 0x66))
            );
            // An inner colour past the list adds rows; the layers in between keep what they showed.
            let more = updated_preferences(saved.clone(), &json!({"canvas_scheme_colors": {"copper.inner.4": "#abcdef"}})).unwrap();
            let inner = &more.active_canvas_scheme().unwrap().copper_inner;
            assert_eq!((inner.len(), inner[3]), (4, egui::Color32::from_rgb(0xab, 0xcd, 0xef)));
            assert!(updated_preferences(saved.clone(), &json!({"canvas_scheme_colors": {"copper.inner.31": "#abcdef"}})).is_err());
            let inspected = inspect_preferences(&saved);
            assert_eq!(inspected["canvas_scheme_file"]["colors"]["copper.front"], "#112233");
            assert!(inspected["canvas_schemes"].as_array().unwrap().iter().any(|s| s["id"] == "bench" && s["saved"] == true));

            // The exported file imports as an equal scheme under its own ID.
            let file = inspected["canvas_scheme_file"].to_string().replace("\"Bench\"", "\"Bench two\"");
            let imported = updated_preferences(saved.clone(), &json!({"canvas_scheme_import": file})).unwrap();
            let copy = imported.active_canvas_scheme().unwrap();
            assert_eq!(pcbcraft_chrome::canvas_scheme::CanvasScheme { id: scheme.id.clone(), name: scheme.name.clone(), ..copy.clone() }, *scheme);
            let removed = updated_preferences(imported, &json!({"canvas_scheme_remove": "bench-two"})).unwrap();
            assert_eq!((removed.canvas_scheme_id(), removed.custom_canvas_schemes.len()), ("follow", 1));

            for bad in [
                json!({"canvas_scheme": "no-such-scheme"}),
                json!({"canvas_scheme": "classic", "canvas_scheme_colors": {"background": "#000000"}}),
                json!({"canvas_scheme": "bench", "canvas_scheme_colors": {"copper.middle": "#000000"}}),
                json!({"canvas_scheme_import": "{\"format\":\"pcbcraft-canvas-scheme/1\",\"name\":\"X\",\"base\":\"dark\",\"colors\":{\"background\":\"blue\"}}"}),
                json!({"canvas_scheme_remove": "classic"}),
            ] {
                assert!(updated_preferences(saved.clone(), &bad).is_err(), "{bad}");
            }
            let settings = CATALOG.iter().find(|command| command.id == "app.set_preferences").unwrap();
            assert!(settings.check(&json!({"canvas_scheme_colors": {"background": "#00000080"}})).is_err());
            assert!(settings.check(&json!({"canvas_scheme_colors": {}})).is_err());
            assert!(settings.check(&json!({"canvas_scheme": "realistic", "canvas_scheme_save": "Mine"})).is_ok());
        }
    }
}
