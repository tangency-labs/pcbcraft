//! Generic and orderable part documents live inside the existing Parts Library workspace.
pub(crate) mod form;
pub(crate) mod picker;
pub(crate) mod pin_map;
mod publishing;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_pin_map;
use crate::{Dialog, PcbApp};
use pcbcraft_chrome::{controls, filter_choice::FilterOption, properties};
use pcbcraft_engine::{
    library::{
        parts::{PinMapEdit, Reference},
        sources::{Catalog, Key, Kind},
    },
    part_authoring::{Record, ReferenceField, Session},
};
#[cfg(not(target_arch = "wasm32"))]
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Derived package-map review, sorted pad inventory, and terminal options cached across frames
/// until the document revision, selected package, or resolved symbol/footprint changes.
#[derive(Debug)]
struct PackageMapCache {
    session_revision: u64,
    package_id: String,
    symbol: Arc<pcbcraft_engine::schematic::SymbolDefinition>,
    footprint: Arc<pcbcraft_engine::board::definition::FootprintDefinition>,
    review: pcbcraft_engine::library::parts::PackageMapReview,
    footprint_pad_set: BTreeSet<String>,
    pads: Vec<String>,
    removed: BTreeSet<String>,
    pad_terminal: BTreeMap<String, String>,
    /// Terminal ID of each menu option: empty for Unassigned and `__nc` for Unconnected.
    option_terminals: Vec<String>,
    /// Menu options in the same order, matched by terminal number and name when filtering.
    options: Vec<FilterOption>,
    option_labels: BTreeMap<String, String>,
}

impl PackageMapCache {
    /// Return whether this cached review and pad index still match the current revision and definitions.
    fn matches(
        &self,
        session_revision: u64,
        package_id: &str,
        symbol: &Arc<pcbcraft_engine::schematic::SymbolDefinition>,
        footprint: &Arc<pcbcraft_engine::board::definition::FootprintDefinition>,
    ) -> bool {
        self.session_revision == session_revision
            && self.package_id == package_id
            && Arc::ptr_eq(&self.symbol, symbol)
            && Arc::ptr_eq(&self.footprint, footprint)
    }

    /// Compute the bounded package-map review, sorted pad inventory, and terminal options once per change.
    fn build(
        session_revision: u64,
        package_id: &str,
        symbol: &Arc<pcbcraft_engine::schematic::SymbolDefinition>,
        footprint: &Arc<pcbcraft_engine::board::definition::FootprintDefinition>,
        package: &pcbcraft_engine::library::parts::Package,
    ) -> Self {
        let review = package.review_definitions(symbol, footprint);
        let footprint_pad_set: BTreeSet<String> = footprint.pads.iter().map(|pad| pad.number.clone()).collect();
        let mut pads: Vec<String> = footprint.pads.iter().map(|pad| pad.number.clone()).collect();
        let removed: BTreeSet<String> = package
            .mapping
            .values()
            .flatten()
            .chain(&package.unconnected_pads)
            .filter(|pad| !footprint_pad_set.contains(pad.as_str()))
            .cloned()
            .collect();
        pads.extend(removed.iter().cloned());
        pcbcraft_engine::authoring::natural_sort(&mut pads);
        let mut pad_terminal: BTreeMap<String, String> = BTreeMap::new();
        for (id, mapped) in &package.mapping {
            for pad in mapped {
                pad_terminal.entry(pad.clone()).or_insert_with(|| id.clone());
            }
        }
        for pad in &package.unconnected_pads {
            pad_terminal.entry(pad.clone()).or_insert_with(|| "__nc".into());
        }
        let mut pins: Vec<_> = symbol.pins().iter().map(|pin| (pin.number.as_str(), pin.name.as_deref())).collect();
        pins.sort_by(|a, b| pcbcraft_engine::authoring::natural_cmp(a.0, b.0));
        // Live target keys: terminal IDs are 1 to 8 characters, so these two names cannot clash.
        let mut option_terminals = vec![String::new(), "__nc".to_owned()];
        let mut options =
            vec![FilterOption::new("unassigned", "Unassigned", ["Unassigned"]), FilterOption::new("unconnected", "Unconnected", ["Unconnected"])];
        for (number, name) in pins {
            let label = format!("{number}{}", name.map(|name| format!(" · {name}")).unwrap_or_default());
            options.push(FilterOption::new(number, label, std::iter::once(number).chain(name)));
            option_terminals.push(number.to_owned());
        }
        let option_labels: BTreeMap<String, String> =
            option_terminals.iter().cloned().zip(options.iter().map(|option| option.label().to_owned())).collect();
        Self {
            session_revision,
            package_id: package_id.to_owned(),
            symbol: Arc::clone(symbol),
            footprint: Arc::clone(footprint),
            review,
            footprint_pad_set,
            pads,
            removed,
            pad_terminal,
            option_terminals,
            options,
            option_labels,
        }
    }
}

