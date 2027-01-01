//! PCB presentation actions share the existing session and editor host lifecycle.
use crate::{
    Dialog, PcbApp, ViewId,
    editor_view::{DocumentTarget, Workspace},
};
use egui::Ui;
use pcbcraft_chrome::{
    shell,
    workspace::{self, Placement, RibbonTool, ToolIcon},
};
use pcbcraft_engine::AlignMode;

/// Modify menu alignments: the label and the engine mode each runs.
const ALIGNMENTS: [(&str, AlignMode); 8] = [
    ("Align to Left", AlignMode::Left),
    ("Align to Right", AlignMode::Right),
    ("Align to Top", AlignMode::Top),
    ("Align to Bottom", AlignMode::Bottom),
    ("Align to Vertical Center", AlignMode::CenterX),
    ("Align to Horizontal Center", AlignMode::CenterY),
    ("Distribute Horizontally", AlignMode::DistributeX),
    ("Distribute Vertically", AlignMode::DistributeY),
];

impl PcbApp {
    /// Align or distribute the focused view's selected footprints through the shared engine
    /// command, as one undo step. Refusals, such as too few footprints, appear in the status bar.
    pub(super) fn align_footprints(&mut self, mode: AlignMode) {
        let Some(target) = self.views.active.board.target else { return };
        let params = serde_json::json!({
            "board": target.board, "footprints": self.views.active.board.selection,
            "mode": mode.name(), "expected_revision": self.session.revision(),
        });
        self.run(pcbcraft_engine::ALIGN_FOOTPRINTS, &params);
    }

    /// Exchange the places, rotations and sides of the focused view's two selected footprints
    /// through the shared `pcb.swap_footprints` command, as one undo step. Refusals appear in the
    /// status bar.
    pub(super) fn swap_footprints(&mut self) {
        let Some(target) = self.views.active.board.target else { return };
        let params = serde_json::json!({
            "board": target.board, "footprints": self.views.active.board.selection,
            "expected_revision": self.session.revision(),
        });
        self.run(pcbcraft_engine::SWAP_FOOTPRINTS, &params);
    }

    /// Move the focused view's selected footprints' default reference text clear of pads, open
    /// vias, other references and the board edge through the shared
    /// `pcb.tidy_footprint_references` command, as one undo step. References the user moved stay put; refusals appear in the status bar.
    pub(super) fn tidy_reference_text(&mut self) {
        let Some(target) = self.views.active.board.target else { return };
        let params = serde_json::json!({
            "board": target.board, "footprints": self.views.active.board.selection,
            "expected_revision": self.session.revision(),
        });
        self.run(pcbcraft_engine::TIDY_FOOTPRINT_REFERENCES, &params);
    }

