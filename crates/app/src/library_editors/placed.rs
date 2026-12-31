//! **Edit library symbol** and **Edit library footprint** open the library item a placed part
//! pins, beside the schematic or PCB (#1310). The project itself never changes here: publishing
//! adds a library revision, and placed parts follow only through **Libraries → Updates**.
use super::*;
use crate::ViewId;
use crate::native_sources::Registration;
use pcbcraft_chrome::workspace::Placement;
use pcbcraft_engine::library::sources::{self, Catalog, Key};

/// What Updates takes into a placed symbol. Both texts below appear for every placed symbol, so this
/// also covers one that belongs to a generic part, whose redrawn symbol Updates refuses.
const SYMBOL_UPDATES: &str = "Updates accepts only a new drawing, name or default value. Pins must keep their connection points and names. \
     It refuses any other change, and redrawn symbols of generic parts.";

/// What publishing does to placed parts of `kind`. It follows the notice that the library item
/// opened, and is the hover text of the Properties actions that open it. Updates can replace a
/// placed footprint with a reviewed pad map; [`SYMBOL_UPDATES`] gives the limits for symbols.
pub(crate) fn publish_hint(kind: sources::Kind) -> String {
    if kind == sources::Kind::Symbol {
        format!("Publishing adds a library revision. Placed symbols keep theirs until you review Libraries → Updates. {SYMBOL_UPDATES}")
    } else {
        "Publishing adds a library revision. Placed footprints keep theirs until you review Libraries → Updates.".into()
    }
}

/// The placed part a library document was opened from: its reference, such as `R1`, and the
/// exact library revision it pinned at that moment. Updates may move the part to another
/// revision later, so the texts below never state this one as the part's current pin. The editor and Publish name the destination library and this
/// part while the document still edits that item; a copy under a new identity no longer matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Origin {
    pub(crate) reference: String,
    pub(crate) key: Key,
}

impl Origin {
    /// Whether a document showing `library`/`id` still edits the item this part pins.
    pub(crate) fn edits(&self, library: &str, id: &str) -> bool {
        self.key.library == library && self.key.id == id
    }

    /// The line above the editor canvas that says this is the shared library item, where Publish
    /// writes, and that the placed part it came from does not change. `library` is the
    /// destination's display name. The pinned revision is left to the Publish dialog.
    pub(crate) fn editor_line(&self, library: &str) -> String {
        let noun = if self.key.kind == sources::Kind::Symbol { "symbol" } else { "footprint" };
        let part = if self.reference.is_empty() { "the placed part".to_owned() } else { self.reference.clone() };
        format!("Library {noun} · Publish writes to {library}, not to {part} in this project")
    }

    /// The Publish dialog's sentence on who sees the new revision, for `library`'s display name.
    pub(crate) fn publish_effect(&self, library: &str) -> String {
        let reference = if self.reference.is_empty() { "The part you opened this from" } else { &self.reference };
        let mut text = format!(
            "Projects that load {library} can use the new revision. {reference} in this project keeps the revision it pins until you review Libraries → Updates."
        );
        if self.key.kind == sources::Kind::Symbol {
            text.push(' ');
            text.push_str(SYMBOL_UPDATES);
        }
        text
    }
}

/// The placed object whose library item should open, by its project ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Placed {
    Symbol(String),
    Footprint(String),
}

/// A placed part waiting for a decision about the changed document it would replace.
#[derive(Clone, Debug)]
pub(crate) struct Replacement {
    view: ViewId,
    placed: Placed,
    /// The changed document in the editor pane.
    document: u64,
}

#[cfg(test)]
impl Replacement {
    /// A request without a real document, for checks that only need the dialog's identity.
    pub(crate) fn for_test() -> Self {
        Self { view: ViewId(1), placed: Placed::Symbol("symbol-1".into()), document: 1 }
    }
}

/// Read-only view of the loaded libraries and their registrations, so a canvas menu can ask
/// whether an item is editable without access to the application.
#[derive(Clone, Copy)]
pub(crate) struct Access<'a> {
    catalog: &'a Catalog,
    registered: &'a [Registration],
}