/// Authored records and field input survive pane changes until publication or explicit discard.
#[derive(Debug)]
pub(crate) struct Document {
    pub(crate) session: Session,
    pub(crate) source: Option<String>,
    pub(crate) pending: BTreeMap<String, String>,
    pub(crate) package: Option<String>,
    pub(crate) local: Option<crate::library_editors::ProjectDraft>,
    pub(crate) project: Option<uuid::Uuid>,
    focus_package: bool,
    selected_pad: Option<String>,
    /// Read-only navigation: selected package and terminal, independent of a pending remap.
    pin_map_selection: Option<(String, String)>,
    pin_map_input: PinMapEdit,
    pin_map_review: Option<pin_map::Review>,
    error: Option<String>,
    symbol_camera: crate::library_preview::Camera,
    footprint_camera: crate::library_preview::Camera,
    package_map_cache: Option<PackageMapCache>,
}
impl Document {
    /// Admit a bounded session document while keeping navigation and invalid field input disposable.
    pub(crate) fn new(record: Record, published: bool, source: Option<String>) -> Result<Self, String> {
        let package = match &record {
            Record::Part(p) => p.packages.keys().next().cloned(),
            Record::Orderable(p) => Some(p.package.clone()),
        };
        Ok(Self {
            session: Session::new(record, published)?,
            source,
            pending: BTreeMap::new(),
            package,
            local: None,
            project: None,
            focus_package: false,
            selected_pad: None,
            pin_map_selection: None,
            pin_map_input: PinMapEdit::default(),
            pin_map_review: None,
            error: None,
            symbol_camera: Default::default(),
            footprint_camera: Default::default(),
            package_map_cache: None,
        })
    }
    /// Whether transient pin-map remap input or a retained preview is pending.
    pub(crate) fn has_pending_pin_map(&self) -> bool {
        self.pin_map_input != PinMapEdit::default() || self.pin_map_review.is_some()
    }
    /// Unapplied fields and remap input participate in close/deletion protection even before it is applied.
    pub(crate) fn dirty(&self) -> bool {
        self.session.dirty() || self.has_unapplied() || self.has_pending_pin_map()
    }
    /// Change history only after unresolved input is handled. Clear applied editing buffers
    /// after success so they cannot hide the restored record or block another history action.
    fn change_history(&mut self, revision: u64, redo: bool) -> Result<(), String> {
        if self.has_unapplied() {
            return Err("Apply or reset typed fields before changing history.".into());
        }
        self.session.history(revision, redo)?;
        self.pending.clear();
        self.package_map_cache = None;
        Ok(())
    }
}
impl PcbApp {
    /// Enter the existing workspace without replacing another retained part draft.
    pub(crate) fn place_part_document(&mut self, ctx: &egui::Context, id: u64) -> Result<(), String> {
        if !self.library_editors.parts.contains_key(&id) {
            return Err("Unknown part document.".into());
        }
        self.place_library_workspace(ctx, pcbcraft_chrome::workspace::Placement::Here)?;
        self.views.active.library.as_mut().ok_or("Parts Library pane is unavailable.")?.part_document = Some(id);
        Ok(())
    }
    /// Create a reusable definition without requiring a schematic or physical association.
    pub(crate) fn new_part_document(&mut self, ctx: &egui::Context, symbol: Option<Reference>) -> Result<u64, String> {
        if let Some(symbol) = &symbol
            && self.session.libraries().symbol(&symbol.library, &symbol.id, symbol.revision).is_none()
        {
            return Err("Published symbol is unavailable or conflicting.".into());
        }
        let record = Record::new_part(symbol)?;
        let source = self.preferred_library_source();
        let id = self.library_editors.open_part(record, false, source)?;
        if let Some(local) = self.new_import_draft()
            && let Some(doc) = self.library_editors.parts.get_mut(&id)
        {
            doc.project = Some(local.owner);
            doc.local = Some(local);
        }
        self.place_part_document(ctx, id)?;
        Ok(id)
    }
    /// Reopen exact source records or copy a project pin; no project revision is adopted here.
    pub(crate) fn edit_part_selection(&mut self, ctx: &egui::Context, copy: bool) -> Result<(), String> {
        let state = self.views.active.library.as_ref().ok_or("Choose a Parts Library pane.")?;
        let key = state.selected_key().ok_or("Select a part.")?.clone();
        if state.project_id().is_some_and(|id| self.session.project().map(|p| p.id()) != Some(id)) {
            return Err("Project selection is no longer current.".into());
        }
        let local = self.import_draft(state.project_id(), &key, copy)?;
        if !copy && local.is_none() && !state.source_id().is_some_and(|source| self.writable_libraries().iter().any(|(id, _)| id == source)) {
            return Err("This library is read-only; use Edit copy.".into());
        }
        let project = state.project_id();
        let record = if project.is_some() {
            let inventory = self.project_library_inventory()?;
            let item = inventory.item(&key).ok_or("Pinned part is unavailable.")?;
            if let Some(p) = item.part() {
                Record::Part((*p).clone())
            } else if let Some(p) = item.manufacturer_part() {
                Record::Orderable((*p).clone())
            } else {
                return Err("Select a generic or orderable part.".into());
            }
        } else {
            if self.session.libraries().conflicting(&key) {
                return Err("Resolve the conflicting revision before editing.".into());
            }
            catalog_record(self.session.libraries(), &key)?
        };
        if !copy && let Some(id) = self.library_editors.open_part_with(&record) {
            if self.library_editors.parts.get(&id).and_then(|d| d.local.as_ref()).map(|d| d.owner) != local.as_ref().map(|d| d.owner) {
                return Err("Close the other library draft first.".into());
            }
            self.note_switch_to_open_part(id, &record)?;
            return self.place_part_document(ctx, id);
        }
        let record = if copy { record.copy()? } else { record };
        let source = self.preferred_library_source();
        let id = self.library_editors.open_part(record, !copy, source)?;
        if let Some(doc) = self.library_editors.parts.get_mut(&id) {
            doc.project = project;
            doc.local = local;
        }
        self.place_part_document(ctx, id)
    }
    /// Set the status notice for showing the already open part or orderable `id` instead of
    /// opening `record` again. The notice names the open revision when it differs from the
    /// selected one. Errors if `id` is not an open part document; nothing else changes.
    fn note_switch_to_open_part(&mut self, id: u64, record: &Record) -> Result<(), String> {
        let open = self.library_editors.parts.get(&id).ok_or("Unknown part document.")?.session.record().reference().revision;
        let noun = if matches!(record, Record::Orderable(_)) { "orderable" } else { "part" };
        self.library_editors.notice = Some(if open == record.reference().revision {
            format!("Switched to the open {noun}; its edits were kept.")
        } else {
            format!("Switched to the open {noun}, open at revision {open}; its edits were kept.")
        });
        Ok(())
    }
    /// Document to show after an orderable button on a part form: the open document of the same
    /// identity (kept as is, with a notice) or a newly opened editor for `record`.
    pub(crate) fn edit_orderable_document(&mut self, record: Record) -> Result<u64, String> {
        if let Some(id) = self.library_editors.open_part_with(&record) {
            self.note_switch_to_open_part(id, &record)?;
            return Ok(id);
        }
        self.library_editors.open_part(record, true, None)
    }
    /// Open an orderable form only after its exact owning part resolves from published sources.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn new_orderable_document(&mut self, ctx: &egui::Context, part: Reference) -> Result<u64, String> {
        let record = Record::new_orderable(self.session.libraries(), part)?;
        let source = self.preferred_library_source();
        let id = self.library_editors.open_part(record, false, source)?;
        self.place_part_document(ctx, id)?;
        Ok(id)
    }
    /// Visible draft tabs retain stable document IDs across browsing, pane switches and
    /// reordering. Closing uses ordinary discard protection; selecting a draft reveals Items.
    pub(crate) fn part_document_tabs(&mut self, ui: &mut egui::Ui, state: &mut crate::library_workspace::State) {
        if state.part_document.is_some_and(|id| !self.library_editors.parts.contains_key(&id)) {
            state.part_document = None;
        }
        state.part_order.retain(|id| self.library_editors.parts.contains_key(id));
        for id in self.library_editors.parts.keys() {
            if !state.part_order.contains(id) {
                state.part_order.push(*id);
            }
        }
        if state.part_order.is_empty() {
            return;
        }
        let tabs: Vec<_> = state
            .part_order
            .iter()
            .filter_map(|id| self.library_editors.parts.get(id))
            .map(|doc| {
                let reference = doc.session.record().reference();
                (doc.session.record().name().to_owned(), doc.dirty(), format!("{}/{} r{}", reference.library, reference.id, reference.revision))
            })
            .collect();
        let selected = state.part_document.and_then(|id| state.part_order.iter().position(|item| *item == id));
        for action in pcbcraft_chrome::part_form::documents(ui, &tabs, selected) {
            use pcbcraft_chrome::part_form::DocumentAction;
            match action {
                DocumentAction::Browse => {
                    state.part_document = None;
                    state.compact = 1;
                }
                DocumentAction::Select(index) => {
                    state.part_document = state.part_order.get(index).copied();
                    state.compact = 1;
                }
                DocumentAction::Close(index) => {
                    if let Some(id) = state.part_order.get(index) {
                        self.dialog = Dialog::LibraryClose(Some(*id));
                    }
                }
                DocumentAction::Reorder { from, to } => {
                    if from < state.part_order.len() && to < state.part_order.len() {
                        let id = state.part_order.remove(from);
                        state.part_order.insert(to, id);
                    }
                }
                DocumentAction::New => {
                    let source = state.source_id().filter(|source| self.writable_libraries().iter().any(|(id, _)| id == source)).map(str::to_owned);
                    match Record::new_part(None).and_then(|record| self.library_editors.open_part(record, false, source)) {
                        Ok(id) => {
                            if let Some(owner) = state.import_owner()
                                && let Some(doc) = self.library_editors.parts.get_mut(&id)
                            {
                                doc.project = Some(owner);
                                doc.local = Some(crate::library_editors::ProjectDraft {
                                    owner,
                                    revision: self.session.revision(),
                                    base_digest: None,
                                    base: None,
                                });
                            }
                            state.part_document = Some(id);
                            state.compact = 1;
                        }
                        Err(error) => self.message = Some(error),
                    }
                }
            }
        }
    }
    /// GUI and MCP replace the same bounded engine draft at its captured document revision.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn replace_part_document(&mut self, id: u64, revision: u64, record: Record) -> Result<(), String> {
        let doc = self.library_editors.parts.get_mut(&id).ok_or("Unknown part document.")?;
        if doc.has_unapplied() {
            return Err("Apply or reset typed fields before replacing the part draft.".into());
        }
        doc.session.replace(revision, record)?;
        doc.pending.clear();
        Ok(())
    }
}
/// Exact selection never silently falls back to the latest record or another source.
fn catalog_record(catalog: &Catalog, key: &Key) -> Result<Record, String> {
    if catalog.conflicting(key) {
        return Err("Resolve this part revision conflict before editing.".into());
    }
    let item = catalog.item(key)?;
    if let Some(part) = item.part() {
        return Ok(Record::Part((*part).clone()));
    }
    if let Some(part) = item.manufacturer_part() {
        return Ok(Record::Orderable((*part).clone()));
    }
    Err("Select a generic or orderable part.".into())
}
/// Display only the selected native association; catalog enumeration belongs to its chooser.
fn reference_name(catalog: &Catalog, reference: Option<&Reference>, kind: Kind) -> String {
    let Some(reference) = reference else { return "None".into() };
    let key = Key { library: reference.library.clone(), id: reference.id.clone(), revision: reference.revision, kind };
    catalog.item(&key).map(|item| format!("{} · {} · r{}", item.name, key.library, key.revision)).unwrap_or_else(|_| {
        if reference.library == "user" { "None selected".into() } else { format!("Unavailable · {} · r{}", reference.id, reference.revision) }
    })
}