    /// The focused view's selected track segments, without vias or stale ids, in board order.
    /// Lazy, so the ribbon's enable check can stop at the second match.
    pub(super) fn selected_track_ids(&self) -> impl Iterator<Item = uuid::Uuid> + '_ {
        let board = self.views.active.board.target.and_then(|target| self.session.project()?.board_view(target));
        let tracks = board.map_or(&[][..], |board| board.tracks());
        self.views.active.board.tracks.selected.iter().filter(move |id| tracks.binary_search_by_key(*id, |t| t.id).is_ok()).copied()
    }

    /// Only one current straight track can authorize an analysis card or its paint-only range.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn reference_check_selection(
        view: &crate::editor_view::EditorView,
        board: pcbcraft_engine::board::view::BoardView<'_>,
    ) -> Option<crate::board_reference_check::Selection> {
        if !view.board.reference_check.open || crate::board_clipboard::busy(&view.board) {
            return None;
        }
        let track = crate::board_clipboard::selected_visible_track(view, board)?;
        Some(crate::board_reference_check::Selection::Track { id: track.id, layer: track.layer })
    }

    /// Merge the focused view's selected track segments through the shared `pcb.merge_tracks`
    /// command. Like other canvas copper edits, it is validated by background copper preparation
    /// and published as one undo step; refusals appear in the status bar.
    pub(super) fn merge_selected_tracks(&mut self) {
        let Some(source) = self.views.active.input(&self.session) else { return };
        let Some(target) = self.views.active.board.target else { return };
        let tracks: Vec<_> = self.selected_track_ids().collect();
        if tracks.is_empty() {
            return;
        }
        let params = serde_json::json!({"board": target.board, "tracks": tracks, "expected_revision": source.revision});
        self.prepare_canvas_copper(crate::board_drawing::Command::new(source, pcbcraft_engine::MERGE_TRACKS, params));
    }

    /// Run cleanup on the last interactive route placed without loop removal,
    /// as one separate undo step. Clears stale tracking and shows a brief status hint when no
    /// eligible route exists.
    pub(super) fn trigger_post_placement_loop_removal(&mut self) {
        if !self.preferences.routing.post_placement_loop_removal {
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else { return };
        let Some(target) = self.views.active.board.target else { return };
        let eligible = self.views.active.board.tracks.last_route.clone().filter(|last| last.matches(Some(target), self.session.revision()));
        let Some(last) = eligible else {
            self.views.active.board.tracks.last_route = None;
            self.loop_notice = Some("No recent route available for loop removal.".to_owned());
            return;
        };
        self.prepare_last_route(source, last);
    }

    /// Preview the same selection and revision that confirmation will commit.
    fn set_outline_from_selection(&mut self) {
        let Some(target) = self.views.active.board.target else { return };
        let drawings = self.views.active.board.drawing.selection();
        if drawings.is_empty() {
            return;
        }
        let mut params = serde_json::json!({"board":target.board,"drawings":drawings,"expected_revision":self.session.revision(),"dry_run":true});
        match self.session.execute(pcbcraft_engine::SET_OUTLINE_FROM_DRAWINGS, &params) {
            Ok(reply) => {
                let report = &reply["outline_from_drawings"];
                let loops = report["loops"].as_array().map_or(0, Vec::len);
                let replaced = report["replaced"].as_array().map_or(0, Vec::len);
                params["dry_run"] = false.into();
                self.message = None;
                self.dialog = Dialog::OutlinePreview { view: self.views.active.id(), params, loops, replaced };
            }
            Err(error) => self.message = Some(error.to_string()),
        }
    }

    /// Present the requested document here, beside it, or directly in a native window. Target
    /// changes cancel old input and retain each workspace's camera without creating document edits.
    pub(super) fn open_workspace(&mut self, workspace: Workspace, placement: Placement, ctx: &egui::Context) {
        if self.session.project().is_none() || self.home || !matches!(self.dialog, Dialog::None) || self.project_action_pending() {
            return;
        }
        self.queue_view_action(ctx, self.views.active.id(), crate::editor_windows::ViewAction::Workspace { workspace, placement });
    }

    /// Apply a validated placement request only after all hosts finish rendering. Layout creation
    /// and target changes share the same queue and stale-input checks as Detach and Dock.
    pub(super) fn apply_workspace(&mut self, source: ViewId, workspace: Workspace, placement: Placement) {
        if placement == Placement::Here {
            if let Some(view) = self.views.view_mut(source) {
                view.definition = None;
                view.library = None;
                view.manufacturing = None;
                view.render = None;
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(flow) = &mut view.simulation {
                    flow.deactivate();
                }
                view.release_input();
            }
            if let Some(project) = self.session.project() {
                let target = match workspace {
                    Workspace::Schematic => DocumentTarget::Sheet(
                        self.views
                            .view(source)
                            .and_then(|view| view.snapshot(&self.session))
                            .map_or_else(|| project.sheet_target(), |p| p.sheet_target()),
                    ),
                    Workspace::Board => project.board_target().map_or_else(|| DocumentTarget::BoardWorkspace(project.id()), DocumentTarget::Board),
                };
                self.views.open_document(source, target, &self.session);
            }
            self.pointer = None;
            self.pointer_next = None;
            return;
        }
        let id = match placement {
            Placement::Here => Some(source),
            Placement::Beside => self.views.open_beside(source),
            Placement::Window if !crate::IN_BROWSER => {
                self.views.open_window(source).and_then(|host| self.views.hosts.get(&host).map(|host| host.focused))
            }
            Placement::Window => None,
        };
        if let Some(id) = id {
            self.views.switch_workspace(id, workspace, &self.session);
            self.pointer = None;
            self.pointer_next = None;
        }
    }

    /// Draw PCB commands by task while preserving the focused board's command handlers.
    /// Layout is the fallback for slots not handled by these PCB task groups.
    pub(super) fn board_tab(&mut self, ui: &mut Ui, slot: usize) {
        match slot {
            crate::ribbon::DRAW_TAB => self.board_draw_tab(ui),
            2 => self.board_analyze_tab(ui),
            crate::ribbon::MANUFACTURE_TAB => self.board_manufacture_tab(ui),
            _ => self.board_layout_tab(ui),
        }
    }

    /// Placement, routing and selection edits, with board setup and synchronization.
    fn board_layout_tab(&mut self, ui: &mut Ui) {
        let enabled = self.session.project().and_then(|project| project.board_target()).is_some();
        let editing = self.views.active.board.editing_footprint();
        let place = [
            RibbonTool {
                icon: ToolIcon::Footprint,
                label: "Footprint",
                description: "Assign and place component footprints",
                shortcut: "",
                enabled: enabled && self.session.project().is_some_and(|p| p.components().next().is_some()),
                active: false,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Zone,
                label: "Zone",
                description: "Draw zone outlines",
                shortcut: "",
                enabled: enabled && self.can_route() && !editing,
                active: self.views.active.board.zones.tool.is_some(),
                menu_check: None,
            },
        ];
        let keeps_layout =
            self.session.project().and_then(|p| p.board_target().and_then(|target| p.board_view(target))).is_some_and(|b| b.keeps_layout());
        // Menu-only rows keep the Layout row's width, so no other group folds.
        let dimension = [
            RibbonTool {
                icon: ToolIcon::Measure,
                label: "Dimension",
                description: "Add a dimension between two features",
                shortcut: "",
                enabled: enabled && !editing,
                active: self.views.active.board.dimension.tool,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Move,
                label: "Driving",
                description: "Add dimensions as driving",
                shortcut: "",
                enabled,
                active: self.views.active.board.dimension.driving,
                menu_check: Some(pcbcraft_chrome::menu::CheckKind::Toggle),
            },
            RibbonTool {
                icon: ToolIcon::Rotate,
                label: "Keep layout",
                description: "Turn parts with their dimension-connected group",
                shortcut: "",
                enabled: enabled && !crate::board_clipboard::shows_earlier(&self.views.active.board),
                active: keeps_layout,
                menu_check: Some(pcbcraft_chrome::menu::CheckKind::Toggle),
            },
        ];
        match workspace::ribbon_group_with_menu(ui, "Place", &place, &dimension) {
            Some(0) => {
                let component = self.session.project().and_then(|p| p.board_target().and_then(|target| p.board_view(target))).and_then(|board| {
                    board.footprints().find(|f| !f.component.is_empty() && self.views.active.board.selection.contains(&f.id)).map(|f| f.component)
                });
                self.begin_footprint_assignment(component);
            }
            Some(1) => self.begin_zone(),
            Some(2) => self.start_dimension(),
            Some(3) => self.views.active.board.dimension.driving ^= true,
            // A board setting, set through the command MCP clients use, so it is one undo step.
            Some(4) => {
                let mode = if keeps_layout { "least_movement" } else { "keep_layout" };
                let revision = self.session.revision();
                self.run("pcb.set_dimension_follow", &serde_json::json!({"mode":mode,"expected_revision":revision}));
            }
            _ => {}
        }
        workspace::ribbon_separator(ui);
        self.board_route_tools(ui);
        workspace::ribbon_separator(ui);
        self.board_layout_actions(ui);
        workspace::ribbon_separator(ui);
        let idle = enabled && !crate::board_clipboard::busy(&self.views.active.board);
        let selected_items = self.session.project().is_some_and(|p| !crate::board_clipboard::selection(&self.views.active.board, p).is_empty());
        let copy_shortcut = self.keymap.display_or_empty(crate::keymap::EDIT_COPY);
        let paste_shortcut = self.keymap.display_or_empty(crate::keymap::EDIT_PASTE);
        let cut_shortcut = self.keymap.display_or_empty(crate::keymap::EDIT_CUT);
        let paste_options_shortcut = self.keymap.display_or_empty(crate::keymap::EDIT_PASTE_OPTIONS);
        let duplicate_shortcut = self.keymap.display_or_empty(crate::keymap::EDIT_DUPLICATE);
        let clipboard_tools: Vec<_> = [
            ("Copy", "Copy selected PCB items", copy_shortcut.as_str(), idle && selected_items),
            ("Paste", "Paste from system clipboard", paste_shortcut.as_str(), enabled),
            ("Cut", "Cut selected PCB items", cut_shortcut.as_str(), idle && selected_items),
            ("Paste Options…", "Choose PCB paste options", paste_options_shortcut.as_str(), enabled),
            ("Duplicate", "Duplicate selected PCB items", duplicate_shortcut.as_str(), idle && selected_items),
        ]
        .into_iter()
        .map(|(label, description, shortcut, enabled)| RibbonTool {
            icon: ToolIcon::Sheet,
            label,
            description,
            shortcut,
            enabled,
            active: false,
            menu_check: None,
        })
        .collect();
        match workspace::ribbon_group_with_menu(ui, "Clipboard", &clipboard_tools[..2], &clipboard_tools[2..]) {
            Some(0) => self.copy_board_clipboard(ui.ctx(), false),
            Some(1) => self.request_clipboard(ui.ctx(), false),
            Some(2) => self.copy_board_clipboard(ui.ctx(), true),
            Some(3) => self.request_clipboard(ui.ctx(), true),
            Some(4) => self.duplicate_board_clipboard(),
            _ => {}
        }
        workspace::ribbon_separator(ui);

        let enabled = enabled && !crate::board_clipboard::shows_earlier(&self.views.active.board);
        let group_moving = self.views.active.board.movement.active();
        let selected = enabled && self.views.active.board.selection.len() == 1;
        let reference = enabled && self.views.active.board.reference.selected.is_some();
        // Move also starts a copper move when tracks or vias are selected and no footprint is.
        let copper = enabled && self.views.active.board.selection.is_empty() && !self.views.active.board.tracks.selected.is_empty();
        // Rotate also turns a selection of circular arcs alone about its centre.
        let arcs = copper
            && self.session.project().and_then(|p| p.board_view(self.views.active.board.target?)).is_some_and(|board| {
                let arcs = board.arc_tracks();
                self.views.active.board.tracks.selected.iter().all(|id| arcs.binary_search_by_key(id, |arc| arc.id).is_ok())
            });
        let move_shortcut = self.keymap.display_or_empty(crate::keymap::BOARD_MOVE);
        let rotate_shortcut = self.keymap.display_or_empty(crate::keymap::BOARD_ROTATE_CCW);
        let flip_shortcut = self.keymap.display_or_empty(crate::keymap::BOARD_FLIP);
        let delete_shortcut = self.keymap.display_or_empty(crate::keymap::EDIT_DELETE);
        let modify = [
            RibbonTool {
                icon: ToolIcon::Move,
                label: "Move",
                description: "Move selected PCB items or text",
                shortcut: &move_shortcut,
                enabled: enabled && (selected_items || reference || copper) && !editing,
                active: editing,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Rotate,
                label: "Rotate",
                description: "Rotate selected footprint, text or circular tracks counterclockwise",
                shortcut: &rotate_shortcut,
                enabled: !group_moving && (selected || reference || editing || arcs),
                active: false,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Mirror,
                label: "Flip",
                description: "Flip footprint to the other side",
                shortcut: &flip_shortcut,
                enabled: !group_moving && (selected || self.views.active.board.draft.is_some()),
                active: false,
                menu_check: None,
            },
        ];
        let delete = RibbonTool {
            icon: ToolIcon::Delete,
            label: "Delete",
            description: "Delete selected PCB items",
            shortcut: &delete_shortcut,
            enabled: idle && (selected_items || reference),
            active: false,
            menu_check: None,
        };
        let merge = RibbonTool {
            icon: ToolIcon::Track,
            label: "Merge Tracks",
            description: "Merge selected straight track segments",
            shortcut: "",
            enabled: idle && !editing && !self.views.active.board.tracks.committing() && self.selected_track_ids().nth(1).is_some(),
            active: false,
            menu_check: None,
        };
        let straighten = RibbonTool {
            icon: ToolIcon::Track,
            label: "Straighten Tracks…",
            description: "Remove detours and needless corners from the selected tracks",
            shortcut: "",
            enabled: idle && !editing && !self.views.active.board.tracks.committing() && self.selected_track_ids().next().is_some(),
            active: matches!(self.dialog, Dialog::StraightenTracks(_)),
            menu_check: None,
        };
        let set_outline = RibbonTool {
            icon: ToolIcon::Zone,
            label: "Set Board Outline from Selection",
            description: "Replace the board outline with the selected graphics",
            shortcut: "",
            enabled: idle && !editing && !self.views.active.board.drawing.selection().is_empty(),
            active: false,
            menu_check: None,
        };
        let count = self.views.active.board.selection.len();
        let aligns: Vec<RibbonTool> = ALIGNMENTS
            .iter()
            .map(|(label, mode)| RibbonTool {
                icon: ToolIcon::Align,
                label,
                description: label,
                shortcut: "",
                enabled: enabled && !editing && count >= mode.minimum(),
                active: false,
                menu_check: None,
            })
            .collect();
        let circle = RibbonTool {
            icon: ToolIcon::Align,
            label: "Arrange on Circle…",
            description: "Place selected footprints at even angles around a point",
            shortcut: "",
            enabled: enabled && !editing && crate::arrange_circle::can_arrange(count),
            active: matches!(self.dialog, Dialog::ArrangeCircle(_)),
            menu_check: None,
        };
        let tidy = RibbonTool {
            icon: ToolIcon::Text,
            label: "Tidy Reference Text",
            description: "Move selected footprints' default reference text clear of pads, open vias, other references and the board edge",
            shortcut: "",
            enabled: enabled && !editing && count > 0,
            active: false,
            menu_check: None,
        };
        let swap = RibbonTool {
            icon: ToolIcon::Shared("swap"),
            label: "Swap Parts",
            description: "Exchange the places, rotations and sides of the two selected footprints",
            shortcut: "",
            enabled: enabled && !editing && count == 2,
            active: false,
            menu_check: None,
        };
        let copy_layout = RibbonTool {
            icon: ToolIcon::Sheet,
            label: "Copy Layout to Matching Blocks…",
            description: "Place and route the copies of the selected block like the block itself",
            shortcut: "",
            enabled: enabled && !editing && count > 0,
            active: matches!(self.dialog, Dialog::CopyLayout(_)),
            menu_check: None,
        };
        let footprint_array = RibbonTool {
            icon: ToolIcon::Align,
            label: "Place Array…",
            description: "Repeat selected unlocked footprints in a grid or circular array",
            shortcut: "",
            enabled: enabled && !editing && crate::footprint_array::can_array(count),
            active: matches!(self.dialog, Dialog::FootprintArray(_)),
            menu_check: None,
        };
        let decoupling = RibbonTool {
            icon: ToolIcon::Align,
            label: "Decoupling…",
            description: "Tie selected capacitors to the supply pins they serve and set how near they must be",
            shortcut: "",
            enabled: enabled && !editing && self.can_tie_capacitors(),
            active: matches!(self.dialog, Dialog::Decoupling(_)),
            menu_check: None,
        };
        let menu: Vec<_> = [delete, merge, straighten]
            .into_iter()
            .chain(aligns)
            .chain([circle, swap, tidy, copy_layout, set_outline, decoupling, footprint_array])
            .collect();
        match workspace::ribbon_group_with_menu(ui, "Modify", &modify, &menu) {
            Some(0) => self.views.active.board.move_requested = true,
            Some(1) => self.views.active.board.rotate_requested = 90,
            Some(2) => self.views.active.board.flip_requested = true,
            Some(3) => self.delete_board_items(),
            Some(4) => self.merge_selected_tracks(),
            Some(5) => self.begin_straighten_tracks(),
            Some(index) if (6..6 + ALIGNMENTS.len()).contains(&index) => self.align_footprints(ALIGNMENTS[index - 6].1),
            Some(index) if index == 6 + ALIGNMENTS.len() => self.begin_arrange_circle(),
            Some(index) if index == 7 + ALIGNMENTS.len() => self.swap_footprints(),
            Some(index) if index == 8 + ALIGNMENTS.len() => self.tidy_reference_text(),
            Some(index) if index == 9 + ALIGNMENTS.len() => self.begin_copy_layout(),
            Some(index) if index == 10 + ALIGNMENTS.len() => self.set_outline_from_selection(),
            Some(index) if index == 11 + ALIGNMENTS.len() => self.begin_decoupling(),
            Some(index) if index == 12 + ALIGNMENTS.len() => self.begin_footprint_array(),
            _ => {}
        }
    }

    /// Board-wide actions operate on the focused board. Removing pours keeps the authored zones.
    fn board_layout_actions(&mut self, ui: &mut Ui) {
        let project = self.session.project();
        let enabled = project.and_then(|project| project.board_target()).is_some();
        let board = project.and_then(|project| self.views.active.board.target.and_then(|target| project.board_view(target)));
        let can_pour = !self.views.active.board.editing_footprint()
            && !crate::board_clipboard::shows_earlier(&self.views.active.board)
            && board.is_some_and(|board| !board.zones().is_empty());
        let fill_shortcut = self.keymap.display_or_empty(crate::keymap::BOARD_POUR_COPPER);
        let unfill_shortcut = self.keymap.display_or_empty(crate::keymap::BOARD_REMOVE_POURS);
        let tools = [
            RibbonTool {
                icon: ToolIcon::Sync,
                label: "Update PCB",
                description: "Update PCB from schematic",
                shortcut: "",
                enabled: self.session.project().is_some() && self.views.active.input(&self.session).is_some(),
                active: false,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Settings,
                label: "Setup",
                description: "Board setup",
                shortcut: "",
                enabled,
                active: false,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Refill,
                label: "Pour copper",
                description: "Fill zone outlines with copper",
                shortcut: &fill_shortcut,
                enabled: can_pour,
                active: false,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Delete,
                label: "Remove pours",
                description: "Remove poured copper and keep zone outlines",
                shortcut: &unfill_shortcut,
                enabled: can_pour && board.is_some_and(|board| board.zone_fill_enabled()),
                active: false,
                menu_check: None,
            },
            self.output_setup_tool(),
        ];
        let menu = [RibbonTool {
            icon: ToolIcon::Annotate,
            label: "Renumber by position…",
            description: "Preview and apply schematic reference renumbering in board order",
            shortcut: "",
            enabled: enabled
                && self.views.active.input(&self.session).is_some()
                && !self.views.active.board.editing_footprint()
                && crate::board_renumber::source_available(&self.views.active),
            active: matches!(self.dialog, Dialog::BoardRenumber(_)),
            menu_check: None,
        }];
        match workspace::ribbon_group_with_menu(ui, "Board", &tools, &menu) {
            Some(0) => self.message = self.begin_board_update(self.views.active.id()).err(),
            Some(1) => self.begin_board_setup(self.views.active.id()),
            Some(2) => self.refill_zones(ui.ctx()),
            Some(3) => self.unfill_zones(ui.ctx()),
            Some(4) => self.begin_output_setup(),
            Some(5) => self.message = self.begin_board_renumber(self.views.active.id()).err(),
            _ => {}
        }
    }

    /// Tracks and vias share layer and dimension controls. Route › Pair, Track group and Tune
    /// length arm their tools from the group's menu, under the same conditions as the track tool.
    fn board_route_tools(&mut self, ui: &mut Ui) {
        let enabled = self.session.project().and_then(|project| project.board_target()).is_some();
        let editing = self.views.active.board.editing_footprint();
        let route_shortcut = self.keymap.display_or_empty(crate::keymap::BOARD_ROUTE);
        let pair_shortcut = self.keymap.display_or_empty(crate::keymap::BOARD_ROUTE_PAIR);
        let group_shortcut = self.keymap.display_or_empty(crate::keymap::BOARD_ROUTE_GROUP);
        let via_shortcut = self.keymap.display_or_empty(crate::keymap::BOARD_VIA);
        let tools = [
            RibbonTool {
                icon: ToolIcon::Track,
                label: "Track",
                description: "Route tracks on the active copper layer",
                shortcut: &route_shortcut,
                enabled: enabled && self.can_route() && !editing,
                active: self.views.active.board.tracks.tool,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Via,
                label: "Via",
                description: "Place vias",
                shortcut: &via_shortcut,
                enabled: enabled && self.can_place_via() && !editing,
                active: self.views.active.board.tracks.via_tool,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Settings,
                label: "Router Settings",
                description: "Choose how to route new tracks and drag existing tracks",
                shortcut: "",
                enabled,
                active: self.views.active.board.router_settings_open,
                menu_check: Some(pcbcraft_chrome::menu::CheckKind::Toggle),
            },
        ];
        let menu = [
            RibbonTool {
                icon: ToolIcon::Track,
                label: "Follow circle",
                description: "Route around a circular hole or graphic with tangent connections",
                shortcut: "",
                enabled: enabled && self.can_route_circular() && !editing,
                active: self.views.active.board.tracks.radius.active && self.views.active.board.tracks.radius.guided,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Track,
                label: "Radius track",
                description: "Route a circular track at a specified centerline radius",
                shortcut: "",
                enabled: enabled && self.can_route_circular() && !editing,
                active: self.views.active.board.tracks.radius.active && !self.views.active.board.tracks.radius.guided,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Pair,
                label: "Pair",
                description: "Route differential pairs on the active copper layer",
                shortcut: &pair_shortcut,
                // A finished route still being applied keeps the tool as it is, as the shortcut does.
                enabled: enabled && self.can_route() && !editing && !self.views.active.board.tracks.committing(),
                active: self.views.active.board.tracks.pair.tool,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::TrackGroup,
                label: "Track group",
                description: "Route several nets side by side on the active copper layer",
                shortcut: &group_shortcut,
                enabled: enabled && self.can_route() && !editing && !self.views.active.board.tracks.committing(),
                active: self.views.active.board.tracks.bundle.tool,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Track,
                label: "Follow Board Edge",
                description: pcbcraft_engine::board::route::EDGE_ROUTE_UNAVAILABLE
                    .unwrap_or("Preview and place a straight track parallel to one closed Board Outline edge"),
                shortcut: "",
                enabled: pcbcraft_engine::board::route::EDGE_ROUTE_UNAVAILABLE.is_none()
                    && enabled
                    && self.can_route()
                    && !editing
                    && !self.views.active.board.tracks.committing()
                    && !self.views.active.board.tracks.route_tool_armed(),
                active: false,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Tune,
                label: "Tune length",
                description: "Lengthen a straight track or differential pair with a meander",
                shortcut: "",
                enabled: enabled && self.can_route() && !editing && !self.views.active.board.tracks.committing(),
                active: self.views.active.board.tracks.tune.tool,
                menu_check: None,
            },
        ];
        match workspace::ribbon_group_with_menu(ui, "Route", &tools, &menu) {
            Some(0) => self.start_route(),
            Some(1) => self.start_via(),
            Some(2) => {
                let view = &mut self.views.active;
                view.board.router_settings_open = !view.board.router_settings_open;
                if !view.board.router_settings_open {
                    view.panels[crate::workspace_panels::ROUTER].cancel_drag();
                }
            }
            Some(3) => self.start_circle_route(),
            Some(4) => self.start_radius_route(),
            Some(5) => self.start_route_pair(),
            Some(6) => self.start_route_group(),
            Some(7) => self.begin_board_edge_route(),
            Some(8) => self.start_route_tune(),
            _ => {}
        }
    }

    /// Draw live, view-local controls in the same movable shell as Layers and Properties.
    /// An in-progress edit keeps its captured policy and may continue outside the card.
    pub(super) fn router_settings_panel(&mut self, ui: &Ui, area: egui::Rect, dock: egui::Rect) -> egui::Rect {
        use crate::board_tracks::DragPolicy;
        use pcbcraft_chrome::{controls, menu, settings, workspace::panels::Position};
        use pcbcraft_engine::board::route::{Mode, Posture};

        let enabled = matches!(self.dialog, Dialog::None) && !self.files.busy() && !self.project_action_pending();
        let unit = self.preferences.units;
        let view = &mut self.views.active;
        if !view.board.router_settings_open {
            return egui::Rect::NOTHING;
        }
        let id = egui::Id::unique(("router_settings", self.views.host, view.id()));
        let state = &mut view.board;
        let panel = &mut view.panels[crate::workspace_panels::ROUTER];
        let width = workspace::panels::card_width(area, false);
        if !panel.is_dragging() && panel.position() == Position::Floating && panel.saved_state().at.is_none() {
            panel.set_position(Position::Floating, Some([(area.width() - width) / 2.0, 20.0]));
        }
        let can_change_mode = enabled && !state.editing_footprint() && state.tracks.can_change_mode();
        let can_change_policy = enabled && !state.editing_footprint() && state.tracks.can_change_policy();
        let loop_controls_enabled = enabled && !state.editing_footprint();
        let (original, original_merge) = state.tracks.policy();
        let (mut mode, mut merge) = (original, original_merge);
        let mut drag_mode = state.tracks.drag_policy;
        let mut routing = self.preferences.routing;
        let original_routing = routing;
        let mut close = false;
        let (rect, toggle, header_close) =
            panel.show_dismissible(ui, id, "Router Settings", area, dock, state.router_settings_collapsed, width, |ui| {
                ui.add_enabled_ui(enabled && !state.tracks.committing(), |ui| {
                    let toggle = settings::checkbox(ui, "Follow circles with Alt", "Follow circles with Alt", &mut state.tracks.auto_follow_circle);
                    pcbcraft_chrome::automation::publish(ui, &toggle, "router:auto_follow_circle");
                });
                if state.tracks.radius.active {
                    ui.add_enabled_ui(enabled && !state.tracks.committing(), |ui| state.tracks.radius.controls(ui, unit));
                    if controls::named_button(
                        ui,
                        true,
                        "Close",
                        if state.tracks.radius.guided { "router:guide:close" } else { "router:radius:close" },
                    )
                    .clicked()
                    {
                        close = true;
                    }
                    return;
                }
                ui.add_enabled_ui(enabled && !state.editing_footprint() && !state.tracks.committing(), |ui| {
                    let label = "Track corners";
                    ui.label(label);
                    menu::named_choice(
                        ui,
                        label,
                        &mut state.tracks.corners,
                        &[(Posture::Diagonal, "diagonal", "45°"), (Posture::Orthogonal, "orthogonal", "90°")],
                        "router:corners",
                    );
                });
                let mut policy = if mode == Mode::ShoveVias { Mode::Shove } else { mode };
                ui.add_enabled_ui(can_change_mode, |ui| {
                    let routing_label = "Routing new tracks";
                    ui.label(routing_label);
                    if menu::named_choice(
                        ui,
                        routing_label,
                        &mut policy,
                        &[
                            (Mode::Walkaround, "walkaround", "Walkaround"),
                            (Mode::Shove, "shove", "Shove"),
                            (Mode::Highlight, "highlight", "Highlight collisions"),
                        ],
                        "router:new_track_policy",
                    ) {
                        mode = policy;
                    }
                    if policy == Mode::Shove {
                        let mut vias = mode == Mode::ShoveVias;
                        let via_toggle = settings::checkbox(ui, "Shove through vias", "Shove through vias", &mut vias);
                        pcbcraft_chrome::automation::publish(ui, &via_toggle, "router:new_tracks:shove_through_vias");
                        if via_toggle.changed() {
                            mode = if vias { Mode::ShoveVias } else { Mode::Shove };
                        }
                    }
                })
                .response
                .on_disabled_hover_text("Finish or cancel the current edit to change routing mode.");
                ui.add_enabled_ui(can_change_policy, |ui| {
                    if policy == Mode::Shove {
                        let merge_toggle = settings::checkbox(ui, "Merge same-net copper", "Merge same-net copper", &mut merge);
                        pcbcraft_chrome::automation::publish(ui, &merge_toggle, "router:new_tracks:merge_same_net");
                    }
                    ui.separator();
                    let drag_label = "Dragging existing tracks";
                    ui.label(drag_label);
                    menu::named_choice(
                        ui,
                        drag_label,
                        &mut drag_mode,
                        &[
                            (DragPolicy::Route(Mode::Highlight), "highlight", "Highlight collisions"),
                            (DragPolicy::Free, "free", "Free drag"),
                            (DragPolicy::Stop, "stop_at_clearance", "Stop at clearance"),
                            (DragPolicy::Route(Mode::Shove), "shove", "Shove"),
                            (DragPolicy::Route(Mode::ShoveVias), "shove_vias", "Shove through vias"),
                            (DragPolicy::Route(Mode::Walkaround), "walkaround", "Walkaround"),
                        ],
                        "router:track_drag_policy",
                    );
                })
                .response
                .on_disabled_hover_text("Finish or cancel the current edit to change router policy.");
                ui.separator();
                ui.add_enabled_ui(loop_controls_enabled, |ui| {
                    ui.label("Loop removal");
                    let mut label = String::from("Auto-clean up tracks");
                    if let Some(key) = self.keymap.display_for(crate::keymap::BOARD_TOGGLE_LOOP_REMOVAL) {
                        label.push_str(&format!(" ({key})"));
                    }
                    let auto = settings::checkbox(ui, &label, &label, &mut routing.auto_remove_loops);
                    pcbcraft_chrome::automation::publish(ui, &auto, "router:loop_removal:remove_loops");
                    let per_net = state.target.is_some_and(|board| self.board_appearance.has_remove_loops_override(board));
                    ui.add_enabled_ui(routing.via_loop_removal_applicable(per_net), |ui| {
                        let vias = settings::checkbox(ui, "Remove loops with vias", "Remove loops with vias", &mut routing.remove_loops_with_vias);
                        pcbcraft_chrome::automation::publish(ui, &vias, "router:loop_removal:remove_vias");
                    });
                });
                let dismiss = controls::button(ui, "Close");
                pcbcraft_chrome::automation::publish(ui, &dismiss, "router:close");
                close = dismiss.clicked();
            });
        if can_change_mode && mode != original {
            state.tracks.select_mode(mode);
        }
        if can_change_policy {
            if merge != original_merge {
                state.tracks.select_same_net_merge(merge);
            }
            state.tracks.drag_policy = drag_mode;
        }
        if loop_controls_enabled && routing != original_routing {
            self.preferences.routing = routing;
            state.tracks.invalidate_preview_preparation();
        }
        state.router_settings_collapsed ^= toggle;
        if close || header_close {
            state.router_settings_open = false;
            panel.cancel_drag();
        }
        rect
    }

    /// Draw graphic paths on the active layer; routing and editing remain in Layout.
    fn board_draw_tab(&mut self, ui: &mut Ui) {
        let enabled = self.session.project().and_then(|project| project.board_target()).is_some();
        let editing = self.views.active.board.editing_footprint();
        let can_draw =
            self.session.project().and_then(|project| self.views.active.board.target.and_then(|target| project.board_view(target))).is_some_and(
                |board| {
                    crate::board_drawing::can_draw(board, self.views.active.board.active_layer.as_deref(), &self.views.active.board.hidden_layers)
                },
            );
        let can_curve = self
            .session
            .project()
            .and_then(|p| self.views.active.board.target.and_then(|t| p.board_view(t)))
            .is_some_and(|b| crate::board_drawing::curve_active(b, self.views.active.board.active_layer.as_deref()));
        let outline = [
            RibbonTool {
                icon: ToolIcon::Line,
                label: "Line",
                description: "Draw lines on active layer",
                shortcut: "",
                enabled: enabled && can_draw && !editing,
                active: self.views.active.board.drawing.tool == Some(crate::board_drawing::Tool::Lines),
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Rectangle,
                label: "Rectangle",
                description: "Draw rectangle on active layer",
                shortcut: "",
                enabled: enabled && can_draw && !editing,
                active: self.views.active.board.drawing.tool == Some(crate::board_drawing::Tool::Rectangle),
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Circle,
                label: "Circle",
                description: "Draw circle on active layer",
                shortcut: "",
                enabled: enabled && can_draw && can_curve && !editing,
                active: self.views.active.board.drawing.tool == Some(crate::board_drawing::Tool::Circle),
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Shared("arc_center"),
                label: "Arc",
                description: "Draw arc by center, start and end direction",
                shortcut: "",
                enabled: enabled && can_draw && can_curve && !editing,
                active: self.views.active.board.drawing.tool == Some(crate::board_drawing::Tool::Arc),
                menu_check: None,
            },
        ];
        let picked = workspace::ribbon_group(ui, "Draw", &outline);
        if let Some(index) = picked {
            let tool = match index {
                0 => crate::board_drawing::Tool::Lines,
                1 => crate::board_drawing::Tool::Rectangle,
                2 => crate::board_drawing::Tool::Circle,
                _ => crate::board_drawing::Tool::Arc,
            };
            let layer = self.views.active.board.active_layer.clone();
            self.views.active.board.tracks.cancel();
            self.views.active.board.measure.cancel();
            self.views.active.board.dimension.cancel();
            self.views.active.board.drawing.start(tool, layer);
        }
        let chamfer_target = self
            .session
            .project()
            .and_then(|project| self.views.active.board.target.and_then(|target| project.board_view(target)))
            .and_then(|board| crate::board_outline_corners::default_target_drawing(board, self.views.active.board.drawing.selected.as_deref()));
        use pcbcraft_engine::board::drawing::CornerStyle;
        let can_round = chamfer_target.as_ref().is_some_and(|d| {
            self.session
                .project()
                .and_then(|p| p.board_view(self.views.active.board.target?))
                .is_some_and(|v| crate::board_outline_corners::can_round(v, d))
        });
        let corners = [
            (CornerStyle::Chamfer, ToolIcon::Chamfer, "Chamfer", "Chamfer corners of a board outline", chamfer_target.is_some()),
            (CornerStyle::Round, ToolIcon::Fillet, "Round", "Round corners of a board outline", can_round),
        ]
        .map(|(style, icon, label, description, available)| RibbonTool {
            icon,
            label,
            description,
            shortcut: "",
            enabled: enabled && !editing && available,
            active: matches!(&self.dialog, Dialog::OutlineCorners(e) if e.style==style),
            menu_check: None,
        });
        if let Some(index) = workspace::ribbon_group(ui, "Corners", &corners)
            && let Some(drawing) = chamfer_target
            && let Some(source) = self.views.active.input(&self.session)
        {
            self.views.active.board.tracks.cancel();
            self.views.active.board.measure.cancel();
            self.views.active.board.dimension.cancel();
            self.views.active.board.drawing.cancel();
            self.views.active.board.drawing.select(Some(drawing.id.to_string()));
            self.begin_outline_corners(crate::board_outline_corners::OpenRequest {
                style: if index == 1 { CornerStyle::Round } else { CornerStyle::Chamfer },
                source,
                drawing: drawing.id,
                corners: None,
            });
        }
        let has_silkscreen = self
            .session
            .project()
            .and_then(|project| self.views.active.board.target.and_then(|target| project.board_view(target)))
            .is_some_and(crate::board_code::available);
        let silkscreen = [RibbonTool {
            icon: ToolIcon::Grid,
            label: "QR code",
            description: "Place a QR code on silkscreen",
            shortcut: "",
            enabled: enabled && has_silkscreen && !editing,
            active: self.views.active.board.drawing.tool == Some(crate::board_drawing::Tool::Code) || matches!(self.dialog, Dialog::Code(_)),
            menu_check: None,
        }];
        if workspace::ribbon_group(ui, "Silkscreen", &silkscreen) == Some(0) {
            self.begin_code();
        }
        let import = [RibbonTool {
            icon: ToolIcon::Shared("import"),
            label: "Artwork",
            description: "Import SVG or DXF artwork or a board outline",
            shortcut: "",
            enabled: enabled && !editing && self.views.active.board.target.is_some(),
            active: matches!(self.dialog, Dialog::ArtworkImport(_)),
            menu_check: None,
        }];
        if workspace::ribbon_group(ui, "Import", &import) == Some(0) {
            self.views.active.board.tracks.cancel();
            self.views.active.board.measure.cancel();
            self.views.active.board.drawing.cancel();
            self.begin_artwork_import(self.views.active.id());
        }
    }

    /// Persistent layer and dimension fields follow the focused board across every PCB tab.
    pub(super) fn board_ribbon_controls(&mut self, ui: &mut Ui, compact: bool) {
        let enabled = self.session.project().and_then(|project| project.board_target()).is_some();
        self.active_layer_field(ui, compact);
        self.board_size_controls(ui, enabled, compact);
        if self.views.active.board.tracks.via_tool {
            let revision = self.session.revision();
            if let Some(project) = self.session.project() {
                let state = &mut self.views.active.board.tracks;
                if let Some(board) = project.board_target() {
                    if let Some(view) = project.board_view(board) {
                        state.refresh_net_choices(view, revision);
                    }
                    let choices = &state.via_choices.as_ref().map(|(_, _, c)| c.as_slice()).unwrap_or_default();
                    let current = state.via_target.as_ref().map_or_else(
                        || "Automatic".to_owned(),
                        |target| choices.iter().find(|c| &c.target == target).map_or_else(|| "Selected net".into(), |c| c.label.clone()),
                    );
                    let response =
                        workspace::ribbon_field(ui, "Via net", compact, |ui| crate::board_net_choice::trigger(ui, "Via placement net", &current));
                    if response.clicked()
                        && let Some(source) = self.views.active.input(&self.session)
                    {
                        self.begin_via_net_choice(source, crate::board_net_choice::Destination::Placement);
                    }
                }
            }
        }
    }

    /// Analysis keeps physical checks board-gated; Matching Groups opens on the board's project
    /// and voltage drop on the addressed PCB view.
    fn board_analyze_tab(&mut self, ui: &mut Ui) {
        let enabled = self.session.project().and_then(|project| project.board_target()).is_some();
        let view = self.views.active.id();
        let checks = [
            RibbonTool {
                icon: ToolIcon::Drc,
                label: "DRC",
                description: "Run design rules check",
                shortcut: "",
                enabled,
                active: self.views.active.board.drc.open,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Rules,
                label: "Rules",
                description: "Edit net classes, assignments and board defaults.",
                shortcut: "",
                enabled: self.session.project().is_some(),
                active: false,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Measure,
                label: "Matching Groups",
                description: "Match routed lengths of nets and differential pairs",
                shortcut: "",
                enabled: self.matching_groups_available(),
                active: false,
                menu_check: None,
            },
            RibbonTool {
                icon: ToolIcon::Power,
                label: "Voltage Drop",
                description: "Estimate DC voltage drop from a selected routed net",
                shortcut: "",
                enabled: self.straight_track_view_idle(view),
                active: self.views.active.board.voltage_drop.open,
                menu_check: None,
            },
            #[cfg(not(target_arch = "wasm32"))]
            RibbonTool {
                icon: ToolIcon::Drc,
                label: "Reference copper",
                description: "Check retained zone copper below or above one straight track",
                shortcut: "",
                enabled,
                active: self.views.active.board.reference_check.open,
                menu_check: None,
            },
        ];
        match workspace::ribbon_group(ui, "Checks", &checks) {
            Some(0) => self.run_drc(),
            Some(1) => self.begin_rules(),
            Some(2) => self.begin_matching_groups(),
            Some(3) => self.begin_voltage_drop(view),
            #[cfg(not(target_arch = "wasm32"))]
            Some(4) => {
                self.views.active.board.drc.cancel();
                self.views.active.board.drc.open = false;
                self.views.active.board.compare.close();
                self.views.active.board.reference_check.open = true;
            }
            _ => {}
        }
        workspace::ribbon_separator(ui);
        let measure_shortcut = self.keymap.display_or_empty(crate::keymap::BOARD_MEASURE);
        let measure = [RibbonTool {
            icon: ToolIcon::Measure,
            label: "Measure",
            description: "Measure distance",
            shortcut: &measure_shortcut,
            enabled,
            active: self.views.active.board.measure.tool,
            menu_check: None,
        }];
        if workspace::ribbon_group(ui, "Measure", &measure).is_some() {
            self.start_measure();
        }
        workspace::ribbon_separator(ui);
        let reveal = [RibbonTool {
            icon: ToolIcon::Symbol,
            label: "Reveal schematic",
            description: "Reveal highlighted counterpart",
            shortcut: "",
            enabled,
            active: false,
            menu_check: None,
        }];
        if workspace::ribbon_group(ui, "Cross-probe", &reveal).is_some() {
            self.reveal_counterpart(self.views.active.id());
        }
        workspace::ribbon_separator(ui);
        let reports = [
            self.bom_tool(),
            self.variants_tool(),
            self.statistics_tool(),
            self.mass_tool(),
            self.fabrication_check_tool(),
            #[cfg(not(target_arch = "wasm32"))]
            RibbonTool {
                icon: ToolIcon::SplitView,
                label: "Compare",
                description: "Compare board revisions, outstanding schematic changes or a saved schematic",
                shortcut: "",
                enabled,
                active: self.views.active.board.compare.open,
                menu_check: None,
            },
        ];
        match workspace::ribbon_group(ui, "Reports", &reports) {
            Some(0) => self.open_bom(),
            Some(1) => self.open_variants(),
            Some(2) => self.open_statistics(),
            Some(3) => self.open_mass(),
            Some(4) => self.open_fabrication_check(),
            #[cfg(not(target_arch = "wasm32"))]
            Some(5) => {
                self.message = self.compare_board(ui.ctx(), view, None).err();
            }
            _ => {}
        }
    }

    /// Expose setup, DXF export, package review and saved output recipes from the PCB Layout workspace.
    fn board_manufacture_tab(&mut self, ui: &mut Ui) {
        let board = self.views.active.board.target.map(|target| target.board);
        let setup_tool = self.output_setup_tool();
        let busy = self.fabrication_exports.busy();
        let recipe_enabled = setup_tool.enabled;
        let recipes: Vec<(uuid::Uuid, String, String, String)> = self
            .session
            .project()
            .zip(board)
            .map(|(project, board)| {
                project
                    .output_recipes()
                    .iter()
                    .filter(|recipe| recipe.content.board == board)
                    .map(|recipe| {
                        (
                            recipe.id,
                            format!("recipe:{}", recipe.id),
                            recipe.content.name.clone(),
                            format!("Generate output recipe {}", recipe.content.name),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let review = RibbonTool {
            icon: ToolIcon::Factory,
            label: "Manufacturing",
            description: "Open the Manufacturing workspace",
            shortcut: "",
            enabled: true,
            active: false,
            menu_check: None,
        };
        let recipe_tools: Vec<(&str, RibbonTool<'_>)> = recipes
            .iter()
            .map(|(_, key, name, description)| {
                (
                    key.as_str(),
                    RibbonTool {
                        icon: ToolIcon::Outputs,
                        label: name.as_str(),
                        description: description.as_str(),
                        shortcut: "",
                        enabled: recipe_enabled,
                        active: busy,
                        menu_check: None,
                    },
                )
            })
            .collect();
        let test_points = RibbonTool {
            icon: ToolIcon::Pad,
            label: "Test Points",
            description: "Choose test points for many nets from existing pads and vias",
            shortcut: "",
            enabled: board.is_some() && matches!(self.dialog, Dialog::None | Dialog::TestPoints(_)),
            active: matches!(self.dialog, Dialog::TestPoints(_)),
            menu_check: None,
        };
        match workspace::ribbon_group_with_named_menu(ui, "Fabrication", &[setup_tool, self.dxf_tool(), review, test_points], &recipe_tools) {
            Some(0) => self.begin_output_setup(),
            Some(1) => self.begin_dxf(),
            Some(2) => self.message = self.enter_workspace(ui.ctx(), "manufacturing", Placement::Here).err(),
            Some(3) => self.begin_choose_test_points(),
            Some(index) => {
                if let Some((recipe, _, _, _)) = recipes.get(index - 4) {
                    self.export_fabrication_recipe(ui.ctx(), *recipe);
                }
            }
            None => {}
        }
    }

    /// Capture and export one saved output recipe for the focused board as a ZIP archive
    /// without editing the project.
    pub(super) fn export_fabrication_recipe(&mut self, ctx: &egui::Context, recipe: uuid::Uuid) {
        if !matches!(self.dialog, Dialog::None) || self.fabrication_exports.busy() || self.files.busy() || self.project_action_pending() {
            return;
        }
        let Some(target) = self.views.active.board.target else { return };
        self.file_notice = None;
        let stem = self
            .session
            .project()
            .and_then(|project| project.output_recipes().iter().find(|saved| saved.id == recipe))
            .map_or("board", |saved| saved.content.file_stem.as_str());
        let name = pcbcraft_engine::board::fabrication::archive_name(stem);
        let result = self
            .session
            .export_fabrication_archive(&serde_json::json!({"board": target.board, "recipe": recipe}))
            .map_err(|error| error.to_string())
            .and_then(|archive| {
                let source = crate::board_outputs::Source {
                    board: target,
                    opening: self.session.history_root_revision(),
                    kind: crate::board_outputs::Kind::Fabrication,
                };
                let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
                self.fabrication_exports.start(ctx, source, name, archive, directory, self.preferences.open_manufacturing_after_export)
            });
        self.message = result.err();
    }

    /// The ribbon's active-layer chooser, sharing the Layers card's view-local handler. Hidden
    /// layers stay choosable and say so. The adjacent color action edits the active layer's shared appearance.
    fn active_layer_field(&mut self, ui: &mut Ui, compact: bool) {
        let Some(board) = self.session.project().and_then(|project| self.views.active.board.target.and_then(|target| project.board_view(target)))
        else {
            workspace::ribbon_field_with_extra_width(ui, "Active layer", compact, 0.75, |ui| {
                let mut empty = 0usize;
                ui.add_enabled_ui(false, |ui| workspace::layer_choice(ui, "Active layer", &mut empty, &[(0, "No board", egui::Color32::TRANSPARENT)]))
                    .inner
            });
            return;
        };
        let layers = crate::board_panels::ordered_layers(board);
        let labels: Vec<_> = layers
            .iter()
            .map(|layer| {
                let label = crate::board_panels::layer_name(layer, &layers);
                if self.views.active.board.hidden_layers.contains(&layer.id.to_string()) { format!("{label} (hidden)") } else { label.to_owned() }
            })
            .collect();
        let options: Vec<_> = labels
            .iter()
            .zip(&layers)
            .enumerate()
            .map(|(i, (label, layer))| (i, label.as_str(), self.board_appearance.color(board, layer)))
            .collect();
        let mut selected =
            layers.iter().position(|layer| self.views.active.board.active_layer.as_deref() == Some(layer.id.to_string().as_str())).unwrap_or(0);
        let mut edit_color = false;
        // Slightly wider than a plain field: the picker shares the slot with its colour swatch.
        let changed = workspace::ribbon_field_with_extra_width(ui, "Active layer", compact, 0.75, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                // A swatch of the active layer's colour instead of a "Color…" text button leaves
                // the picker room for layer names; the accessible name and handle stay "Color…".
                let swatch = options.get(selected).map_or(egui::Color32::TRANSPARENT, |(_, _, color)| *color);
                edit_color = pcbcraft_chrome::controls::swatch_button(ui, !options.is_empty(), "Color…", swatch)
                    .on_hover_text("Change active layer color")
                    .clicked();
                workspace::layer_choice(ui, "Active layer", &mut selected, &options)
            })
            .inner
        });
        if let Some(layer) = layers.get(selected) {
            if changed.changed() {
                self.views.active.board.set_layer(&layer.id.to_string(), true, None);
            }
            if edit_color {
                self.begin_layer_color(self.views.active.id(), layer.id.to_string());
            }
        }
    }

    /// Whether the focused board view's active layer is a visible copper layer that can take tracks.
    fn can_route(&self) -> bool {
        let board = &self.views.active.board;
        self.session
            .project()
            .and_then(|project| board.target.and_then(|target| project.board_view(target)))
            .is_some_and(|view| crate::board_tracks::can_route(view, board.active_layer.as_deref(), &board.hidden_layers))
    }

    /// Arm Route › Pair (KiCad: 6) in the focused board view under the same conditions as the
    /// route tool. Drawing, zone, measure and dimension tools are dropped first; the single-track
    /// tool and any unfinished route are replaced. A finished route that is still being applied is
    /// left to complete, and the tool does not change.
    pub(super) fn start_route_pair(&mut self) {
        if self.ready_to_route() {
            self.views.active.board.tracks.start_pair();
        }
    }

    /// Arm Route › Track group in the focused board view, as [`Self::start_route_pair`] does.
    pub(super) fn start_route_group(&mut self) {
        if self.ready_to_route() {
            self.views.active.board.tracks.start_bundle();
        }
    }

    /// Arm Route › Tune length in the focused board view, as [`Self::start_route_pair`] does.
    pub(super) fn start_route_tune(&mut self) {
        if self.ready_to_route() {
            let unit = self.preferences.units;
            self.views.active.board.tracks.start_tune(unit);
        }
    }

    /// Put other canvas tools of the focused board view away for a routing tool. False, with nothing
    /// changed, where the board cannot be routed now.
    fn ready_to_route(&mut self) -> bool {
        if self.views.active.board.tracks.committing() {
            return false;
        }
        if self.views.active.workspace != Workspace::Board || self.views.active.board.editing_footprint() || !self.can_route() {
            return false;
        }
        self.views.active.board.drawing.cancel();
        self.views.active.board.zones.cancel();
        self.views.active.board.measure.cancel();
        self.views.active.board.dimension.cancel();
        true
    }

    /// Run the design rules check for the focused board view with the default rules, opening its
    /// results card. The check reads the current board and never edits it.
    pub(super) fn run_drc(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.views.active.board.reference_check.close();
            self.views.active.board.compare.close();
        }
        if let Some(target) = self.views.active.board.target {
            let had_deferred = self.views.active.board.drc.has_deferred_frame_hint();
            self.message = self.views.active.board.drc.run(&self.session, target).err();
            if had_deferred && !self.views.active.board.drc.has_deferred_frame_hint() {
                self.views.active.cancel_board_pending_frame();
            }
        }
    }

    /// List another page of the focused board view's displayed DRC result, the one after the
    /// last cursor of `trail` (the first page when it is empty), by rerunning the same read-only
    /// check job for that page. An out-of-date result is refused with a status message and its
    /// page stays as it is. A queued page clears the focused finding, so a deferred frame it
    /// owned is canceled like on Run again.
    pub(super) fn page_drc(&mut self, trail: Vec<pcbcraft_engine::board::drc::Cursor>) {
        if let Some(target) = self.views.active.board.target {
            let had_deferred = self.views.active.board.drc.has_deferred_frame_hint();
            self.message = self.views.active.board.drc.turn_page(&self.session, target, trail).err();
            if had_deferred && !self.views.active.board.drc.has_deferred_frame_hint() {
                self.views.active.cancel_board_pending_frame();
            }
        }
    }

    /// Whether the focused board view's board has the two copper layers a through via needs.
    fn can_place_via(&self) -> bool {
        self.session
            .project()
            .and_then(|project| self.views.active.board.target.and_then(|target| project.board_view(target)))
            .is_some_and(crate::board_tracks::can_place_via)
    }

    /// Arm Place › Via (Ctrl+Shift+X) in the focused board view when the board has two copper
    /// layers and no footprint transform is in progress. Drawing and route tools are dropped first.
    pub(super) fn start_via(&mut self) {
        if self.views.active.workspace != Workspace::Board || self.views.active.board.editing_footprint() || !self.can_place_via() {
            return;
        }
        self.views.active.board.drawing.cancel();
        self.views.active.board.zones.cancel();
        self.views.active.board.measure.cancel();
        self.views.active.board.dimension.cancel();
        self.views.active.board.tracks.start_via();
    }

    /// Arm Place › Dimension in the focused board view, dropping other tools as Measure does.
    pub(super) fn start_dimension(&mut self) {
        if self.views.active.workspace != Workspace::Board || self.views.active.board.editing_footprint() {
            return;
        }
        self.views.active.cancel_gesture();
        self.views.active.board.dimension.start();
    }

    /// Resolve a Dimension tool click to the nearest feature of the engine's catalog; the second
    /// pick adds the dimension through `pcb.add_relation`, with the first pick where its feature is
    /// now. An added dimension is confirmed in the status bar. A driving add refused because the
    /// axis is already set, or because the dimension cannot place a part, is kept for the status
    /// bar's Add as reference. Any other refusal names the refused feature and keeps the first
    /// pick, so the second pick can be tried again.
    fn dimension_click(&mut self, click: crate::board_dimension::Click) {
        let Some(target) = self.views.active.board.target else { return };
        self.views.active.board.dimension.refused = None;
        let mut catalog = |fp: Option<&str>| {
            let mut params = serde_json::json!({"board":target.board});
            if let Some(fp) = fp {
                params["fp"] = serde_json::json!(fp);
            }
            self.session.execute("pcb.feature_catalog", &params).unwrap_or_default()
        };
        let origin = catalog(None);
        let part = click.footprint.as_deref().map(|fp| catalog(Some(fp))).unwrap_or_default();
        let Some(pick) = crate::board_dimension::nearest(&click, &origin, &part) else {
            self.message = Some("Click a feature of a part, or the board origin.".into());
            return;
        };
        if !self.views.active.board.dimension.refresh(&mut catalog) {
            self.message = Some("The first pick is no longer on the board. Pick it again.".into());
            return;
        }
        self.message = None;
        let name = self.dimension_feature(&pick.0);
        let Some(mut params) = self.views.active.board.dimension.pick(pick, name.clone()) else { return };
        params["board"] = serde_json::json!(target.board);
        params["expected_revision"] = serde_json::json!(click.source.revision);
        match self.run_project_command("pcb.add_relation", &params, None) {
            None => {
                self.views.active.board.dimension.finish();
                self.dimension_added(&params);
            }
            Some(pcbcraft_engine::CommandError::RelationRefused { reason: "axis_already_set" | "not_driving", .. }) => {
                self.views.active.board.dimension.finish();
                if let Some(object) = params.as_object_mut() {
                    object.remove("driving");
                }
                self.views.active.board.dimension.refused = self.message.clone().map(|message| (params, message));
            }
            Some(_) => {
                let first = self.views.active.board.dimension.first_name().unwrap_or_default().to_owned();
                self.message = self.message.take().map(|error| format!("{name} was not added: {error} The first pick, {first}, is still active."));
            }
        }
    }

    /// Esc for the Dimension tool. Dropping the first pick or a shown Add as reference offer also
    /// clears the status message, which can only be about that pick or offer. An unrelated message
    /// stays when the offer is already hidden.
    pub(super) fn dimension_escape(&mut self) -> bool {
        let dimension = &self.views.active.board.dimension;
        let picked = dimension.first_name().is_some() || self.message.as_deref().is_some_and(|message| dimension.offered(message));
        let used = self.views.active.board.dimension.escape(self.message.as_deref());
        if picked {
            self.message = None;
        }
        used
    }

    /// Name a catalog reference with the designator of the footprint it names, for the status bar.
    fn dimension_feature(&self, reference: &serde_json::Value) -> String {
        let ids = reference["fp"].as_u64().map(|fp| format!("footprint-{fp}")).into_iter().collect();
        let part = self
            .views
            .active
            .board
            .target
            .and_then(|target| self.session.project()?.board_view(target))
            .and_then(|view| view.footprints_for_ids(&ids).next().map(|footprint| footprint.reference.into_owned()))
            .unwrap_or_default();
        crate::board_dimension::name(reference, &part)
    }

    /// Confirm the dimension `params` just added in the tool's status: driving or reference, both
    /// features, the kind and the value in the display unit.
    pub(super) fn dimension_added(&mut self, params: &serde_json::Value) {
        let rows = self.session.execute("pcb.relations", &serde_json::json!({})).unwrap_or_default();
        let refs = &params["relation"]["refs"];
        let Some(row) = rows["relations"].as_array().and_then(|rows| rows.iter().rev().find(|row| &row["refs"] == refs)) else { return };
        let measure = &row["measure"];
        let value = measure["signed_nm"].as_i64().or_else(|| measure["distance_nm"].as_f64().map(|nm| nm.round() as i64));
        let value = value.map(|nm| format!(" {}", pcbcraft_chrome::units::label(nm.abs(), self.preferences.units))).unwrap_or_default();
        let kind = match row["kind"].as_str().unwrap_or_default() {
            "point_edge" => "point-to-edge",
            "gap" => "edge-to-edge",
            kind => kind,
        };
        let (first, second) = (self.dimension_feature(&refs[0]), self.dimension_feature(&refs[1]));
        let status = row["status"].as_str().unwrap_or("reference");
        let text = format!("Added {status} dimension: {first} to {second}, {kind}{value}");
        self.views.active.board.dimension.confirm(self.session.revision(), text);
    }

    /// Arm Inspect › Measure (Ctrl+Shift+M) in the focused board view, dropping other tools.
    /// Drops clipboard and placement previews without editing the project or selection.
    pub(super) fn start_measure(&mut self) {
        if self.views.active.workspace != Workspace::Board || self.views.active.board.editing_footprint() {
            return;
        }
        self.views.active.cancel_gesture();
        self.views.active.board.measure.start();
    }

    /// Arm the route tool (KiCad: X) in the focused board view when its active layer is visible
    /// copper and no footprint transform is in progress. Drawing tools are dropped first.
    pub(super) fn start_route(&mut self) {
        if self.views.active.board.tracks.committing() {
            return;
        }
        if self.views.active.workspace != Workspace::Board || self.views.active.board.editing_footprint() || !self.can_route() {
            return;
        }
        self.loop_notice = None;
        self.views.active.board.drawing.cancel();
        self.views.active.board.zones.cancel();
        self.views.active.board.measure.cancel();
        self.views.active.board.dimension.cancel();
        if let (Some(source), Some(target), Some(layer)) =
            (self.views.active.input(&self.session), self.views.active.board.target, self.views.active.board.active_layer.clone())
            && let Some(view) = self.session.project().and_then(|p| p.board_view(target))
        {
            let connectivity = self.views.active.board.copper_connectivity(view, Some(source), true).ok();
            match self.views.active.board.tracks.resume_route(view, source, &layer, connectivity.as_deref()) {
                Ok(true) => return,
                Err(error) => {
                    self.message = Some(error);
                    return;
                }
                Ok(false) => {}
            }
        }
        self.views.active.board.tracks.start();
    }

    /// Circular placement additionally requires geometry without active teardrops.
    fn can_route_circular(&self) -> bool {
        self.can_route()
            && self.views.active.board.target.and_then(|t| self.session.project()?.board_view(t)).is_some_and(|b| b.require_no_teardrops().is_ok())
    }

    /// Arm circular-guide routing with the same owner checks and cancellation as Track.
    pub(super) fn start_circle_route(&mut self) {
        if self.views.active.board.tracks.committing() {
            return;
        }
        if self.views.active.workspace != Workspace::Board || self.views.active.board.editing_footprint() || !self.can_route_circular() {
            return;
        }
        self.views.active.board.drawing.cancel();
        self.views.active.board.zones.cancel();
        self.views.active.board.measure.cancel();
        self.views.active.board.dimension.cancel();
        self.views.active.board.tracks.follow_circle();
        if !self.views.active.board.tracks.radius.approaching() {
            self.views.active.board.router_settings_open = true;
            self.views.active.board.router_settings_collapsed = false;
        }
    }

    /// Start the optional explicit-radius arc construction tool.
    pub(super) fn start_radius_route(&mut self) {
        if self.views.active.board.tracks.committing() {
            return;
        }
        if self.views.active.workspace != Workspace::Board || self.views.active.board.editing_footprint() || !self.can_route_circular() {
            return;
        }
        let board = &mut self.views.active.board;
        board.drawing.cancel();
        board.zones.cancel();
        board.measure.cancel();
        board.dimension.cancel();
        board.tracks.cancel();
        board.tracks.tool = false;
        board.tracks.radius.active = true;
        board.tracks.radius.guided = false;
        board.router_settings_open = true;
        board.router_settings_collapsed = false;
    }

    /// Return the live outline-corner canvas preview for `id` only while `id` is the dialog's
    /// originating view and its current `control_input` still matches the dialog's captured source.
    fn outline_corners_preview<'a>(
        dialog: &'a Dialog,
        views: &crate::EditorViews,
        session: &pcbcraft_engine::Session,
        id: ViewId,
    ) -> Option<crate::board_outline_corners::CanvasPreview<'a>> {
        match dialog {
            Dialog::OutlineCorners(edit)
                if edit.source.view() == id && views.view(id).is_some_and(|view| view.control_input(session) == Some(edit.source)) =>
            {
                edit.canvas_preview()
            }
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn outline_corners_preview_for(&self, id: ViewId) -> Option<crate::board_outline_corners::CanvasPreview<'_>> {
        Self::outline_corners_preview(&self.dialog, &self.views, &self.session, id)
    }

    /// Paint any addressed board pane, with input granted only to its focused view; pan and zoom
    /// follow the pointer into either pane without focusing it. The renderer
    /// returns selection and transform intent; validation and dispatch follow after its borrow ends.
    /// All board panes use the shared grid display preference without changing their cameras.
    /// Rejected drawing creation restores its captured gesture so the user can correct it.
    /// An accepted zone creation renews its armed net choice for the next outline only.
    pub(super) fn board_pane(&mut self, ui: &mut Ui, id: ViewId) {
        let navigation_enabled = ui.is_enabled()
            && (crate::IN_BROWSER || ui.input(|input| input.focused))
            && !self.home
            && matches!(self.dialog, Dialog::None)
            && !self.project_action_pending();
        let enabled = navigation_enabled && self.views.active.id() == id;
        let owner_enabled = enabled;
        let enabled = enabled && !egui::Popup::is_any_open(ui.ctx());
        self.board_nudge(ui, id, enabled);
        if self.session.project().is_some_and(|project| project.board_target().is_none())
            && self.views.view(id).is_some_and(|view| !view.unavailable())
        {
            self.empty_board_pane(ui, id, enabled);
            return;
        }
        let highlighted = self.views.board_paint_highlight(id, &self.session);
        let counterparts = self.views.inspection_counterparts(id, &self.session);
        let highlighted_net = self.views.net_probe_for(id, &self.session).and_then(|probe| probe.board_membership);
        let navigation = self.group_pan_navigation();
        let label = if self.views.is_split() { format!("PCB canvas {}", id.0 + 1) } else { "PCB canvas".to_owned() };
        // A tool works on the current board, whichever command started it.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(view) = self.views.view_mut(id)
            && crate::board_clipboard::editing(&view.board)
        {
            view.board.compare.leave_earlier();
        }
        if self.board_move_ready(ui.ctx(), id, enabled)
            && let Some(widget) = self.views.view(id).map(|v| v.widget_id())
        {
            ui.push_id(widget, |ui| shell::canvas(ui, |ui| self.board_move_canvas(ui, id, &label)));
            return;
        }
        if self.board_clipboard_ready(ui.ctx(), id, enabled)
            && let Some(widget) = self.views.view(id).map(|v| v.widget_id())
        {
            ui.push_id(widget, |ui| shell::canvas(ui, |ui| self.board_clipboard_canvas(ui, id, &label)));
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.earlier_board_canvas(ui, id, navigation_enabled, &label) {
            return;
        }
        let outline_preview = Self::outline_corners_preview(&self.dialog, &self.views, &self.session, id);
        let Some(project) = self.session.project() else {
            return;
        };
        let Some(view) = self.views.view_mut(id) else {
            return;
        };
        let source = view.input(&self.session);
        let Some(project) = view.board.target.and_then(|target| project.board_view(target)) else {
            return;
        };
        let markers = view.board.drc.markers(view.board.target, &self.session);
        let overlays = crate::board_canvas::Overlays {
            drc: &markers,
            counterparts: &counterparts,
            #[cfg(not(target_arch = "wasm32"))]
            reference: view
                .board
                .reference_check
                .location(&self.session, project.target, Self::reference_check_selection(view, project))
                .filter(|location| !view.board.hidden_layers.contains(&location.layer.to_string())),
            test_points: match &self.dialog {
                Dialog::TestPoints(edit) if edit.view == id => Some(edit),
                _ => None,
            },
            fanout: match &self.dialog {
                Dialog::Fanout(edit) if source == Some(edit.source) && edit.current(&self.session) => Some(edit),
                _ => None,
            },
            straighten: match &self.dialog {
                // A proposal made from an earlier project snapshot is not drawn.
                Dialog::StraightenTracks(edit) if source.is_some_and(|source| edit.source == source) && edit.prepared_current(&self.session) => {
                    Some(edit)
                }
                _ => None,
            },
            #[cfg(not(target_arch = "wasm32"))]
            compare: view.board.compare.overlay(project.target),
            read_only: false,
        };
        let fixed = view.board.tracks.pair.fixed_count();
        let root = self.session.history_root_revision();
        let pick = ui
            .push_id(view.widget_id(), |ui| {
                shell::canvas(ui, |ui| {
                    if let Some(point) = super::pointer_on_canvas(ui, &view.camera) {
                        self.pointer_next = Some(point);
                    }
                    let rect = ui.available_rect_before_wrap();
                    let interaction = crate::board_canvas::show(
                        ui,
                        project,
                        &mut view.camera,
                        &mut view.board,
                        source,
                        &highlighted,
                        highlighted_net,
                        view.filters,
                        &self.board_appearance,
                        owner_enabled,
                        navigation_enabled,
                        &mut view.nav_toggle,
                        owner_enabled,
                        navigation,
                        self.preferences.routing,
                        self.preferences.grid_opacity(true),
                        self.preferences.board_grid_style,
                        &label,
                        &view.inspection,
                        overlays,
                        self.preferences.units,
                        &self.keymap,
                        Some(crate::library_editors::placed::Access::new(self.session.libraries(), &self.library_sources.registered)),
                        outline_preview.as_ref(),
                        self.preferences.hatch_unconfirmed_previews,
                    );
                    if let Some(input) = source {
                        view.board.voltage_drop.paint_islands(
                            &ui.painter_at(rect),
                            rect,
                            &view.camera,
                            project,
                            &view.board.hidden_layers,
                            root,
                            input.revision,
                        );
                    }
                    interaction
                })
            })
            .inner;
        let pair = &mut view.board.tracks.pair;
        if pair.fixed_count() > fixed && pair.notice.take().is_some_and(|notice| self.message.as_ref() == Some(&notice)) {
            self.message = None;
        }
        if let Some(target) = pick.connected
            && source.is_some_and(|source| self.views.active.accepts(source, &self.session))
        {
            self.message = self.select_connectivity(id, target).err();
            self.repaint_editors(ui.ctx());
        }
        if pick.toggle_auto_remove_loops && owner_enabled {
            self.preferences.routing.auto_remove_loops = !self.preferences.routing.auto_remove_loops;
            self.loop_notice = Some(if self.preferences.routing.auto_remove_loops {
                "Automatic loop removal enabled.".to_owned()
            } else {
                "Automatic loop removal disabled.".to_owned()
            });
            self.repaint_editors(ui.ctx());
        }
        if pick.toggle_remove_loops_with_vias && owner_enabled {
            self.preferences.routing.remove_loops_with_vias = !self.preferences.routing.remove_loops_with_vias;
            self.repaint_editors(ui.ctx());
        }
        if let Some(net) = pick.net_probe
            && source.is_some_and(|source| self.views.active.accepts(source, &self.session))
        {
            self.message =
                self.views.set_net_probe(id, &self.session, net.map(crate::net_highlight::Source::Board), self.preferences.selection_follow).err();
            self.repaint_editors(ui.ctx());
        }
        // A successful canvas action clears a stale message, as the inspector does.
        if pick.clears_message.is_some_and(|source| self.views.active.accepts(source, &self.session)) {
            self.message = None;
        }
        // A click accepted into an unfinished route clears only the tool's own earlier refusal.
        if let Some((source, notice)) = &pick.clears_notice
            && self.views.active.accepts(*source, &self.session)
            && self.message.as_ref() == Some(notice)
        {
            self.message = None;
        }
        if (pick.fanout.is_some()
            || pick.properties.is_some()
            || pick.library_footprint.is_some()
            || pick.inspection.is_some()
            || pick.clipboard.is_some()
            || pick.error.is_some()
            || pick.items.is_some()
            || pick.selection.is_some()
            || pick.edit.is_some()
            || pick.reference_edit.is_some()
            || pick.reference_pick.is_some()
            || pick.zone_edit.is_some()
            || pick.drawing_edit.is_some()
            || pick.outline_corners.is_some()
            || pick.track_edit.is_some()
            || pick.dimension.is_some()
            || pick.placement.is_some())
            && (enabled
                || owner_enabled
                    && (pick.fanout.is_some()
                        || pick.properties.is_some()
                        || pick.library_footprint.is_some()
                        || pick.clipboard.is_some()
                        || pick.track_edit.is_some()
                        || pick.error.is_some()
                        || pick.vertex_menu_edit))
            && source.is_some_and(|source| self.views.active.accepts(source, &self.session))
        {
            if let Some((source, error)) = pick.error
                && self.views.active.accepts(source, &self.session)
            {
                self.message = Some(error);
            }
            if let Some(request) = pick.outline_corners {
                self.begin_outline_corners(request);
                self.repaint_editors(ui.ctx());
            }
            if let Some(params) = pick.fanout {
                self.begin_fanout(params);
                self.repaint_editors(ui.ctx());
            }
            if let Some(target) = pick.properties {
                self.open_board_properties(target);
                self.repaint_editors(ui.ctx());
            }
            if let Some(footprint) = pick.library_footprint {
                let placed = crate::library_editors::placed::Placed::Footprint(footprint);
                self.message = self.request_placed_library_item(ui.ctx(), id, placed).err();
            }
            if let Some((pad, modifiers)) = pick.inspection {
                self.inspect_pad(pad, modifiers);
            }
            if let Some(action) = pick.clipboard {
                self.board_clipboard_action(ui.ctx(), action);
            }
            let previous_inspection =
                (pick.extend_inspection && (pick.items.is_some() || pick.selection.is_some())).then(|| self.views.active.inspection.clone());
            if let Some(items) = pick.items {
                self.select_board_items(items);
            }
            if let Some(selection) = pick.selection {
                self.views.select_board(selection, &self.session, self.preferences.selection_follow);
            }
            if let Some(inspection) = previous_inspection {
                self.views.active.inspection = inspection;
            }
            if let Some(footprint) = pick.reference_pick {
                self.views.select_board_reference(footprint, &self.session, self.preferences.selection_follow);
            }
            if let Some(mut edit) = pick.zone_edit
                && self.views.active.accepts(edit.source, &self.session)
                && let Some(target) = self.views.active.board.target
            {
                edit.params["board"] = serde_json::json!(target.board);
                self.run(edit.id, &edit.params);
                if self.message.is_some() {
                    edit.restore_rejected(&mut self.views.active.board.zones);
                } else if edit.id == pcbcraft_engine::board::zones::ADD_ZONE {
                    // Only this tool's accepted creation renews its chosen net; unrelated edits
                    // leave the captured authority stale and cancel before another point starts.
                    self.views.active.board.zones.zone_source = self.views.active.input(&self.session);
                } else if self.views.active.board.zones.reshape().is_some() {
                    self.views.active.board.zones.cancel();
                }
            }
            if let Some(mut edit) = pick.drawing_edit
                && self.views.active.accepts(edit.source, &self.session)
                && let Some(target) = self.views.active.board.target
            {
                edit.params["board"] = serde_json::json!(target.board);
                // Select a new outline line, or a circle or arc on any layer, so its dimension
                // is immediately available.
                let primitive = edit.id == pcbcraft_engine::ADD_DRAWING
                    && edit.params["points"].as_array().is_some_and(|p| p.len() == 2)
                    && (edit.params["arcs"].is_array()
                        || self
                            .session
                            .project()
                            .and_then(|p| p.board_view(target))
                            .is_some_and(|b| crate::board_drawing::outline_active(b, edit.params["layer"].as_str())));
                let existing = primitive.then(|| {
                    self.session
                        .project()
                        .and_then(|p| p.board_view(target))
                        .into_iter()
                        .flat_map(|b| b.drawings())
                        .map(|d| d.id)
                        .collect::<std::collections::BTreeSet<_>>()
                });
                self.run(edit.id, &edit.params);
                if self.message.is_some() {
                    edit.restore_rejected(&mut self.views.active.board.drawing);
                } else if let Some(ids) = existing
                    && let Some(board) = self.session.project().and_then(|p| p.board_view(target))
                    && let Some(new) = board.drawings().into_iter().find(|d| !ids.contains(&d.id) && d.points.len() == 2)
                {
                    self.views.active.board.drawing.cancel();
                    self.views.active.board.drawing.select(Some(new.id.to_string()));
                }
            }
            if let Some(mut edit) = pick.track_edit
                && self.views.active.accepts(edit.source, &self.session)
                && let Some(target) = self.views.active.board.target
            {
                edit.params["board"] = serde_json::json!(target.board);
                // Copper edits, including a contact-preserving `pcb.move_items`, are validated on
                // the copper worker and published only if their source is still current. The arc
                // commands and the rigid mixed move or delete used on arc boards run directly.
                if pcbcraft_engine::board::track::preparation::can_prepare_copper_edit(edit.id, &edit.params) {
                    self.prepare_canvas_copper(edit);
                } else {
                    self.run(edit.id, &edit.params);
                }
            }
            if let Some(click) = pick.dimension
                && self.views.active.accepts(click.source, &self.session)
            {
                self.dimension_click(click);
            }
            if let Some(placement) = pick.placement
                && self.views.active.accepts(placement.source, &self.session)
                && let Some(target) = self.views.active.board.target
            {
                self.run(
                    pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINTS,
                    &serde_json::json!({
                        "board": target.board, "components": placement.components,
                        "x_nm": placement.position.x_nm, "y_nm": placement.position.y_nm,
                        "rotation": placement.rotation, "expected_revision": placement.source.revision,
                    }),
                );
            }
            if let Some(draft) = pick.edit
                && self.views.active.accepts(draft.source, &self.session)
                && let Some(target) = self.views.active.board.target
            {
                self.run(
                    pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
                    &serde_json::json!({
                        "board": target.board, "footprint": draft.footprint,
                        "x_nm": draft.position.x_nm, "y_nm": draft.position.y_nm,
                        "rotation": draft.rotation, "side": if draft.bottom { "back" } else { "front" },
                        "expected_revision": draft.source.revision,
                    }),
                );
            }
            if let Some(draft) = pick.reference_edit
                && self.views.active.accepts(draft.source, &self.session)
                && let Some(target) = self.views.active.board.target
            {
                self.run(
                    pcbcraft_engine::SET_FOOTPRINT_REFERENCE_TEXT,
                    &serde_json::json!({"board":target.board,"footprint":draft.footprint,"appearance":draft.appearance,"offset":draft.offset,"expected_revision":draft.source.revision}),
                );
            }
            self.repaint_editors(ui.ctx());
        }
    }

    /// Explain the board workflow without creating a physical owner. The schematic shortcut
    /// queues ordinary pane navigation; Create board opens a disposable setup draft. Applying
    /// that draft creates the board atomically, while Cancel leaves the project untouched.
    /// Inactive panes cannot dispatch either action.
    fn empty_board_pane(&mut self, ui: &mut Ui, id: ViewId, enabled: bool) {
        let Some(widget_id) = self.views.view(id).map(|view| view.widget_id()) else { return };
        let action = ui
            .push_id(widget_id, |ui| {
                shell::canvas(ui, |ui| {
                    pcbcraft_chrome::empty_state::show(
                        ui,
                        "Start your PCB layout",
                        "This project doesn’t have a board yet. Create one to open Board setup, then add footprints and route your circuit.",
                        ["Create board", "Open schematic"],
                        &[
                            "Set up layers and design rules in Board setup",
                            "Use Update PCB to review and add schematic footprints",
                            "Draw the board outline and route connections",
                        ],
                        enabled,
                    )
                })
            })
            .inner;
        if action == pcbcraft_chrome::empty_state::Action::Secondary && enabled {
            self.queue_view_action(
                ui.ctx(),
                id,
                crate::editor_windows::ViewAction::Workspace { workspace: Workspace::Schematic, placement: Placement::Here },
            );
        }
        if action == pcbcraft_chrome::empty_state::Action::Primary && enabled && self.session.available("pcb.create_board") {
            self.begin_board_setup(id);
            self.repaint_editors(ui.ctx());
        }
    }
}

#[cfg(test)]
mod pour_button_tests {
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };

    /// The real Board controls address the focused view; an unavailable target cannot inherit
    /// the default board's pours. Render the ribbon directly so frame binding cannot repair it.
    #[test]
    fn pour_actions_follow_the_focused_board_target() {
        let mut fixture = crate::tests::fill_harness();
        let app = std::mem::take(fixture.state_mut());
        let mut h = Harness::builder()
            .with_context_setup(pcbcraft_chrome::install)
            .with_size(egui::vec2(1200., 700.))
            .build_ui_state(|ui, app: &mut crate::PcbApp| app.board_layout_actions(ui), app);
        h.run();
        assert!(!h.get_by_label("Fill zone outlines with copper").accesskit_node().is_disabled());
        assert!(!h.get_by_label("Remove poured copper and keep zone outlines").accesskit_node().is_disabled());
        h.state_mut().views.active.board.target = None;
        h.run();
        assert!(h.get_by_label("Fill zone outlines with copper").accesskit_node().is_disabled());
        assert!(h.get_by_label("Remove poured copper and keep zone outlines").accesskit_node().is_disabled());
    }
}
