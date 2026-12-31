//! Per-pane presentation over one definition session; host placement never owns authored data.
use super::*;
use crate::ViewId;
use pcbcraft_chrome::workspace::Placement;

impl Editors {
    /// Read the camera belonging to this definition view, including presentations parked while
    /// another pane of the same document renders. The backdrop must not borrow another view's grid.
    pub(crate) fn view_camera(&self, definition: u64, view: ViewId) -> Option<&crate::canvas_camera::Camera> {
        let doc = self.documents.get(&definition)?;
        if doc.bound_view == Some(view) { Some(&doc.camera) } else { doc.presentations.get(&view).map(|presentation| &presentation.camera) }
    }

    /// Read the floating cards last painted over this definition view (excluding its nav bar).
    pub(crate) fn view_covered_cards(&self, definition: u64, view: ViewId) -> &[egui::Rect] {
        let Some(doc) = self.documents.get(&definition) else { return &[] };
        if doc.bound_view == Some(view) {
            &doc.covered_cards
        } else {
            doc.presentations.get(&view).map_or(&[], |presentation| presentation.covered_cards.as_slice())
        }
    }
}

#[derive(Debug)]
pub(super) struct Presentation {
    selected: Option<u64>,
    selection: std::collections::BTreeSet<u64>,
    prototype: Option<pcbcraft_engine::authoring::Primitive>,
    drawing_purpose: pcbcraft_engine::board::definition::GraphicPurpose,
    drawing_stroke_nm: i64,
    drawing_fill: pcbcraft_engine::library_graphics::Fill,
    array_requested: bool,
    courtyard_requested: bool,
    land_pattern_requested: bool,
    details_requested: bool,
    show_courtyard: bool,
    selected_vertex: Option<usize>,
    draft: Option<form::Draft>,
    camera: crate::canvas_camera::Camera,
    collapsed: [bool; 2],
    tool: canvas::Tool,
    ribbon_tab: usize,
    error: Option<String>,
    covered_cards: Vec<egui::Rect>,
}
impl Presentation {
    /// Duplicate navigation and panel choices while leaving selection and field/gesture drafts independent.
    fn fresh(doc: &mut Document) -> Self {
        Self {
            selected: None,
            selection: Default::default(),
            prototype: doc.prototype.clone(),
            drawing_purpose: doc.drawing_purpose,
            drawing_stroke_nm: doc.drawing_stroke_nm,
            drawing_fill: doc.drawing_fill,
            array_requested: false,
            courtyard_requested: false,
            land_pattern_requested: false,
            details_requested: false,
            show_courtyard: doc.show_courtyard,
            selected_vertex: None,
            draft: None,
            camera: doc.camera.fork_navigation(),
            collapsed: doc.collapsed,
            tool: canvas::Tool::Select,
            ribbon_tab: doc.ribbon_tab,
            error: None,
            covered_cards: Vec::new(),
        }
    }
    /// Start a copied pane from this pane's retained navigation and panel choices, as
    /// [`Self::fresh`] does from the bound pane. Pending zoom, Fit and centering are cancelled on
    /// this pane's camera, as on the bound pane, while its displayed transform, selection and
    /// unapplied fields stay as they are.
    fn copied(&mut self) -> Self {
        Self {
            selected: None,
            selection: Default::default(),
            prototype: self.prototype.clone(),
            drawing_purpose: self.drawing_purpose,
            drawing_stroke_nm: self.drawing_stroke_nm,
            drawing_fill: self.drawing_fill,
            array_requested: false,
            courtyard_requested: false,
            land_pattern_requested: false,
            details_requested: false,
            show_courtyard: self.show_courtyard,
            selected_vertex: None,
            draft: None,
            camera: self.camera.fork_navigation(),
            collapsed: self.collapsed,
            tool: canvas::Tool::Select,
            ribbon_tab: self.ribbon_tab,
            error: None,
            covered_cards: Vec::new(),
        }
    }
    /// Only presentation exchanges render slots; the definition's session/history never moves.
    fn swap(&mut self, doc: &mut Document) {
        std::mem::swap(&mut self.selected, &mut doc.selected);
        std::mem::swap(&mut self.selection, &mut doc.selection);
        std::mem::swap(&mut self.prototype, &mut doc.prototype);
        std::mem::swap(&mut self.drawing_purpose, &mut doc.drawing_purpose);
        std::mem::swap(&mut self.drawing_stroke_nm, &mut doc.drawing_stroke_nm);
        std::mem::swap(&mut self.drawing_fill, &mut doc.drawing_fill);
        std::mem::swap(&mut self.array_requested, &mut doc.array_requested);
        std::mem::swap(&mut self.courtyard_requested, &mut doc.courtyard_requested);
        std::mem::swap(&mut self.land_pattern_requested, &mut doc.land_pattern_requested);
        std::mem::swap(&mut self.details_requested, &mut doc.details_requested);
        std::mem::swap(&mut self.show_courtyard, &mut doc.show_courtyard);
        std::mem::swap(&mut self.selected_vertex, &mut doc.selected_vertex);
        std::mem::swap(&mut self.draft, &mut doc.draft);
        std::mem::swap(&mut self.camera, &mut doc.camera);
        std::mem::swap(&mut self.collapsed, &mut doc.collapsed);
        std::mem::swap(&mut self.tool, &mut doc.tool);
        std::mem::swap(&mut self.ribbon_tab, &mut doc.ribbon_tab);
        std::mem::swap(&mut self.error, &mut doc.error);
        std::mem::swap(&mut self.covered_cards, &mut doc.covered_cards);
    }
    /// Retained field input participates in document close and save protection.
    fn pending(&self) -> bool {
        self.draft.as_ref().is_some_and(form::Draft::dirty)
    }
    /// History can remove only part of a group. Keep surviving IDs without selecting inserts
    /// from another pane. Navigation, panels and unapplied fields stay with this presentation.
    fn reconcile_selection(&mut self, next: &Item, replaced: bool) {
        if replaced {
            self.selection.clear();
        } else {
            let count = self.selection.len();
            self.selection.retain(|id| next.objects.contains_key(id));
            if self.selection.len() == count && self.selected.is_none_or(|id| next.objects.contains_key(&id)) {
                return;
            }
        }
        self.selected = if self.selection.len() == 1 { self.selection.first().copied() } else { None };
        self.selected_vertex = None;
        if !self.pending() {
            self.draft = None;
        }
        self.tool = canvas::Tool::Select;
    }
}
impl Document {
    /// Bind a live pane's retained presentation. New simultaneous views copy navigation only;
    /// a reopened document with no surviving pane resumes its last fields and selection.
    fn bind_view(&mut self, view: ViewId, simultaneous: bool) {
        if self.bound_view == Some(view) {
            return;
        }
        let state = self.presentations.remove(&view).or_else(|| (self.bound_view.is_some() && simultaneous).then(|| Presentation::fresh(self)));
        if let Some(mut state) = state {
            state.swap(self);
            if let Some(old) = self.bound_view {
                self.presentations.insert(old, state);
            }
        }
        self.bound_view = Some(view);
    }
    /// Hidden or closed panes retain unapplied fields until a deliberate document close/discard.
    pub(crate) fn pending_any(&self) -> bool {
        self.pending() || self.presentations.values().any(Presentation::pending)
    }
    /// The bound pane is handled by `execute`; include parked and hidden panes here.
    pub(super) fn reconcile_retained_selections(&mut self, next: &Item, replaced: bool) {
        for presentation in self.presentations.values_mut() {
            presentation.reconcile_selection(next, replaced);
        }
    }
}
impl PcbApp {
    /// Review includes unconfirmed publications even in otherwise clean part documents.
    /// It selects a live pane with pending fields, or recovers a closed pane's retained
    /// fields into the current host. It never silently discards a second view's draft.
    pub(crate) fn review_library_edits(&mut self, ctx: &Context, requested: Option<u64>) {
        let part = requested.filter(|id| self.library_editors.parts.contains_key(id)).or_else(|| {
            requested.is_none().then(|| self.library_editors.parts.keys().find(|id| self.library_editors.document_unsaved(**id)).copied()).flatten()
        });
        if let Some(id) = part {
            self.message = self.place_part_document(ctx, id).err();
            return;
        }
        let id = requested.or_else(|| self.library_editors.documents.keys().find(|id| self.library_editors.document_unsaved(**id)).copied());
        let Some(id) = id else {
            // An uncertain 3D model import has no document to show; verify it instead.
            #[cfg(not(target_arch = "wasm32"))]
            if self.library_editors.publisher.unconfirmed() == Some(0) {
                self.message = self.verify_model_import(ctx).err();
            }
            return;
        };
        let pending =
            self.library_editors.documents.get(&id).and_then(|doc| {
                if doc.pending() { doc.bound_view } else { doc.presentations.iter().find(|(_, v)| v.pending()).map(|(view, _)| *view) }
            });
        if let Some(view) = pending
            && self.views.view(view).is_some_and(|view| view.definition == Some(id))
            // A pane parked by a collapsed split has no owner; reopen it below instead.
            && self.views.owner(view).is_some()
        {
            self.focus_definition_view(ctx, view);
        } else {
            self.message = self.place_library_document(ctx, id, Placement::Here).err();
            if let Some(doc) = self.library_editors.documents.get_mut(&id)
                && !doc.pending()
                && let Some(old) = doc.presentations.iter().find(|(_, state)| state.pending()).map(|(view, _)| *view)
                && let Some(mut state) = doc.presentations.remove(&old)
            {
                state.swap(doc);
            }
        }
    }
    /// Fit the bound presentation through the same camera request as the ribbon.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn fit_library_document(&mut self, id: u64) {
        if let Some(doc) = self.library_editors.documents.get_mut(&id) {
            doc.camera.request_fit();
        }
    }
    /// Inspection reports the addressed pane, not the last sibling rendered in another host.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn inspect_library_view(&self, view: ViewId) -> Option<Value> {
        let id = self.views.view(view)?.definition?;
        let doc = self.library_editors.documents.get(&id)?;
        macro_rules! state {($state:expr,$pending:expr)=>{json!({"document":id,"selected":$state.selected,"selection":$state.selection,"pending_fields":$pending,
            "ribbon_tab":(["draw","library","view"][$state.ribbon_tab]),"browser":!$state.collapsed[0],"properties":!$state.collapsed[1],
            "zoom_percent":($state.camera.zoom()*100.0).round(),"center":$state.camera.center(),"grid_spacing_nm":$state.camera.snap_nm()})};}
        if doc.bound_view == Some(view) { Some(state!(doc, doc.pending())) } else { doc.presentations.get(&view).map(|v| state!(v, v.pending())) }
    }
    /// Native titles and pane headers resolve the actual document instead of its parked project target.
    pub(crate) fn view_title(&self, view: ViewId) -> String {
        if self.views.view(view).is_some_and(crate::editor_view::EditorView::is_simulation) {
            return "Simulation".into();
        }
        if self.views.view(view).is_some_and(|view| view.render.is_some()) {
            return "3D render".into();
        }
        if self.views.view(view).is_some_and(|view| view.manufacturing.is_some()) {
            return "Manufacturing".into();
        }
        if self.views.view(view).is_some_and(|view| view.library.is_some()) {
            return "Parts Library".into();
        }
        self.views
            .view(view)
            .and_then(|view| view.definition)
            .and_then(|id| self.library_editors.documents.get(&id))
            .map(|doc| {
                format!(
                    "{} › {}",
                    if doc.session.snapshot().kind == Kind::Symbol { "Symbol Editor" } else { "Footprint Editor" },
                    doc.session.snapshot().name
                )
            })
            .or_else(|| self.views.view(view).and_then(|view| view.sheet_path(&self.session)))
            .unwrap_or_default()
    }
    /// An unfocused host cancels only its own definition previews; repainting it must not
    /// cancel a two-click tool being used in another native window.
    pub(crate) fn cancel_library_host_gestures(&mut self) {
        let views = &self.views;
        let host = views.host;
        for doc in self.library_editors.documents.values_mut() {
            if doc.bound_view.is_some_and(|view| views.owner(view) == Some(host)) {
                doc.tool = canvas::Tool::Select;
            }
            for (view, state) in &mut doc.presentations {
                if views.owner(*view) == Some(host) {
                    state.tool = canvas::Tool::Select;
                }
            }
        }
    }
    /// Check the presentation of each live pane, not closed panes retained for property fields.
    pub(crate) fn has_library_gesture(&self) -> bool {
        self.views.hosts.values().flat_map(|host| host.layout.visible_views()).any(|view| {
            let Some(doc) = self.views.view(view).and_then(|v| self.library_editors.documents.get(&v.definition?)) else { return false };
            if doc.bound_view == Some(view) {
                doc.tool.has_pending_input()
            } else {
                doc.presentations.get(&view).is_some_and(|state| state.tool.has_pending_input())
            }
        })
    }
    /// Drop pointer previews across focus/layout transitions without discarding property fields.
    pub(crate) fn cancel_library_gestures(&mut self) {
        for doc in self.library_editors.documents.values_mut() {
            doc.tool = canvas::Tool::Select;
            for state in doc.presentations.values_mut() {
                state.tool = canvas::Tool::Select;
            }
        }
    }
    /// Refuse unavailable authoring before a picker can start an import or reserve
    /// a document slot. Otherwise remember the source pane for asynchronous adoption.
    pub(crate) fn open_library_picker(&mut self, ctx: &Context) -> Result<(), String> {
        self.require_workspace("symbol_editor")?;
        self.library_editors.open_picker(ctx)?;
        self.library_editors.open_target = Some(self.views.active.id());
        Ok(())
    }
    /// A completed import opens in its initiating pane, or the surviving main host if that
    /// pane was closed. It never replaces another definition's session or unsaved fields.
    /// A failed open becomes the shell message, so it shows in any workspace, including the
    /// schematic or board from which Libraries > Open was started. The next save, export,
    /// open or publication result clears that message again, so the newer library notice is not hidden by it.
    pub(crate) fn adopt_opened_library(&mut self, ctx: &Context) {
        if let Some(error) = self.library_editors.take_failed_open() {
            self.library_editors.shown_open_error = Some(error.clone());
            self.message = Some(error);
        } else if self.library_editors.take_notice_written()
            && self.library_editors.shown_open_error.take().is_some_and(|shown| self.message.as_ref() == Some(&shown))
        {
            self.message = None;
        }
        if let Some(id) = self.library_editors.pending_document.take() {
            if let Some(view) = self.library_editors.open_target.take()
                && let Some(host) = self.views.owner(view)
            {
                self.bind_editor_host(host);
                self.activate_editor(ctx, view);
            }
            self.message = self.place_library_document(ctx, id, Placement::Here).err();
            self.bind_editor_host(self.views.main);
        }
    }
    /// Resume the last document in this pane rather than opening an overlay on the main host.
    pub(crate) fn resume_library_workspace(&mut self, ctx: &Context) {
        self.library_editors.resume();
        if let Some(id) = self.library_editors.active {
            self.message = self.place_library_document(ctx, id, Placement::Here).err();
        } else if let Some(id) = self.library_editors.parts.keys().next_back().copied() {
            self.message = self.place_part_document(ctx, id).err();
        }
    }
    /// Resolve a definition's kind without borrowing its presentation or assigning focus.
    pub(crate) fn library_kind(&self, id: u64) -> Option<Kind> {
        self.library_editors.documents.get(&id).map(|doc| doc.session.snapshot().kind)
    }

    /// Resolve a pane by stable runtime identity and bind its document-local presentation.
    /// Project views and unavailable/closed IDs never acquire a definition's edit authority.
    pub(crate) fn bind_library_view(&mut self, view: ViewId) -> Option<u64> {
        let id = self.views.view(view)?.definition?;
        let simultaneous = self
            .views
            .hosts
            .values()
            .flat_map(|host| host.layout.views())
            .any(|other| other != view && self.views.view(other).is_some_and(|v| v.definition == Some(id)));
        self.library_editors.documents.get_mut(&id)?.bind_view(view, simultaneous);
        Some(id)
    }

    /// Start each copied definition pane from its own source pane, so a window opened like
    /// another does not put every definition pane on whichever pane is bound when it first
    /// renders. A copy of the bound pane takes the bound camera, as any new view of the document
    /// does; a copy of another pane takes that pane's retained navigation and panel choices, and
    /// that pane's pending zoom, Fit or centering is cancelled as it is on the bound pane.
    /// Selection and unapplied fields are not copied, and no source pane's presentation moves.
    pub(crate) fn seed_copied_library_views(&mut self, copies: &[(ViewId, ViewId)]) {
        for (copy, source) in copies {
            let Some(definition) = self.views.view(*source).and_then(|view| view.definition) else { continue };
            let Some(doc) = self.library_editors.documents.get_mut(&definition) else { continue };
            let presentation = match doc.bound_view {
                Some(bound) if bound == *source => Some(Presentation::fresh(doc)),
                _ => doc.presentations.get_mut(source).map(Presentation::copied),
            };
            if let Some(presentation) = presentation {
                doc.presentations.insert(*copy, presentation);
            }
        }
    }
    /// Commit a dialog edit to its originating pane and retire status messages on a revision change.
    pub(super) fn apply_library_pane_edit(&mut self, view: ViewId, document: u64, revision: u64, action: Action) -> Result<(), String> {
        if self.bind_library_view(view) != Some(document) {
            return Err("The source definition pane is no longer open.".into());
        }
        self.library_editors.edit(document, revision, action)?;
        if self.library_editors.documents.get(&document).is_some_and(|doc| doc.session.revision() != revision) {
            self.message = None;
            self.library_editors.notice = None;
        }
        Ok(())
    }

    /// Keep the bound host's focused presentation current without changing its document or selection.
    pub(crate) fn sync_library_focus(&mut self) {
        let id = if self.home && self.views.host == self.views.main { None } else { self.bind_library_view(self.views.active.id()) };
        self.library_editors.active = id;
    }
    /// Bring an existing definition pane to the front in whichever window shows it.
    pub(super) fn focus_definition_view(&mut self, ctx: &Context, view: ViewId) {
        let Some(host) = self.views.owner(view) else { return };
        self.home = false;
        if host == self.views.host {
            self.activate_editor(ctx, view);
        } else if let Some(layout) = self.views.hosts.get_mut(&host) {
            layout.focused = view;
            layout.layout.activate(view);
        }
        self.bind_library_view(view);
        ctx.send_viewport_cmd_to(crate::editor_windows::viewport(host), egui::ViewportCommand::Focus);
    }
    /// Place an existing definition through the same pane/window layout as project editors.
    /// The old project target stays parked in that pane, and neither placement nor closing a
    /// view changes the definition session, save worker or project history.
    pub(crate) fn place_library_document(&mut self, ctx: &Context, document: u64, placement: Placement) -> Result<(), String> {
        self.require_workspace("symbol_editor")?;
        if !self.library_editors.documents.contains_key(&document) {
            return Err("Unknown library document ID.".into());
        }
        if placement == Placement::Window && IN_BROWSER {
            return Err("Native windows are unavailable in the browser.".into());
        }
        let source = self.views.active.id();
        let (view, host) = match placement {
            Placement::Here => (source, self.views.host),
            Placement::Beside => (self.views.open_beside(source).ok_or("Could not create a library pane.")?, self.views.host),
            Placement::Window => {
                let host = self.views.open_window(source).ok_or("Could not create a library window.")?;
                let view = self.views.hosts.get(&host).ok_or("Library window is unavailable.")?.focused;
                (view, host)
            }
        };
        if let Some(target) = self.views.view_mut(view) {
            target.release_input();
            target.definition = Some(document);
            target.library = None;
            target.manufacturing = None;
            target.render = None;
        }
        self.home = false;
        if host == self.views.host {
            self.activate_editor(ctx, view);
        }
        self.bind_library_view(view);
        self.library_editors.focus(Some(document))?;
        self.sync_library_focus();
        self.library_editors.pending_document = None;
        ctx.send_viewport_cmd_to(crate::editor_windows::viewport(host), egui::ViewportCommand::Focus);
        self.repaint_editors(ctx);
        Ok(())
    }
    /// Render any definition pane in its scoped rectangle, including mixed project/library splits.
    /// A pane pass that changes its document's revision clears the shell message and library
    /// notice, so an older error does not stay next to the edited drawing. The navigation bar
    /// keeps clear of `covered`, what the window floats over the pane.
    pub(crate) fn library_pane(&mut self, ui: &mut Ui, view: ViewId, covered: &[egui::Rect]) {
        let Some(id) = self.bind_library_view(view) else { return };
        // Mixed hosts can be framed by a project or Library workspace rather than
        // library_frame, so enforce the source mutation boundary here as well.
        if self.library_sources.mutating() || self.library_sources.installing() {
            ui.disable();
        }
        if self.views.active.id() == view && matches!(self.dialog, Dialog::None) && !egui::Popup::is_any_open(ui.ctx()) {
            self.take_panel_escape(ui.ctx());
        }
        // No item gap below the "Used by" row: nothing paints that strip, so it would show black.
        let spacing = std::mem::take(&mut ui.spacing_mut().item_spacing.y);
        self.part_drawing_actions(ui, id);
        ui.spacing_mut().item_spacing.y = spacing;
        let properties_modal = matches!(self.dialog, Dialog::LibraryProperties(document, source) if document == id && source == view);
        let (name, blocked) = (self.canvas_name(view, "Library canvas"), self.navigation_blocked());
        let Some(doc) = self.library_editors.documents.get_mut(&id) else { return };
        doc.reference_images.sync(ui.ctx(), &doc.session.snapshot(), self.session.project(), self.session.libraries());
        doc.host_cards = covered.to_vec();
        let active = self.views.active.id() == view;
        let Some(editor_view) = self.views.view_mut(view) else { return };
        let panel = &mut editor_view.panels[crate::workspace_panels::PROPERTIES];
        let nav_toggle = &mut editor_view.nav_toggle;
        let grid = self.preferences.definition_grid();
        let revision = doc.session.revision();
        let keymap = &self.keymap;
        let hatch = self.preferences.hatch_unconfirmed_previews;
        let expanded = ui
            .push_id(("library_document", view, id), |ui| {
                doc.show(ui, self.preferences.navigation, grid, active, properties_modal, panel, nav_toggle, keymap, hatch)
            })
            .inner;
        // The bar the canvas measured this frame moves this pane's presentation of the drawing.
        let bar = doc.navigation_bar.take();
        if let Some(bar) = &bar
            && let Some(command) = crate::editor_workspace::pane_navigation(ui, blocked, view, bar, &name, false, false)
        {
            doc.camera.navigate_bar(command);
            ui.ctx().request_repaint();
        }
        // A canvas or property edit that succeeded in this pane is the user's next action, so it
        // replaces older messages, as menu choices and shortcuts do; a refused edit sets its own.
        let edited = doc.session.revision() != revision;
        let array = std::mem::take(&mut doc.array_requested).then(|| editing::ArrayDraft::new(id, view, doc));
        let courtyard_dialog = std::mem::take(&mut doc.courtyard_requested).then(|| courtyard::CourtyardDraft::new(id, view, doc));
        let land_pattern_dialog = std::mem::take(&mut doc.land_pattern_requested).then(|| land_pattern::Draft::new(id, doc));
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(import) = doc.model_requested.take() {
            self.message = self.begin_footprint_model(ui.ctx(), id, import).err();
        }
        if let Some(array) = array {
            self.dialog = Dialog::LibraryArray(Box::new(array));
        } else if let Some(draft) = courtyard_dialog {
            self.dialog = Dialog::LibraryCourtyard(Box::new(draft));
        } else if let Some(draft) = land_pattern_dialog {
            self.dialog = Dialog::LibraryLandPattern(Box::new(draft));
        }
        if edited {
            self.message = None;
            self.library_editors.notice = None;
        }
        if expanded {
            self.dialog = Dialog::LibraryProperties(id, view);
            ui.ctx().send_viewport_cmd_to(crate::editor_windows::viewport(self.views.main), egui::ViewportCommand::Focus);
        }
        if let Some(bar) = bar {
            self.note_navigation_bar(bar.rect);
        }
    }
    /// A closed definition removes only its runtime bindings. Hidden draft state remains with
    /// every still-open definition, including after its last pane/window was closed.
    pub(crate) fn sync_library_bindings(&mut self) {
        for view in self.views.all_mut() {
            if view.definition.is_some_and(|id| !self.library_editors.documents.contains_key(&id)) {
                view.definition = None;
                view.release_input();
                view.sync(&self.session);
            }
        }
        let panes: Vec<_> = self.views.hosts.values().flat_map(|host| host.layout.views()).collect();
        for view in panes {
            self.bind_library_view(view);
        }
        for doc in self.library_editors.documents.values_mut() {
            doc.presentations.retain(|view, state| self.views.view(*view).is_some() || state.pending());
        }
        self.sync_library_focus();
    }
}