#[cfg(not(target_arch = "wasm32"))]
impl PcbApp {
    /// Live part operations address explicit documents; project session history is untouched.
    pub(crate) fn part_document_command(&mut self, ctx: &egui::Context, id: &str, params: &Value) -> Result<(), String> {
        let document = || params["document"].as_u64().ok_or("A part document ID is required.");
        let revision = || params["expected_revision"].as_u64().ok_or("A part document revision is required.");
        match id {
            "app.part_new" => {
                let symbol = params.get("symbol").map(|v| serde_json::from_value(v.clone()).map_err(|e| e.to_string())).transpose()?;
                self.new_part_document(ctx, symbol)?;
            }
            "app.part_orderable" => {
                let part = serde_json::from_value(params["part"].clone()).map_err(|e| e.to_string())?;
                self.new_orderable_document(ctx, part)?;
            }
            "app.part_edit" => {
                let record = serde_json::from_value(params["record"].clone()).map_err(|e| e.to_string())?;
                self.replace_part_document(document()?, revision()?, record)?;
            }
            "app.part_pin_map" => {
                let id = document()?;
                let draft = self.draft_catalog(self.library_editors.parts.get(&id).and_then(|doc| doc.project));
                let doc = self.library_editors.parts.get_mut(&id).ok_or("Unknown part document.")?;
                let catalog = draft.as_deref().unwrap_or_else(|| self.session.libraries());
                doc.pin_map_action(revision()?, catalog, pin_map::Action::from_params(params)?)?;
                doc.error = None;
            }
            "app.part_reference" => {
                let field: ReferenceField = serde_json::from_value(params["field"].clone()).map_err(|e| e.to_string())?;
                let reference = params.get("reference").map(|value| serde_json::from_value(value.clone()).map_err(|e| e.to_string())).transpose()?;
                self.choose_part_reference(document()?, revision()?, &field, reference)?;
            }
            "app.part_history" => {
                let doc = self.library_editors.parts.get_mut(&document()?).ok_or("Unknown part document.")?;
                doc.change_history(revision()?, params["redo"] == true)?;
            }
            "app.part_focus" => self.place_part_document(ctx, document()?)?,
            _ => return Err("Unknown part document command.".into()),
        }
        self.repaint_editors(ctx);
        Ok(())
    }
}