impl<'a> Access<'a> {
    /// Borrow the session's catalog and this desktop's registrations.
    pub(crate) fn new(catalog: &'a Catalog, registered: &'a [Registration]) -> Self {
        Self { catalog, registered }
    }

    /// Source ID and name of each available, registered native folder that accepts publications.
    /// Reserved library identities are left out even when their folder is writable.
    pub(crate) fn writable(&self) -> Vec<(String, String)> {
        let loaded = self.catalog.inspect();
        self.registered
            .iter()
            .filter_map(|registration| {
                let source = loaded
                    .as_array()?
                    .iter()
                    .find(|source| source["source"] == registration.source && source["available"] == true && source["builtin"] == false)?;
                let library = source["library"].as_str()?;
                (registration.writable && !registration.path.is_empty() && !pcbcraft_engine::authoring::publishing::reserved_destination(library))
                    .then(|| (registration.source.clone(), source["name"].as_str().unwrap_or(library).to_owned()))
            })
            .collect()
    }

    /// The writable source holding exactly `key` with the content the project pins, which
    /// `pinned` decides, or why that revision cannot be edited. The reasons are shown as hover
    /// text on disabled controls and returned to live clients.
    fn editable_source(&self, key: &Key, pinned: impl Fn(&sources::Item) -> bool) -> Result<String, String> {
        let noun = if key.kind == sources::Kind::Symbol { "symbol" } else { "footprint" };
        if key.library.starts_with("project-") {
            return Err(format!("This {noun} exists only in the project. Use Edit copy instead."));
        }
        if self.catalog.conflicting(key) {
            return Err(format!("Resolve this {noun}'s conflicting library revision before editing."));
        }
        let found = |source: &str| self.catalog.source_items(source).iter().find(|item| item.key == *key);
        let holds = |source: &str| found(source).is_some_and(&pinned);
        if let Some((source, _)) = self.writable().into_iter().find(|(source, _)| holds(source)) {
            return Ok(source);
        }
        if crate::IN_BROWSER {
            return Err("Publishing to a library needs the desktop app. Use Edit copy instead.".into());
        }
        let loaded = self.catalog.inspect();
        let mut loaded = loaded.as_array().into_iter().flatten().filter_map(|entry| entry["source"].as_str());
        if let Some(item) = loaded.find_map(found) {
            return Err(if pinned(item) {
                "This library is read-only. Use Edit copy instead.".into()
            } else {
                format!("The library's revision {} of this {noun} differs from the one in the project. Use Edit copy instead.", key.revision)
            });
        }
        Err(format!("No loaded library has {}/{} revision {}.", key.library, key.id, key.revision))
    }

    /// The library item pinned by the placed symbol `id`, with the writable source holding it.
    pub(crate) fn symbol(&self, project: &pcbcraft_engine::Project, id: &str) -> Result<(Key, String), String> {
        let definition = &project.symbol(id).ok_or("Selected symbol no longer exists.")?.definition;
        let key =
            Key { library: definition.library.clone(), kind: sources::Kind::Symbol, id: definition.id.clone(), revision: definition.revision() };
        self.editable_source(&key, |item| item.matches_symbol(definition)).map(|source| (key, source))
    }

    /// The library item pinned by the placed footprint `id` on one physical board, with the
    /// writable source holding it. Legacy footprints without a pinned definition are refused.
    pub(crate) fn footprint(&self, board: pcbcraft_engine::board::view::BoardView<'_>, id: &str) -> Result<(Key, String), String> {
        board.footprint(id).ok_or("Select one footprint first.")?;
        let definition = board.footprint_definition(id).ok_or("This footprint has no pinned library definition.")?;
        let key =
            Key { library: definition.library.clone(), kind: sources::Kind::Footprint, id: definition.id.clone(), revision: definition.revision };
        self.editable_source(&key, |item| item.matches_footprint(definition)).map(|source| (key, source))
    }
}