/// A publication offers exact dependency updates without adopting any project revision.
#[derive(Debug, serde::Serialize)]
pub(crate) struct DependencyUpdate {
    kind: Kind,
    old: Reference,
    new: Reference,
    part: Reference,
    name: String,
}
impl PcbApp {
    /// Capture latest loaded generic parts still referencing the published drawing's prior revision.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn queue_part_dependency_updates(&mut self, prepared: &pcbcraft_engine::authoring::publishing::Prepared) {
        use pcbcraft_engine::authoring::publishing::Publication;
        let old = prepared.previous();
        let new = prepared.reference();
        let kind = prepared.kind();
        if old.library != new.library || old.id != new.id || old.revision >= new.revision {
            return;
        }
        for (_, item) in self.session.libraries().search("", Some(Kind::Part)) {
            let Some(part) = item.part() else { continue };
            if Record::Part((*part).clone()).advance_dependency(kind, &old, &new).is_ok() {
                self.part_updates.push(DependencyUpdate {
                    kind,
                    old: old.clone(),
                    new: new.clone(),
                    part: part.reference(),
                    name: part.name.clone(),
                });
            }
        }
    }
    /// Open a source-preserving part revision draft with the chosen dependency advanced; invalid
    /// maps stay visible for correction and cannot publish until the ordinary validator succeeds.
    pub(crate) fn open_part_dependency_update(&mut self, ctx: &egui::Context, index: usize) -> Result<(), String> {
        let update = self.part_updates.get(index).ok_or("Part update is no longer available.")?;
        let key = Key { library: update.part.library.clone(), id: update.part.id.clone(), revision: update.part.revision, kind: Kind::Part };
        let record = catalog_record(self.session.libraries(), &key)?;
        let candidate = record.advance_dependency(update.kind, &update.old, &update.new)?;
        let source = self.preferred_library_source();
        let mut session = Session::new(record.clone(), true)?;
        session.replace(session.revision(), candidate.clone())?;
        let id = self.library_editors.open_part(record, true, source)?;
        self.library_editors.parts.get_mut(&id).ok_or("Part document closed.")?.session = session;
        self.part_updates.remove(index);
        self.place_part_document(ctx, id)
    }
    /// A compact ordinary disclosure keeps the update offer present until reviewed or dismissed.
    /// It sits on the panel surface (see [`panel_row`]) in the editors and Parts Library alike,
    /// and its title names a single part in the singular.
    pub(crate) fn part_update_actions(&mut self, ui: &mut egui::Ui) {
        if self.part_updates.is_empty() {
            return;
        }
        let mut selected = None;
        let mut dismiss = false;
        let title = match self.part_updates.len() {
            1 => "1 part definition references an earlier drawing".to_owned(),
            count => format!("{count} part definitions reference earlier drawings"),
        };
        panel_row(ui, |ui| {
            controls::collapsing(ui, "part_updates", &title, true, None, |ui| {
                for (index, update) in self.part_updates.iter().enumerate() {
                    if controls::button(ui, format!("Review {} · r{} → r{}", update.name, update.old.revision, update.new.revision)).clicked() {
                        selected = Some(index);
                    }
                }
                dismiss = controls::button(ui, "Dismiss updates").clicked();
            });
        });
        if dismiss {
            self.part_updates.clear();
        } else if let Some(index) = selected {
            self.message = self.open_part_dependency_update(ui.ctx(), index).err();
            if self.message.is_none() {
                self.pending_part_navigation = self.views.active.library.as_ref().and_then(|state| state.part_document);
            }
        }
    }
    /// Geometry editors expose computed users and the same part document creation path, then
    /// the offer to update parts that still use an earlier revision ([`Self::part_update_actions`]).
    /// A document opened from a placed part first names where Publish writes, even when it is a
    /// reused draft without a published revision; users, part creation and the update offer need one.
    pub(crate) fn part_drawing_actions(&mut self, ui: &mut egui::Ui, document: u64) {
        // The strip paints its own surface, so it needs no panel frame behind it.
        if let Some((origin, source)) = self.library_editors.origin(document) {
            use pcbcraft_chrome::workspace::ToolIcon;
            let registered = source.and_then(|source| self.library_sources.registered.iter().find(|entry| entry.source == source));
            let line = origin.editor_line(registered.map_or(origin.key.library.as_str(), |entry| entry.name.as_str()));
            let icon = if origin.key.kind == Kind::Symbol { ToolIcon::Symbol } else { ToolIcon::Footprint };
            pcbcraft_chrome::workspace::info_strip(ui, icon, &line);
        }
        let Some((kind, address)) = self.library_editors.published_drawing(document) else { return };
        let used: Vec<_> = self
            .session
            .libraries()
            .search("", Some(Kind::Part))
            .into_iter()
            .filter_map(|(_, item)| item.part())
            .filter(|part| match kind {
                Kind::Symbol => part.symbol.as_ref() == Some(&address),
                Kind::Footprint => part.packages.values().any(|package| package.footprint == address),
                _ => false,
            })
            .map(|part| part.name.clone())
            .collect();
        panel_row(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Used by: {}", if used.is_empty() { "No loaded parts".into() } else { used.join(", ") }));
                if kind == Kind::Symbol && controls::button(ui, "Create part from this symbol").clicked() {
                    self.message = self.new_part_document(ui.ctx(), Some(address.clone())).map(|_| ()).err();
                }
            });
        });
        self.part_update_actions(ui);
    }
}