/// The context-menu row for the item's library definition. A refusal keeps the row visible but
/// disabled, with its reason as hover text. True when it was clicked.
pub(crate) fn menu_row(ui: &mut Ui, kind: Kind, refusal: Option<&str>) -> bool {
    let (label, icon) = match kind {
        Kind::Symbol => ("Edit Library Symbol…", pcbcraft_chrome::workspace::ToolIcon::Symbol),
        Kind::Footprint => ("Edit Library Footprint…", pcbcraft_chrome::workspace::ToolIcon::Footprint),
    };
    let response = menu::MenuItem::new(label).tool_icon(icon).enabled(refusal.is_none()).show_response(ui);
    response.on_disabled_hover_text(refusal.unwrap_or_default()).clicked()
}

/// The context-menu row that copies the placed symbol into this project for the selected part
/// instances, beside [`menu_row`]. It opens the Symbol Editor's Apply to part instance flow.
pub(crate) fn project_menu_row(ui: &mut Ui, refusal: Option<&str>) -> bool {
    let response = menu::MenuItem::new("Edit Symbol in This Project…")
        .tool_icon(pcbcraft_chrome::workspace::ToolIcon::Symbol)
        .enabled(refusal.is_none())
        .show_response(ui);
    response.on_disabled_hover_text(refusal.unwrap_or_default()).clicked()
}

/// The Properties button for the same action, published as `{scope}:edit_library`. Its hover
/// text is the refusal, or what publishing does to placed parts.
pub(crate) fn properties_button(ui: &mut Ui, kind: Kind, scope: &str, refusal: Option<&str>) -> bool {
    let (label, source_kind) = if kind == Kind::Symbol {
        ("Edit library symbol…", sources::Kind::Symbol)
    } else {
        ("Edit library footprint…", sources::Kind::Footprint)
    };
    pcbcraft_chrome::controls::named_button(ui, refusal.is_none(), label, format!("{scope}:edit_library"))
        .on_hover_text(publish_hint(source_kind))
        .on_disabled_hover_text(refusal.unwrap_or_default())
        .clicked()
}