/// A full-width row on the panel surface. Library panes paint nothing behind the rows above
/// their content, such as "Used by" and the part update notice, so each brings the surface
/// itself; otherwise the window's clear colour shows through as a black band.
fn panel_row(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let t = pcbcraft_chrome::Tokens::get();
    egui::Frame::new().fill(t.panel).inner_margin(egui::Margin::symmetric(t.space_8 as i8, t.space_4 as i8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

impl PcbApp {
    /// Open the exact generic part where writable, otherwise start an independent copy.
    /// Publishing either draft leaves the placed project's pins and routing untouched.
    pub(crate) fn edit_placed_package(&mut self, ctx: &egui::Context, component: &str) -> Result<(), String> {
        let selection = self
            .session
            .project()
            .and_then(|project| project.components().find(|part| part.id() == component))
            .and_then(|part| part.part.clone())
            .ok_or("This component has no generic part. Assign a part with a footprint package first.")?;
        let package = selection.package.ok_or("Choose a package in Part selection first.")?;
        let part = selection.resolved.definition.clone();
        let key = Key { library: part.library.clone(), id: part.id.clone(), revision: part.revision, kind: Kind::Part };
        let catalog = self.session.libraries();
        if catalog.conflicting(&key) {
            return Err("Resolve the conflicting part revision before editing.".into());
        }
        let writable = self
            .writable_libraries()
            .into_iter()
            .find(|(source, _)| catalog.source_items(source).iter().any(|item| item.key == key && item.part().as_ref() == Some(&part)));
        let record = Record::Part((*part).clone());
        let (id, copy) = if let Some((source, _)) = writable {
            if let Some(id) = self.library_editors.open_part_with(&record) {
                self.note_switch_to_open_part(id, &record)?;
                (id, false)
            } else {
                (self.library_editors.open_part(record, true, Some(source))?, false)
            }
        } else {
            let source = self.preferred_library_source();
            (self.library_editors.open_part(record.copy()?, false, source)?, true)
        };
        let doc = self.library_editors.parts.get_mut(&id).ok_or("Part closed.")?;
        if !matches!(doc.session.record(),Record::Part(part) if part.packages.contains_key(&package)) {
            return Err("The open part draft no longer has this package.".into());
        }
        doc.package = Some(package);
        doc.selected_pad = None;
        doc.focus_package = true;
        doc.project = self.session.project().map(|p| p.id());
        self.place_part_document(ctx, id)?;
        if let Some(state) = self.views.active.library.as_mut() {
            state.expand_preview();
        }
        self.library_editors.notice = Some(
            if copy {
                "Editing a copy. Publishing it leaves the placed part unchanged."
            } else {
                "Editing the library part. Publishing a revision leaves the placed part unchanged."
            }
            .into(),
        );
        Ok(())
    }
}