impl PcbApp {
    /// What this desktop can edit in its loaded libraries.
    pub(crate) fn library_access(&self) -> Access<'_> {
        Access::new(self.session.libraries(), &self.library_sources.registered)
    }

    /// The single symbol or footprint selected in `view`, matching `kind`. Fails when the pane
    /// shows something other than the matching project workspace, or selects none or several.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn selected_placed_item(&self, view: ViewId, kind: Kind) -> Result<Placed, String> {
        let target = self.views.view(view).ok_or("Unknown view ID")?;
        let workspace = if kind == Kind::Symbol { crate::Workspace::Schematic } else { crate::Workspace::Board };
        if target.auxiliary() || target.workspace != workspace {
            return Err(match kind {
                Kind::Symbol => "Choose a schematic pane first.".into(),
                Kind::Footprint => "Choose a PCB pane first.".into(),
            });
        }
        match kind {
            Kind::Symbol => {
                let selected = target.schematic.selection.single_symbol().ok_or("Select one symbol first.")?;
                Ok(Placed::Symbol(selected.to_owned()))
            }
            Kind::Footprint => {
                let id = crate::board_clipboard::single_footprint(&target.board).ok_or("Select one footprint first.")?;
                Ok(Placed::Footprint(id.clone()))
            }
        }
    }

    /// Resolve `placed` in the project snapshot shown by `view`, or explain why it is not editable.
    pub(crate) fn placed_library_item(&self, view: ViewId, placed: &Placed) -> Result<(Key, String), String> {
        self.require_workspace("symbol_editor")?;
        let target = self.views.view(view).ok_or("Unknown view ID")?;
        let project = target.snapshot(&self.session).ok_or("Open a project first.")?;
        match placed {
            Placed::Symbol(id) => self.library_access().symbol(&project, id),
            Placed::Footprint(id) => {
                let board = target.board.target.or_else(|| project.board_target()).and_then(|board| project.board_view(board));
                self.library_access().footprint(board.ok_or("Open a physical board first.")?, id)
            }
        }
    }

    /// The reference of `placed` in the project shown by `view`, such as `R1`, or empty text when
    /// the part has none or is no longer there.
    fn placed_reference(&self, view: ViewId, placed: &Placed) -> String {
        let Some(target) = self.views.view(view) else { return String::new() };
        let Some(project) = target.snapshot(&self.session) else { return String::new() };
        match placed {
            Placed::Symbol(id) => project.symbol(id).map(|symbol| project.reference(symbol)).unwrap_or_default(),
            Placed::Footprint(id) => target
                .board
                .target
                .or_else(|| project.board_target())
                .and_then(|board| project.board_view(board))
                .and_then(|board| board.footprint(id))
                .map(|footprint| footprint.reference.into_owned())
                .unwrap_or_default(),
        }
    }

    /// Open the library item that `placed` pins, as [`Self::edit_placed_library_item`] does, but
    /// ask first when it would replace a document with unpublished changes. Every control in the
    /// window uses this; live clients cannot answer a dialog, so their command keeps the document.
    pub(crate) fn request_placed_library_item(&mut self, ctx: &Context, view: ViewId, placed: Placed) -> Result<(), String> {
        let (key, _) = self.placed_library_item(view, &placed)?;
        if let Some(document) = self.changed_document_to_replace(view, &key)
            && matches!(self.dialog, Dialog::None)
        {
            self.dialog = Dialog::LibraryReplace(Replacement { view, placed, document });
            return Ok(());
        }
        self.edit_placed_library_item(ctx, view, &placed)
    }

    /// The document that opening `key` beside `view` would take off the screen while it still
    /// has unsaved or unpublished work. `None` when nothing needs a decision.
    fn changed_document_to_replace(&self, view: ViewId, key: &Key) -> Option<u64> {
        let own_pane = self.pane_tabs(view);
        let shows = |id: &ViewId, document: u64| self.views.view(*id).is_some_and(|view| view.definition == Some(document));
        let views: Vec<ViewId> = self.views.hosts.values().flat_map(|host| host.layout.views()).collect();
        if let Some(open) = self.library_editors.open_definition_with_key(key)
            && views.iter().any(|id| !own_pane.contains(id) && shows(id, open))
        {
            return None;
        }
        let (pane, document) = self.definition_pane_beside(view)?;
        let elsewhere = views.iter().any(|id| *id != pane && shows(id, document));
        (!elsewhere && self.library_editors.has_unpublished_work(document)).then_some(document)
    }

    /// Ask what happens to the changed document before the next part takes its pane. Cancel,
    /// Escape and a click outside keep everything as it is. The request is checked again when
    /// answered, because an agent may have changed the project or the panes meanwhile: Discard
    /// then applies only to the document the question named, and otherwise asks again.
    pub(crate) fn library_replace_dialog(&mut self, ctx: &Context, request: Replacement) {
        let busy = self.library_editors.busy();
        let editors = &self.library_editors;
        let drawing = editors.documents.get(&request.document).map(|doc| doc.session.snapshot().name.clone());
        let name = drawing.or_else(|| editors.parts.get(&request.document).map(|doc| doc.session.record().name().to_owned()));
        let name = name.unwrap_or_else(|| "The open part".into());
        let (mut keep, mut discard, mut cancel) = (false, false, false);
        let dismissed = shell::dialog(ctx, "library_replace", "Unpublished changes", |ui| {
            ui.label(format!("{name} has unpublished changes. Keep it open under Documents, or discard the changes?"));
            ui.horizontal(|ui| {
                keep = pcbcraft_chrome::controls::named_button(ui, true, "Keep open", crate::dialog_target!("library_replace", "keep")).clicked();
                discard = pcbcraft_chrome::controls::named_button(ui, !busy, "Discard changes", crate::dialog_target!("library_replace", "discard"))
                    .on_disabled_hover_text("Finish the library operation first.")
                    .clicked();
                cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", crate::dialog_target!("library_replace", "cancel")).clicked();
            });
        });
        if keep || discard {
            let Replacement { view, placed, document } = request;
            let current = self.placed_library_item(view, &placed).map(|(key, _)| self.changed_document_to_replace(view, &key));
            self.message = match current {
                Ok(Some(changed)) if discard && changed == document => self.show_placed_library_item(ctx, view, &placed, Some(document)),
                Ok(_) if discard => self.request_placed_library_item(ctx, view, placed),
                Ok(_) => self.edit_placed_library_item(ctx, view, &placed),
                Err(error) => Err(error),
            }
            .err();
        } else if !(cancel || dismissed) {
            self.dialog = Dialog::LibraryReplace(request);
        }
    }

    /// Open the library item that `placed` pins, at the pinned revision, while `view` stays
    /// visible. An identity that is already open is shown with its edits kept, and another
    /// document in the editor pane is replaced without losing its edits. The project, its
    /// revision and its history are untouched, and a refusal changes no pane or document.
    pub(crate) fn edit_placed_library_item(&mut self, ctx: &Context, view: ViewId, placed: &Placed) -> Result<(), String> {
        self.show_placed_library_item(ctx, view, placed, None)
    }

    /// [`Self::edit_placed_library_item`], which also drops the unpublished changes of the
    /// document `discard` when the item takes its pane. Those changes are lost only after the
    /// item is open and shown, so a refusal never costs them.
    fn show_placed_library_item(&mut self, ctx: &Context, view: ViewId, placed: &Placed, discard: Option<u64>) -> Result<(), String> {
        if !matches!(self.dialog, Dialog::None) {
            return Err("Finish the current dialog before editing a library item.".into());
        }
        let host = self.views.owner(view).ok_or("Unknown view ID")?;
        let (key, source) = self.placed_library_item(view, placed)?;
        let open = self.library_editors.open_definition_with_key(&key);
        let document = match open {
            // An open draft of this item, such as one read from a file, may have no destination
            // yet; suggesting this source leaves its identity unbound, as for a new item.
            Some(document) => {
                self.library_editors.suggest_destination(document, Some(source));
                document
            }
            None => self.open_catalog_revision(&key, source, self.released_document(view, discard))?,
        };
        let previous = self.views.host;
        self.bind_editor_host(host);
        let result = self.show_definition_beside(ctx, view, document, discard);
        self.bind_editor_host(previous);
        if result.is_err() && open.is_none() {
            // The item never reached a pane; it has no edits to lose.
            let _ = self.library_editors.close(document, true);
        }
        let kept = result?;
        let reference = self.placed_reference(view, placed);
        let kind = key.kind;
        self.library_editors.set_origin(document, Origin { reference, key: key.clone() });
        self.library_editors.notice = Some(match (kept, open) {
            (Some(name), _) => format!("{name} keeps its unpublished changes and stays open under Documents."),
            (None, Some(_)) => self.open_definition_notice(document, key.revision)?,
            (None, None) => publish_hint(kind),
        });
        self.library_editors.notice_written = true;
        Ok(())
    }

    /// Open the exact catalog revision `key` for editing, with `source` as its destination. The
    /// document `replacing` is about to close and does not count towards the document limit.
    fn open_catalog_revision(&mut self, key: &Key, source: String, replacing: Option<u64>) -> Result<u64, String> {
        let catalog = self.session.libraries();
        let (item, symbol) = match key.kind {
            sources::Kind::Symbol => {
                let definition = catalog.symbol(&key.library, &key.id, key.revision).ok_or("Library symbol is unavailable.")?;
                (Item::edit_symbol(&definition)?, Some(definition))
            }
            sources::Kind::Footprint => {
                let definition = catalog.footprint(&key.library, &key.id, key.revision).ok_or("Library footprint is unavailable.")?;
                (Item::edit_footprint(&definition)?, None)
            }
            _ => return Err("This editor supports symbols and footprints.".into()),
        };
        self.open_published_definition(item, symbol, Some(source), replacing)
    }

    /// Every tab that shares `view`'s pane, `view` included. Showing another of them hides `view`.
    fn pane_tabs(&self, view: ViewId) -> Vec<ViewId> {
        let host = self.views.owner(view).and_then(|host| self.views.hosts.get(&host));
        host.and_then(|host| host.layout.group(view)).map_or_else(|| vec![view], |group| group.views())
    }

    /// Show `document` without hiding `origin`: in the pane that already shows it, else in place
    /// of the document in [`Self::definition_pane_beside`], else in a new split beside `origin`.
    /// The replaced document closes when [`Self::closes_when_replaced`] allows it; the name of one
    /// that stays open because it has unpublished work is returned.
    fn show_definition_beside(&mut self, ctx: &Context, origin: ViewId, document: u64, discard: Option<u64>) -> Result<Option<String>, String> {
        let own_pane = self.pane_tabs(origin);
        let shown = self
            .views
            .hosts
            .values()
            .flat_map(|host| host.layout.views())
            .find(|id| !own_pane.contains(id) && self.views.view(*id).is_some_and(|view| view.definition == Some(document)));
        if let Some(pane) = shown {
            self.focus_definition_view(ctx, pane);
            return self.library_editors.focus(Some(document)).map(|()| None);
        }
        let Some((pane, replaced)) = self.definition_pane_beside(origin) else {
            self.activate_editor(ctx, origin);
            return self.place_library_document(ctx, document, Placement::Beside).map(|()| None);
        };
        self.activate_editor(ctx, pane);
        self.place_library_document(ctx, document, Placement::Here)?;
        if self.shown_in_a_pane(replaced) {
            return Ok(None);
        }
        if self.closes_when_replaced(replaced, discard) {
            return self.library_editors.close(replaced, discard == Some(replaced)).map(|()| None);
        }
        let editors = &self.library_editors;
        Ok(editors.documents.get(&replaced).filter(|_| editors.has_unpublished_work(replaced)).map(|doc| doc.session.snapshot().name.clone()))
    }

    /// The pane in `origin`'s window that edits library documents, with the document it shows.
    /// One pane serves every placed part, so working through a schematic never fills the screen
    /// with editors. A visible pane comes before one behind another tab. Panes that share
    /// `origin`'s tabs are left out, because showing them would hide the schematic or PCB.
    fn definition_pane_beside(&self, origin: ViewId) -> Option<(ViewId, u64)> {
        let layout = &self.views.hosts.get(&self.views.owner(origin)?)?.layout;
        let own_pane = self.pane_tabs(origin);
        layout
            .visible_views()
            .into_iter()
            .chain(layout.views())
            .filter(|id| !own_pane.contains(id))
            .find_map(|id| Some((id, self.views.view(id)?.definition?)))
    }

    /// Whether any pane in any window, including one behind another tab, shows `document`.
    fn shown_in_a_pane(&self, document: u64) -> bool {
        let mut shown = self.views.hosts.values().flat_map(|host| host.layout.views());
        shown.any(|id| self.views.view(id).is_some_and(|view| view.definition == Some(document)))
    }

    /// Whether `document` closes once no pane shows it: the user chose to `discard` it, or it is
    /// a symbol or footprint with nothing to lose, so browsing parts does not use up the document
    /// limit. A running library operation keeps every document open.
    fn closes_when_replaced(&self, document: u64, discard: Option<u64>) -> bool {
        let editors = &self.library_editors;
        !editors.busy() && (discard == Some(document) || editors.documents.contains_key(&document) && !editors.has_unpublished_work(document))
    }

    /// The document that opening another item beside `origin` will close: the one in the editor
    /// pane, when no other pane shows it and [`Self::closes_when_replaced`] allows it.
    fn released_document(&self, origin: ViewId, discard: Option<u64>) -> Option<u64> {
        let (pane, document) = self.definition_pane_beside(origin)?;
        let mut views = self.views.hosts.values().flat_map(|host| host.layout.views());
        let elsewhere = views.any(|id| id != pane && self.views.view(id).is_some_and(|view| view.definition == Some(document)));
        (!elsewhere && self.closes_when_replaced(document, discard)).then_some(document)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
