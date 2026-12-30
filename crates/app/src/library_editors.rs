//! Library definitions are document workspaces, separate from project instances and history.
mod browse;
mod canvas;
pub(crate) use canvas::grid_ink;
pub(super) mod courtyard;
pub(super) mod editing;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod export_tests;
mod form;
pub(super) use form::parse_mdeg;
#[cfg(not(target_arch = "wasm32"))]
pub(super) mod footprint_model;
mod io;
pub(super) mod land_pattern;
pub(super) mod pin_list;
pub(super) mod pin_table;
mod pin_type_labels;
pub(crate) mod placed;
pub(super) mod publishing;
mod reference_images;
pub(super) mod remap;
pub(super) mod simulation_model;
#[cfg(test)]
mod tests;
mod views;
use crate::{Dialog, IN_BROWSER, Navigation, PcbApp};
use egui::{Context, Ui};
use pcbcraft_chrome::menu::CheckKind;
use pcbcraft_chrome::{
    authoring,
    menu::{self, MenuIcon},
    properties, shell,
};
use pcbcraft_engine::authoring::{Action, Item, Kind, Session};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// A bounded set of explicit authoring documents survives returning to the project workspace.
#[derive(Debug, Default)]
pub(super) struct Editors {
    documents: BTreeMap<u64, Document>,
    pub(crate) parts: BTreeMap<u64, crate::part_documents::Document>,
    pub(super) active: Option<u64>,
    next_id: u64,
    last_focused: [Option<u64>; 2],
    last_active: Option<u64>,
    files: io::Files,
    pub(crate) publisher: publishing::Publisher,
    pub(crate) notice: Option<String>,
    pin_remap: Option<remap::Review>,
    next_remap: u64,
    pending_document: Option<u64>,
    open_target: Option<crate::ViewId>,
    /// Error of a picker open that failed, for the shell to show in whichever workspace is active.
    failed_open: Option<String>,
    /// The failed-open error the shell is currently showing, so the next library result can replace it.
    shown_open_error: Option<String>,
    /// Set when a completed save, export, open or publication writes a new notice that is not a failed open.
    notice_written: bool,
}
/// Generated reference strokes in footprint coordinates, shared between frames.
type ReferencePaths = std::sync::Arc<[Vec<pcbcraft_engine::schematic::Point>]>;
/// Approval is specific to the draft, project revision and lost contacts shown to the user.
#[derive(Debug)]
pub(super) struct LooseEndReview {
    document: u64,
    draft_revision: u64,
    project_revision: u64,
    rows: Vec<String>,
}

fn live_instance(project: &pcbcraft_engine::Project, address: &str) -> bool {
    project.components().any(|component| component.id() == address)
}

/// Remembered project part instances when a footprint draft was forked from the layout, or a
/// symbol draft from the schematic. A footprint has one instance; a symbol has every selected
/// instance sharing the exact `source` symbol.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LocalTarget {
    project: uuid::Uuid,
    opening: u64,
    instances: Vec<String>,
    reference: String,
    source: pcbcraft_engine::library::sources::Key,
    return_view: crate::ViewId,
}

impl LocalTarget {
    /// The one part instance a footprint draft applies to.
    fn part_instance(&self) -> &str {
        self.instances.first().map_or("", String::as_str)
    }
}
#[derive(Debug)]
struct Document {
    session: Session,
    publish_source: Option<String>,
    local_target: Option<LocalTarget>,
    local: Option<ProjectDraft>,
    /// The placed part this document was opened from, if any (#1310).
    origin: Option<placed::Origin>,
    /// The library reference preview is derived once per authoring revision: the unclipped
    /// strokes and whether the default pad clearance trims them (#613).
    reference_preview: Option<(u64, ReferencePaths, bool)>,
    user_artwork_paths: Option<(u64, Vec<pcbcraft_engine::board::user_artwork::Path>)>,
    reference_images: reference_images::Textures,
    /// The assembly label preview and its stroke width, derived once per authoring revision.
    assembly_label_preview: Option<(u64, ReferencePaths, i64)>,
    bound_view: Option<crate::ViewId>,
    presentations: BTreeMap<crate::ViewId, views::Presentation>,
    selected: Option<u64>,
    selection: std::collections::BTreeSet<u64>,
    prototype: Option<pcbcraft_engine::authoring::Primitive>,
    drawing_purpose: pcbcraft_engine::board::definition::GraphicPurpose,
    drawing_stroke_nm: i64,
    drawing_fill: pcbcraft_engine::library_graphics::Fill,
    array_requested: bool,
    courtyard_requested: bool,
    #[cfg(not(target_arch = "wasm32"))]
    model_requested: Option<bool>,
    land_pattern_requested: bool,
    details_requested: bool,
    show_courtyard: bool,
    /// Symbol pins show their electrical-type labels on the canvas.
    show_pin_types: bool,
    selected_vertex: Option<usize>,
    draft: Option<form::Draft>,
    /// Validated pin-table plan and source state staged in memory by the preview dialog for symbol
    /// generation in units (next slice of #78); not saved with the symbol.
    staged_pin_table: Option<pin_table::StagedPinTable>,
    camera: crate::canvas_camera::Camera,
    collapsed: [bool; 2],
    tool: canvas::Tool,
    ribbon_tab: usize,
    error: Option<String>,
    last_change: Option<pcbcraft_engine::authoring::ChangeRecord>,
    /// The navigation bar the canvas measured this frame, for its pane to draw.
    navigation_bar: Option<pcbcraft_chrome::canvas_navigation::BarLayout>,
    /// What the pane's window floats over it this frame (the Assistant), which the bar avoids.
    host_cards: Vec<egui::Rect>,
    /// The pin the open Pin table points at.
    pin_highlight: Option<canvas::PinHighlight>,
    /// Floating cards painted over this canvas at its last paint (excluding the navigation bar).
    covered_cards: Vec<egui::Rect>,
}
impl Editors {
    /// Published drawing identity is enough for used-by inspection and creating a part association.
    pub(crate) fn published_drawing(&self, id: u64) -> Option<(pcbcraft_engine::library::sources::Kind, pcbcraft_engine::library::parts::Reference)> {
        let doc = self.documents.get(&id)?;
        let address = doc.session.published()?;
        Some((
            if doc.session.snapshot().kind == Kind::Symbol {
                pcbcraft_engine::library::sources::Kind::Symbol
            } else {
                pcbcraft_engine::library::sources::Kind::Footprint
            },
            pcbcraft_engine::library::parts::Reference { library: address.library.clone(), id: address.id.clone(), revision: address.revision },
        ))
    }

    /// Runtime ID of the open part document with the same kind, library and id as `record`,
    /// whatever its revision. Used to switch to it instead of opening a second copy.
    pub(crate) fn open_part_with(&self, record: &pcbcraft_engine::part_authoring::Record) -> Option<u64> {
        self.parts
            .iter()
            .find(|(_, doc)| {
                let open = doc.session.record();
                open.kind() == record.kind() && open.reference().library == record.reference().library && open.reference().id == record.reference().id
            })
            .map(|(id, _)| *id)
    }

    /// Runtime ID of the open definition document with the same kind, library and id as `item`,
    /// whatever its revision. Used to switch to it instead of opening a second copy.
    pub(crate) fn open_definition_with(&self, item: &Item) -> Option<u64> {
        self.documents
            .iter()
            .find(|(_, doc)| {
                let old = doc.session.snapshot();
                old.kind == item.kind && old.library == item.library && old.id == item.id
            })
            .map(|(id, _)| *id)
    }

    /// Like [`Self::open_definition_with`], for a catalog key that names a symbol or footprint.
    pub(crate) fn open_definition_with_key(&self, key: &pcbcraft_engine::library::sources::Key) -> Option<u64> {
        use pcbcraft_engine::library::sources::Kind as Sort;
        let kind = match key.kind {
            Sort::Symbol => Kind::Symbol,
            Sort::Footprint => Kind::Footprint,
            _ => return None,
        };
        self.documents
            .iter()
            .find(|(_, doc)| {
                let old = doc.session.snapshot();
                old.kind == kind && old.library == key.library && old.id == key.id
            })
            .map(|(id, _)| *id)
    }

    /// Part and drawing documents share a bounded runtime ID namespace.
    pub(crate) fn open_part(
        &mut self,
        record: pcbcraft_engine::part_authoring::Record,
        published: bool,
        source: Option<String>,
    ) -> Result<u64, String> {
        if self.parts.len() + self.documents.len() >= 8 {
            return Err("Close a library document before opening another (maximum eight).".into());
        }
        if self.open_part_with(&record).is_some() {
            return Err("This part is already open; its current edits were kept.".into());
        }
        let id = self.next_id.checked_add(1).ok_or("Library document ID limit reached.")?;
        let doc = crate::part_documents::Document::new(record, published, source)?;
        self.parts.insert(id, doc);
        self.next_id = id;
        Ok(id)
    }
    /// Publication/creation completions retain their original document, across both kinds.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn document_revision(&self, id: u64) -> Option<u64> {
        self.parts.get(&id).map(|doc| doc.session.revision()).or_else(|| self.documents.get(&id).map(|doc| doc.session.revision()))
    }

    /// Whether a definition document shows pin-type labels, for tests outside this module.
    #[cfg(test)]
    pub(crate) fn shows_pin_types(&self, id: u64) -> Option<bool> {
        self.documents.get(&id).map(|doc| doc.show_pin_types)
    }
    /// The current item of a definition document, for tests outside this module.
    #[cfg(test)]
    pub(crate) fn document_snapshot(&self, id: u64) -> Option<std::sync::Arc<Item>> {
        self.documents.get(&id).map(|doc| doc.session.snapshot())
    }
    #[cfg(not(target_arch = "wasm32"))]
    /// Retain a host-confirmed destination suggestion on the owning part document.
    pub(crate) fn set_part_destination(&mut self, id: u64, source: String) {
        if let Some(doc) = self.parts.get_mut(&id) {
            doc.source = Some(source);
        }
    }
    /// Unpublished form input and uncertain writes require an explicit discard decision.
    pub(crate) fn close_part(&mut self, id: u64, discard: bool) -> Result<(), String> {
        if self.busy() {
            return Err("Finish the library operation before closing.".into());
        }
        let doc = self.parts.get(&id).ok_or("Unknown part document.")?;
        if (doc.dirty() || self.publisher.unconfirmed() == Some(id)) && !discard {
            return Err("Part document has unpublished changes.".into());
        }
        self.parts.remove(&id);
        self.publisher.discard(id);
        Ok(())
    }

    /// Destination suggestions are document-local and do not bind an identity before publication.
    pub(crate) fn suggest_destination(&mut self, id: u64, source: Option<String>) {
        if let Some(doc) = self.documents.get_mut(&id)
            && doc.publish_source.is_none()
            && doc.session.published().is_none()
        {
            doc.publish_source = source;
        }
    }
    /// Record that document `id` was opened from the placed part `origin`, replacing an earlier one.
    pub(crate) fn set_origin(&mut self, id: u64, origin: placed::Origin) {
        if let Some(doc) = self.documents.get_mut(&id) {
            doc.origin = Some(origin);
        }
    }
    /// The placed part document `id` was opened from, with the source it publishes to. `None`
    /// once the document edits another item, as after publishing a copy under a new identity.
    pub(crate) fn origin(&self, id: u64) -> Option<(&placed::Origin, Option<&str>)> {
        let doc = self.documents.get(&id)?;
        let origin = doc.origin.as_ref()?;
        let item = doc.session.snapshot();
        origin.edits(&item.library, &item.id).then_some((origin, doc.publish_source.as_deref()))
    }
    /// Shared service notices remain visible when creation finishes in the Parts Library workspace.
    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }
    /// Hand over, once, the error of the last picker open that failed.
    pub(crate) fn take_failed_open(&mut self) -> Option<String> {
        self.failed_open.take()
    }
    /// Report, once, whether a completed file operation wrote a notice other than a failed open.
    pub(crate) fn take_notice_written(&mut self) -> bool {
        std::mem::take(&mut self.notice_written)
    }
    /// An uncertain publication needs a close decision even when its separate draft file was saved.
    fn document_unsaved(&self, id: u64) -> bool {
        self.publisher.unconfirmed() == Some(id)
            || self.parts.get(&id).is_some_and(crate::part_documents::Document::dirty)
            || self.documents.get(&id).is_some_and(Document::unsaved)
    }
    /// Whether closing this document would lose work: unsaved edits, unapplied fields, an
    /// unconfirmed publication, or a drawing saved only as a draft and never published. An
    /// untouched starter loses nothing.
    fn has_unpublished_work(&self, id: u64) -> bool {
        self.document_unsaved(id) || self.documents.get(&id).is_some_and(|doc| doc.session.publication_dirty() && !doc.session.untouched())
    }
    /// Unpublished geometry and unapplied fields both prevent deleting their origin library.
    pub(crate) fn unpublished_in(&self, library: &str) -> bool {
        self.publisher.unconfirmed_in(library)
            || self.parts.values().any(|doc| doc.session.record().reference().library == library && doc.dirty())
            || self.documents.values().any(|doc| {
                doc.session.snapshot().library == library && (doc.unsaved() || (doc.session.published().is_some() && doc.session.publication_dirty()))
            })
    }
    /// A bounded change stamp wakes all views when a definition edit or dirty-state transition occurs.
    pub(super) fn stamp(&self) -> Vec<(u64, u64, bool)> {
        self.documents
            .iter()
            .map(|(id, doc)| (*id, doc.session.revision(), self.document_unsaved(*id)))
            .chain(self.parts.iter().map(|(id, doc)| (*id, doc.session.revision(), self.document_unsaved(*id))))
            .collect()
    }
    /// The active document determines its workspace, independent of the parked project view.
    pub(super) fn active_kind(&self) -> Option<Kind> {
        self.active.and_then(|id| self.documents.get(&id)).map(|doc| doc.session.snapshot().kind)
    }
    /// Validate before focus changes, retain document-local drafts/cameras and cancel only
    /// an unfinished pointer gesture. Switching never changes a definition or project revision.
    pub(super) fn focus(&mut self, id: Option<u64>) -> Result<(), String> {
        if id.is_some_and(|id| !self.documents.contains_key(&id)) {
            return Err("Unknown library document ID.".into());
        }
        if let Some(old) = self.active.and_then(|id| self.documents.get_mut(&id)) {
            old.tool = canvas::Tool::Select;
        }
        if let Some(id) = id {
            let kind = self.documents[&id].session.snapshot().kind;
            self.last_focused[usize::from(kind == Kind::Footprint)] = Some(id);
            self.last_active = Some(id);
        }
        self.active = id;
        Ok(())
    }
    /// Enter a definition workspace by resuming its last document or creating its first one,
    /// which counts as unsaved only once it is edited.
    /// Failed creation, including the document limit, retains the previous workspace.
    pub(super) fn enter(&mut self, kind: Kind) -> Result<(), String> {
        if self.active_kind() == Some(kind) {
            return Ok(());
        }
        let id = self.last_focused[usize::from(kind == Kind::Footprint)]
            .filter(|id| self.documents.contains_key(id))
            .or_else(|| self.documents.iter().rev().find(|(_, doc)| doc.session.snapshot().kind == kind).map(|(id, _)| *id));
        match id {
            Some(id) => self.focus(Some(id)),
            None => self.admit(Session::starter(Item::new(kind)?)?, None).map(|_| ()),
        }
    }

    /// Return to retained documents without changing their selection or pending property input.
    pub(super) fn resume(&mut self) {
        let id = self.last_active.filter(|id| self.documents.contains_key(id)).or_else(|| self.documents.keys().next_back().copied());
        let _ = self.focus(id);
    }
    pub(super) fn has_documents(&self) -> bool {
        !self.documents.is_empty() || !self.parts.is_empty()
    }
    /// The browser picker starts during the triggering interaction; native pickers use a worker.
    pub(super) fn open_picker(&mut self, ctx: &Context) -> Result<(), String> {
        self.files.start(ctx, None)
    }
    /// Export a whole library through the same single file-job slot as item saves.
    pub(super) fn export_library(&mut self, ctx: &Context, export: pcbcraft_engine::library::sources::Export) -> Result<(), String> {
        self.files.start_bundle(ctx, export)
    }
    /// Include unapplied field input in leave/close protection, independently of the project.
    pub(super) fn unsaved(&self) -> bool {
        self.publisher.unconfirmed().is_some()
            || self.documents.values().any(Document::unsaved)
            || self.parts.values().any(crate::part_documents::Document::dirty)
    }
    /// Only one bounded picker/publication owns resources at a time.
    pub(super) fn busy(&self) -> bool {
        self.files.busy() || self.publisher.busy()
    }
    /// Hold the library file slot until the test dismisses the picker.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) fn hold_picker(&mut self) -> impl FnOnce() + use<> {
        let send = self.files.stand_in();
        move || assert!(send.send(Ok(io::Outcome::Cancelled)).is_ok())
    }
    /// Inspection identifies each document and its own revision, never the project revision.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn inspect(&self) -> Value {
        self.inspect_with_remap(self.inspect_remap())
    }
    /// Inspect only current remap authority, without first allocating unrelated editor fields.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn inspect_remap(&self) -> Value {
        self.pin_remap.as_ref().map(remap::Review::inspect).unwrap_or(Value::Null)
    }
    /// Build current editor state with a supplied remap inspection. Prospective capture does not
    /// clone a displaced report merely to overwrite it; all other fields share the normal emitter.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn inspect_with_remap(&self, pin_remap: Value) -> Value {
        let documents: Vec<Value> = self
            .documents
            .iter()
            .map(|(id, doc)| {
                let staged_pin_table = doc.staged_pin_table.as_ref().map(|staged| {
                    json!({
                        "base_revision": staged.plan.base_revision,
                        "pin_count": staged.plan.pins.len(),
                        "unit_count": staged.plan.units.len(),
                    })
                });
                let mut entry = json!({"document":id,"publish_source":doc.publish_source,"opened_from":self.origin(*id).map(|(origin, _)| json!({"reference":origin.reference,"library":origin.key.library,"id":origin.key.id,"revision":origin.key.revision})),"state":doc.session.inspect(),"staged_pin_table":staged_pin_table,"local_target":doc.local_target.as_ref().map(|target|json!({"project":target.project,"part_instance":target.part_instance(),"instances":target.instances,"reference":target.reference,"return_view":target.return_view.0})),"selected":doc.selected,"selection":doc.selection,"pending_fields":doc.pending(),"view":{"ribbon_tab":(["draw","library","view"][doc.ribbon_tab]),"browser":!doc.collapsed[0],"properties":!doc.collapsed[1],"zoom_percent":(doc.camera.zoom()*100.0).round(),"center":doc.camera.center(),"grid_spacing_nm":doc.camera.snap_nm()}});
                if let Some(change) = &doc.last_change
                    && let Some(object) = entry.as_object_mut()
                {
                    object.insert("last_change".into(), json!(change));
                }
                entry
            })
            .collect();
        json!({"part_documents":self.parts.iter().map(|(id, doc)|json!({"document":id,"state":doc.session.inspect(),"pending_fields":doc.pending,"pin_map_review":doc.pin_map_review(),"source":doc.source})).collect::<Vec<_>>(),"active":self.active,"file_operation":self.busy(),"publication":self.publisher.inspect(),"pin_remap":pin_remap,"notice":self.notice,"documents":documents})
    }
    /// Admit a validated item with fresh runtime identity; duplicate portable IDs never replace
    /// unsaved open documents. Opening files and forks use this same ownership boundary.
    fn open(&mut self, item: Item, saved: bool) -> Result<u64, String> {
        self.open_replacing(item, saved, None)
    }
    /// [`Self::open`] for an item that takes the place of the document `replacing`. The caller
    /// closes that document right after this succeeds, so it does not count towards the limit.
    fn open_replacing(&mut self, item: Item, saved: bool, replacing: Option<u64>) -> Result<u64, String> {
        self.admit(Session::new(item, saved)?, replacing)
    }
    /// Show a session as a document, within the limits and unless its item is already open.
    fn admit(&mut self, session: Session, replacing: Option<u64>) -> Result<u64, String> {
        let item = session.snapshot();
        let documents = self.documents.keys().filter(|id| Some(**id) != replacing).count();
        let parts = self.parts.keys().filter(|id| Some(**id) != replacing).count();
        if documents >= 4 || documents + parts >= 8 {
            return Err("Close a library document before opening another (maximum four).".into());
        }
        if self.open_definition_with(&item).is_some() {
            return Err("This library item is already open; its current edits were kept.".into());
        }
        let id = self.next_id.checked_add(1).ok_or("Library document ID limit reached.")?;
        let kind = item.kind;
        let mut camera = crate::canvas_camera::Camera::default();
        camera.set_snap_nm(if kind == Kind::Symbol { 1_270_000 } else { 100_000 });
        camera.request_fit();
        self.documents.insert(
            id,
            Document {
                reference_preview: None,
                user_artwork_paths: None,
                reference_images: Default::default(),
                assembly_label_preview: None,
                session,
                publish_source: None,
                local_target: None,
                local: None,
                origin: None,
                bound_view: None,
                presentations: BTreeMap::new(),
                selected: None,
                selection: Default::default(),
                prototype: None,
                drawing_purpose: pcbcraft_engine::board::definition::GraphicPurpose::Fabrication,
                drawing_stroke_nm: 100_000,
                drawing_fill: Default::default(),
                array_requested: false,
                courtyard_requested: false,
                #[cfg(not(target_arch = "wasm32"))]
                model_requested: None,
                land_pattern_requested: false,
                details_requested: false,
                show_courtyard: true,
                show_pin_types: true,
                selected_vertex: None,
                draft: None,
                staged_pin_table: None,
                camera,
                // A symbol's Pin table finds pins better than the Browser's list of objects (#1438).
                collapsed: [kind == Kind::Symbol, false],
                tool: canvas::Tool::Select,
                ribbon_tab: 0,
                error: None,
                last_change: None,
                navigation_bar: None,
                host_cards: Vec::new(),
                pin_highlight: None,
                covered_cards: Vec::new(),
            },
        );
        self.next_id = id;
        self.focus(Some(id))?;
        self.pending_document = Some(id);
        Ok(id)
    }
    /// Validate and record a dry-run change summary without mutating document state or history.
    fn preview(&mut self, id: u64, revision: u64, action: Action) -> Result<(), String> {
        self.documents.get_mut(&id).ok_or("Unknown library document ID.")?.preview(revision, action)
    }
    /// Whether the active definition can be saved or published: no field waits to be applied and no
    /// file operation runs.
    fn can_save(&self) -> bool {
        self.active.and_then(|id| self.documents.get(&id)).is_some_and(|doc| !doc.pending_any()) && !self.busy()
    }
    /// GUI and MCP edits share this document/revision check and engine transaction path.
    fn edit(&mut self, id: u64, revision: u64, action: Action) -> Result<(), String> {
        self.documents.get_mut(&id).ok_or("Unknown library document ID.")?.execute(revision, action)
    }
    /// Close only an explicitly addressed document. Discard is a conscious user/command choice;
    /// in-flight file owners cannot be destroyed or silently rebound to another document.
    fn close(&mut self, id: u64, discard: bool) -> Result<(), String> {
        if self.parts.contains_key(&id) {
            return self.close_part(id, discard);
        }
        if self.busy() {
            return Err("Finish the library file operation before closing a document.".into());
        }
        let doc = self.documents.get(&id).ok_or("Unknown library document ID.")?;
        if (doc.unsaved() || self.publisher.unconfirmed() == Some(id)) && !discard {
            return Err("Library item has unsaved changes.".into());
        }
        self.documents.remove(&id);
        if self.pin_remap.as_ref().is_some_and(|review| review.document == id) {
            self.pin_remap = None;
        }
        self.publisher.discard(id);
        if self.active == Some(id) {
            self.focus(self.documents.keys().next_back().copied())?;
        }
        Ok(())
    }
    /// File completion affects its captured document and snapshot only. Newer edits remain dirty.
    /// A failed picker open, whether the file was unreadable or the editor refused the item
    /// (already open, too many documents), is also kept for [`Self::take_failed_open`], because
    /// the notice is shown only by library workspaces and the open may have started elsewhere.
    /// The open target survives only for an admitted document still awaiting placement, so a
    /// later save or export error is never mistaken for a failed open.
    pub(super) fn poll(&mut self) {
        let Some(result) = self.files.poll() else { return };
        let picker_open = self.open_target.is_some();
        let admitted = self.pending_document;
        let result = match result {
            Ok(io::Outcome::Opened(item)) => match self.open_definition_with(&item) {
                // The identity is already open: show that document and leave the file unloaded,
                // so its edits, history and view are untouched. The document limits do not apply.
                Some(id) => self.focus(Some(id)).map(|()| {
                    self.pending_document = Some(id);
                    "This library item is already open; switched to it. The file was not loaded.".into()
                }),
                None => self.open(*item, true).map(|_| "Opened library item".into()),
            },
            #[cfg(not(target_arch = "wasm32"))]
            Ok(io::Outcome::Saved(id, snapshot)) => {
                if let Some(doc) = self.documents.get_mut(&id) {
                    doc.session.mark_saved(snapshot);
                }
                Ok("Saved library copy".into())
            }
            Ok(io::Outcome::Exported(notice)) => Ok(notice),
            Ok(io::Outcome::Cancelled) => {
                self.open_target = None;
                return;
            }
            Err(error) => Err(error),
        };
        if self.pending_document == admitted {
            self.open_target = None;
        }
        match &result {
            Err(error) if picker_open => self.failed_open = Some(error.clone()),
            _ => self.notice_written = true,
        }
        self.notice = Some(result.unwrap_or_else(|error| error));
    }
    /// Capture immutable authoring state; unapplied field input must be resolved before saving.
    fn save(&mut self, ctx: &Context, id: u64, export: bool) -> Result<(), String> {
        let doc = self.documents.get(&id).ok_or("Unknown library document ID.")?;
        if doc.pending_any() {
            return Err("Apply or reset the property fields before saving.".into());
        }
        self.files.start(ctx, Some((id, doc.session.snapshot(), export)))
    }
}
impl Document {
    /// Unapplied numeric text participates in close protection even when parsing failed.
    fn pending(&self) -> bool {
        self.draft.as_ref().is_some_and(form::Draft::dirty)
    }
    /// Both committed definition changes and retained form input require a close decision. So does a pin
    /// table staged on a starter that has no edits yet: nothing else holds it, and the starter is clean.
    fn unsaved(&self) -> bool {
        self.session.dirty() || self.pending_any() || self.session.untouched() && self.staged_pin_table.is_some()
    }
    /// Selection cannot discard unfinished fields. Multiple objects retain their stable IDs,
    /// while a single object remains the scalar inspector's target.
    fn select(&mut self, id: Option<u64>) -> Result<(), String> {
        self.select_many(id.into_iter().collect())
    }
    /// Validate a whole selection before changing its primary inspector target or cancelling a tool.
    fn select_many(&mut self, ids: std::collections::BTreeSet<u64>) -> Result<(), String> {
        if ids.iter().any(|id| !self.session.snapshot().objects.contains_key(id)) {
            return Err("Unknown library primitive ID.".into());
        }
        if ids != self.selection {
            if self.pending() {
                let error = "Apply or reset the property fields before changing selection.".to_owned();
                self.error = Some(error.clone());
                return Err(error);
            }
            self.selection = ids;
            self.selected = if self.selection.len() == 1 { self.selection.first().copied() } else { None };
            self.selected_vertex = None;
            self.draft = None;
            self.tool = canvas::Tool::Select;
            self.error = None;
        }
        Ok(())
    }
    /// Validate one transaction without mutating the document, storing its readable change record.
    fn preview(&mut self, revision: u64, action: Action) -> Result<(), String> {
        if self.pending() {
            return Err("Apply or reset the property fields before editing the document.".into());
        }
        let record = self.session.preview(revision, action)?;
        self.last_change = Some(record);
        self.error = None;
        Ok(())
    }
    /// Validate a shared transaction and invalidate cached forms/tools after an effective edit.
    /// Only an unchanged RemapPins transaction preserves UI state; legacy no-op actions still
    /// invalidate their cached forms/tools. Selecting a unit clears primitive selection rather
    /// than treating its existing objects as inserts. Generating a symbol from a pin table
    /// replaces every object with a fresh ID, so it clears primitive and vertex selections in
    /// every pane of the document while preserving other panes' navigation and unapplied fields.
    fn execute(&mut self, revision: u64, action: Action) -> Result<(), String> {
        if self.pending() {
            return Err("Apply or reset the property fields before editing the document.".into());
        }
        let history = matches!(&action, Action::Undo | Action::Redo);
        let replaces_every_object = matches!(&action, Action::GenerateFromPinTable { .. });
        let clears_selection = replaces_every_object || matches!(&action, Action::SelectUnit { .. } | Action::AddUnit { .. });
        let remapping = matches!(&action, Action::RemapPins { .. });
        let transforming = matches!(&action, Action::Transform { .. });
        let previous_selected = self.selected;
        let old = self.session.snapshot();
        let record = self.session.execute_change(revision, action)?;
        let next = self.session.snapshot();
        if remapping && std::sync::Arc::ptr_eq(&old, &next) {
            return Ok(());
        }
        if !remapping {
            self.last_change = Some(record);
        }
        let inserted: std::collections::BTreeSet<_> = next.objects.keys().filter(|id| !old.objects.contains_key(id)).copied().collect();
        self.selection.retain(|id| next.objects.contains_key(id));
        if clears_selection {
            self.selection.clear();
        } else if !inserted.is_empty() {
            self.selection = inserted;
        }
        self.selected = if self.selection.len() == 1 { self.selection.first().copied() } else { None };
        self.draft = None;
        self.tool = canvas::Tool::Select;
        if self.selected.is_some_and(|id| !self.session.snapshot().objects.contains_key(&id)) {
            self.selected = None;
        }
        // A vertex index belongs to the outline it was chosen on, never to a newly selected copy.
        if self.selected != previous_selected {
            self.selected_vertex = None;
        }
        self.remap_selected_vertex_after(&old, transforming);
        if replaces_every_object || history {
            self.reconcile_retained_selections(&next, replaces_every_object);
        }
        self.error = None;
        Ok(())
    }
    /// Carry the chosen courtyard vertex across an edit already applied to the session: keep or
    /// remap it by point identity while the selection is still a closed courtyard outline, and
    /// clear it otherwise. Every path that replaces the selected outline goes through this.
    fn remap_selected_vertex_after(&mut self, old: &Item, preserve_index: bool) {
        use pcbcraft_engine::authoring::courtyard::courtyard_polygon;
        let next = self.session.snapshot();
        if let Some(id) = self.selected
            && let Some((points, _)) = next.objects.get(&id).and_then(courtyard_polygon)
        {
            if let Some(idx) = self.selected_vertex {
                let old_points = old.objects.get(&id).and_then(courtyard_polygon).map(|(pts, _)| pts);
                self.selected_vertex = old_points.and_then(|old_pts| remap_selected_vertex(old_pts, points, idx, preserve_index));
            }
        } else {
            self.selected_vertex = None;
        }
    }
    /// Apply a validated Properties draft as one transaction, then remap the chosen courtyard
    /// vertex exactly as `execute` does, so an inspector Apply never leaves a stale index.
    fn apply_properties(&mut self, revision: u64, action: Action) -> Result<(), String> {
        let transforming = matches!(&action, Action::Transform { .. });
        let old = self.session.snapshot();
        self.session.execute(revision, action)?;
        self.remap_selected_vertex_after(&old, transforming);
        Ok(())
    }
    /// A form retains invalid input and its original revision until Apply or Reset.
    fn properties(&mut self, ui: &mut Ui, expanded: bool) {
        use pcbcraft_chrome::{automation, controls};

        properties::inspector_body(ui);
        let item = self.session.snapshot();
        let view = self.bound_view.map_or(0, |view| view.0);
        let root = format!("definition_properties:{view}");
        if item.kind == Kind::Symbol {
            let mut action = None;
            ui.horizontal(|ui| {
                let label = ui.label("Unit");
                let unit = egui::ComboBox::from_id_salt("symbol_unit")
                    .selected_text(&item.unit)
                    .show_ui(ui, |ui| {
                        for unit in std::iter::once(&item.unit).chain(item.other_units.keys()) {
                            let response = ui.selectable_label(unit == &item.unit, unit);
                            automation::publish(ui, &response, format!("{root}:unit:{unit}"));
                            if response.clicked() && unit != &item.unit {
                                action = Some(Action::SelectUnit { unit: unit.clone() });
                            }
                        }
                    })
                    .response;
                pcbcraft_chrome::shell::keep_dropdown_above(ui, &unit);
                automation::publish(ui, &unit, format!("{root}:unit"));
                unit.labelled_by(label.id);
                if controls::named_button(ui, item.other_units.len() < 31, "Add unit", format!("{root}:add_unit"))
                    .on_hover_text("Add schematic unit")
                    .clicked()
                {
                    let id = (1..=32).map(|n| format!("unit-{n}")).find(|id| id != &item.unit && !item.other_units.contains_key(id));
                    if let Some(unit) = id {
                        action = Some(Action::AddUnit { unit });
                    }
                }
            });
            if let Some(action) = action {
                if self.pending() {
                    self.error = Some("Apply or reset the property fields before changing units.".into());
                } else if let Err(error) = self.execute(self.session.revision(), action) {
                    self.error = Some(error);
                }
            }
        }
        if self.selection.len() > 1 {
            properties::identity(ui, &format!("{} objects", self.selection.len()), &self.session.snapshot().name);
            return;
        }
        if let Some(id) = self.selected
            && item.kind == Kind::Footprint
            && self.courtyard_outline_inspector(ui, id, expanded)
        {
            return;
        }
        if self.draft.as_ref().is_some_and(|draft| draft.revision != self.session.revision()) {
            if self.pending() {
                self.error = Some("The library document changed; reset these fields before applying new edits.".into());
            } else {
                self.draft = None;
                self.error = Some("The library document changed; property fields were refreshed.".into());
            }
        }
        let snapshot = self.session.snapshot();
        let reference_clipped = self.selected.is_none() && self.reference_preview(&snapshot).is_some_and(|(_, trimmed)| trimmed);
        let object = self.selected.map_or_else(|| "definition".to_owned(), |id| id.to_string());
        let scope = format!("{root}:{}:{object}", snapshot.unit);
        let draft = self.draft.get_or_insert_with(|| form::Draft::new(&snapshot, self.selected, self.session.revision()));
        properties::identity(ui, &form::title(draft), &snapshot.name);
        if let Some(error) = &self.error {
            ui.label(shell::error(error));
        }
        draft.show(ui, expanded, reference_clipped, &scope);
        let dirty = draft.dirty();
        if expanded
            && self.selected.is_none()
            && let Some(source) = &snapshot.original_source
        {
            let section = ui.collapsing("Original source", |ui| {
                ui.label(&source.kind);
                ui.add(egui::Label::new(&source.reference).wrap());
                ui.add(egui::Label::new(&source.locator).wrap());
            });
            automation::publish(ui, &section.header_response, format!("{scope}:original_source"));
        }
        if item.kind == Kind::Footprint && self.selected.is_none() {
            ui.add_space(pcbcraft_chrome::Tokens::get().space_8);
            self.courtyard_summary_section(ui);
            ui.add_space(pcbcraft_chrome::Tokens::get().space_8);
            self.land_pattern_summary_section(ui, &scope);
            #[cfg(not(target_arch = "wasm32"))]
            if !expanded {
                self.model_section(ui, &scope);
            }
            ui.add_space(pcbcraft_chrome::Tokens::get().space_4);
        }
        let (mut apply, mut reset) = (false, false);
        ui.horizontal(|ui| {
            apply = controls::named_button(ui, dirty, "Apply", format!("{scope}:apply")).clicked();
            reset = controls::named_button(ui, true, "Reset", format!("{scope}:reset")).clicked();
        });
        if apply {
            if let Some((revision, action_result)) = self.draft.as_ref().map(|d| (d.revision, d.action())) {
                let result = action_result.and_then(|action| self.apply_properties(revision, action));
                match result {
                    Ok(()) => {
                        self.draft = None;
                        self.tool = canvas::Tool::Select;
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error),
                }
            }
        } else if reset {
            self.draft = None;
            self.error = None;
        }
    }
    /// Match project Browser row metrics, selection and disclosure behavior. Primitive identities
    /// stay stable while their electrical numbers change; folding never changes the definition.
    fn browser(&mut self, ui: &mut Ui) {
        use pcbcraft_chrome::workspace::{TreeIcon, TreeRow, browser_row};
        let item = self.session.snapshot();
        let scope = format!("definition_browser:{}:{}", self.bound_view.map_or(0, |view| view.0), item.unit);
        let fold_id = ui.make_persistent_id("definition_browser");
        let open = ui.ctx().data(|data| data.get_temp::<bool>(fold_id).unwrap_or(true));
        let root = browser_row(
            ui,
            fold_id,
            &TreeRow {
                depth: 0,
                fold: Some(open),
                icon: Some(if item.kind == Kind::Symbol { TreeIcon::Sheet } else { TreeIcon::Board }),
                label: "Definition",
                accessibility_label: None,
                tip: "",
                selected: self.selection.is_empty(),
            },
            Some(scope.clone()),
        );
        if root.fold {
            ui.ctx().data_mut(|data| data.insert_temp(fold_id, !open));
        }
        if root.clicked {
            let _ = self.select(None);
        }
        if !open {
            return;
        }
        for (object_id, primitive) in browser_objects(&item) {
            let label = format!("{} · {}", canvas::name(primitive), object_id);
            let row = TreeRow {
                depth: 1,
                fold: None,
                icon: Some(TreeIcon::Tool(canvas::browser_icon(primitive))),
                label: &label,
                accessibility_label: None,
                tip: "",
                selected: self.selection.contains(&object_id),
            };
            let response =
                browser_row(ui, ui.make_persistent_id(("definition_primitive", object_id)), &row, Some(format!("{scope}:object:{object_id}")));
            if response.clicked {
                let mut selection = if ui.input(|i| i.modifiers.shift || i.modifiers.command) { self.selection.clone() } else { Default::default() };
                if !selection.insert(object_id) {
                    selection.remove(&object_id);
                }
                let _ = self.select_many(selection);
            }
        }
    }
    /// Compose cards and canvas from shared chrome while retaining a document-local camera.
    /// `grid` is the opacity and style the canvas paints its grid with.
    #[allow(clippy::too_many_arguments)]
    fn show(
        &mut self,
        ui: &mut Ui,
        navigation: Navigation,
        grid: (u8, pcbcraft_chrome::grid::Style),
        active: bool,
        properties_modal: bool,
        panel: &mut pcbcraft_chrome::workspace::panels::Panel,
        nav_toggle: &mut crate::nav_mode::NavToggleState,
        keymap: &crate::keymap::Keymap,
        hatch_unconfirmed_previews: bool,
    ) -> bool {
        let mut expanded = false;
        self.collapsed = authoring::workspace(ui, self.collapsed, panel, |ui, region| match region {
            authoring::Region::Browser => self.browser(ui),
            authoring::Region::Properties => {
                let mut draw = |ui: &mut Ui| {
                    self.properties(ui, false);
                    let view = self.bound_view.map_or(0, |view| view.0);
                    pcbcraft_chrome::controls::named_button(ui, true, "More properties…", format!("definition_properties:{view}:more")).clicked()
                };
                expanded = if properties_modal { pcbcraft_chrome::automation::without_targets(&ui.ctx().clone(), || draw(ui)) } else { draw(ui) };
            }
            authoring::Region::Canvas { area, covered } => {
                self.canvas(ui, area, covered, navigation, grid, active, nav_toggle, keymap, hatch_unconfirmed_previews)
            }
        });
        expanded || std::mem::take(&mut self.details_requested)
    }
}
impl PcbApp {
    /// Create a definition document without requiring or modifying a project.
    pub(super) fn new_library_item(&mut self, kind: Kind) {
        self.message = self.create_library_definition(&Context::default(), kind).err();
    }

    fn create_library_definition(&mut self, ctx: &Context, kind: Kind) -> Result<(), String> {
        let preferred = self.preferred_library_source();
        let local = self.new_import_draft();
        let document = self.library_editors.open(Item::new(kind)?, false)?;
        self.library_editors.suggest_destination(document, preferred);
        if let Some(doc) = self.library_editors.documents.get_mut(&document) {
            doc.local = local;
        }
        self.place_library_document(ctx, document, pcbcraft_chrome::workspace::Placement::Here)
    }

    /// Resolve the selected placement's exact definition for both the command and its ribbon action.
    pub(crate) fn selected_footprint_definition<'a>(
        &self,
        project: &'a pcbcraft_engine::Project,
    ) -> Result<&'a pcbcraft_engine::board::definition::FootprintDefinition, String> {
        let selected = &self.views.active.board.selection;
        let Some(id) = selected.iter().next().filter(|_| selected.len() == 1) else {
            return Err("Select one footprint to edit a copy.".into());
        };
        let target = self.views.active.board.target.or_else(|| project.board_target()).ok_or("Open a physical board first.")?;
        let board = project.board_view(target).ok_or("Open a physical board first.")?;
        board.footprint_definition(id).ok_or_else(|| "This selection has no pinned physical definition.".into())
    }

    /// Fork the actual focused selection under a fresh identity; highlights grant no edit authority.
    /// Layout's Edit copy retains the linked part instance, exact source footprint and return pane
    /// for Apply to part instance. The schematic's Edit copy (Edit Symbol in This Project…) retains
    /// every selected part instance, which must share one symbol, the exact source symbol and the
    /// return pane. Board-only footprint copies have no local target and cannot be applied.
    pub(super) fn fork_library_selection(&mut self, kind: Kind) -> Result<(), String> {
        if self.views.active.definition.is_some()
            || !matches!(
                (kind, self.views.active.workspace),
                (Kind::Symbol, crate::Workspace::Schematic) | (Kind::Footprint, crate::Workspace::Board)
            )
        {
            return Err("Return to the matching project workspace and select an item before editing a copy.".into());
        }
        let project = self.views.active.snapshot(&self.session).ok_or("Open a project first.")?;
        let return_view = self.views.active.id();
        let (item, local_target) = match kind {
            Kind::Symbol => {
                let selected = &self.views.active.schematic.selection.symbols;
                if selected.is_empty() {
                    return Err("Select a symbol to edit a copy.".into());
                }
                let placements: Vec<_> = project.symbols().iter().filter(|symbol| selected.contains(&symbol.id())).collect();
                let first = placements.first().filter(|_| placements.len() == selected.len()).ok_or("Selected symbol no longer exists.")?;
                let definition = first.definition.clone();
                if placements.iter().any(|placement| placement.definition != definition) {
                    return Err("Select symbols that share one symbol to edit them in this project.".into());
                }
                let (mut instances, mut references) = (Vec::new(), Vec::new());
                for component in placements.iter().filter_map(|placement| project.component(placement)) {
                    if !instances.contains(&component.id()) {
                        instances.push(component.id());
                        references.push(component.reference().to_owned());
                    }
                }
                let target = (!instances.is_empty()).then(|| LocalTarget {
                    project: project.id(),
                    opening: self.session.history_root_revision(),
                    instances,
                    reference: references.join(", "),
                    source: pcbcraft_engine::library::sources::Key {
                        library: definition.library.clone(),
                        kind: pcbcraft_engine::library::sources::Kind::Symbol,
                        id: definition.id.clone(),
                        revision: definition.revision(),
                    },
                    return_view,
                });
                (Item::from_symbol(&definition)?, target)
            }
            Kind::Footprint => {
                let definition = self.selected_footprint_definition(&project)?;
                let target = self.views.active.board.target.or_else(|| project.board_target()).and_then(|target| {
                    let id = self.views.active.board.selection.iter().next()?;
                    let footprint = project.board_view(target)?.footprint(id)?;
                    live_instance(&project, &footprint.component).then(|| LocalTarget {
                        project: project.id(),
                        opening: self.session.history_root_revision(),
                        instances: vec![footprint.component],
                        reference: footprint.reference.into_owned(),
                        source: pcbcraft_engine::library::sources::Key {
                            library: definition.library.clone(),
                            kind: pcbcraft_engine::library::sources::Kind::Footprint,
                            id: definition.id.clone(),
                            revision: definition.revision,
                        },
                        return_view,
                    })
                });
                (Item::from_footprint(definition)?, target)
            }
        };
        let id = self.library_editors.open(item, false)?;
        if let Some(target) = local_target
            && let Some(doc) = self.library_editors.documents.get_mut(&id)
        {
            doc.local_target = Some(target);
        }
        self.place_library_document(&Context::default(), id, pcbcraft_chrome::workspace::Placement::Here)
    }
    /// Resolve the Layout destination for applying a forked footprint draft before committing.
    fn local_footprint_return_destination(&self, document: u64, return_view: crate::ViewId) -> Option<(crate::editor_layout::HostId, crate::ViewId)> {
        self.local_return_destination(document, return_view, crate::Workspace::Board)
    }

    /// Resolve the `workspace` destination for applying a forked draft before committing.
    /// Keeps the original pane and its camera when it still exists; otherwise falls back to a
    /// surviving pane of that workspace, a surviving pane showing this draft, or a surviving focused pane.
    fn local_return_destination(
        &self,
        document: u64,
        return_view: crate::ViewId,
        workspace: crate::Workspace,
    ) -> Option<(crate::editor_layout::HostId, crate::ViewId)> {
        if let Some(host) = self.views.owner(return_view) {
            return Some((host, return_view));
        }
        let mut host_order = Vec::with_capacity(self.views.hosts.len());
        for host in [self.views.host, self.views.main].into_iter().chain(self.views.hosts.keys().copied()) {
            if !host_order.contains(&host) && self.views.hosts.contains_key(&host) {
                host_order.push(host);
            }
        }
        let views_in = |host: crate::editor_layout::HostId| {
            let layout = &self.views.hosts[&host].layout;
            let mut views = layout.visible_views();
            for view in layout.views() {
                if !views.contains(&view) {
                    views.push(view);
                }
            }
            views
        };
        for &host in &host_order {
            if let Some(view) = views_in(host)
                .into_iter()
                .find(|&view| self.views.view(view).is_some_and(|editor| editor.workspace == workspace && !editor.auxiliary()))
            {
                return Some((host, view));
            }
        }
        for &host in &host_order {
            if let Some(view) =
                views_in(host).into_iter().find(|&view| self.views.view(view).is_some_and(|editor| editor.definition == Some(document)))
            {
                return Some((host, view));
            }
        }
        for &host in &host_order {
            let focused = self.views.hosts[&host].focused;
            if self.views.owner(focused) == Some(host) {
                return Some((host, focused));
            }
            if let Some(first) = views_in(host).into_iter().next() {
                return Some((host, first));
            }
        }
        None
    }

    /// The menu and ribbon must not offer an action that would discard this draft's publication
    /// recovery. Recheck the active document for each control because focus can change mid-frame.
    fn can_apply_local_footprint(&self, id: u64) -> bool {
        let command = pcbcraft_engine::library::sources::APPLY_LOCAL_FOOTPRINT;
        !self.library_editors.busy()
            && self.library_editors.publisher.unconfirmed() != Some(id)
            && self.session.available(command)
            && self.session.scope().admits(command)
            && self.library_editors.documents.get(&id).is_some_and(|doc| {
                !doc.pending_any()
                    && doc.session.snapshot().kind == Kind::Footprint
                    && doc.local_target.as_ref().is_some_and(|target| {
                        target.opening == self.session.history_root_revision()
                            && self
                                .session
                                .project()
                                .is_some_and(|project| project.id() == target.project && live_instance(project, target.part_instance()))
                    })
            })
    }

    /// Whether the active draft can apply to its part instances now: a footprint draft as
    /// [`Self::can_apply_local_footprint`] decides, or a symbol draft forked from the schematic
    /// whose part instances all still exist in the same opened project.
    fn can_apply_local(&self, id: u64) -> bool {
        let command = pcbcraft_engine::library::sources::APPLY_LOCAL_SYMBOL;
        self.can_apply_local_footprint(id)
            || (!self.library_editors.busy()
                && self.library_editors.publisher.unconfirmed() != Some(id)
                && self.session.available(command)
                && self.session.scope().admits(command)
                && self.library_editors.documents.get(&id).is_some_and(|doc| {
                    !doc.pending_any()
                        && doc.session.snapshot().kind == Kind::Symbol
                        && doc.local_target.as_ref().is_some_and(|target| {
                            target.opening == self.session.history_root_revision()
                                && self.session.project().is_some_and(|project| {
                                    project.id() == target.project && target.instances.iter().all(|instance| live_instance(project, instance))
                                })
                        })
                }))
    }

    /// Apply the active draft to the part instances it was forked from, by its kind.
    pub(super) fn apply_local_document(&mut self, ctx: &Context, id: u64, expected_revision: Option<u64>) -> Result<(), String> {
        let kind = self.library_editors.documents.get(&id).ok_or("Unknown library document ID.")?.session.snapshot().kind;
        match kind {
            Kind::Footprint => self.apply_local_footprint_document(ctx, id, expected_revision),
            Kind::Symbol => self.apply_local_symbol_document(ctx, id, expected_revision),
        }
    }

    /// Apply a schematic-forked symbol draft to its part instances in one project undo step, then
    /// leave Home and return to the schematic, even in a detached window. The engine refuses a
    /// draft whose instances no longer share its source symbol, or one that changes connections,
    /// and leaves both the project and the draft unchanged.
    pub(super) fn apply_local_symbol_document(&mut self, ctx: &Context, id: u64, expected_revision: Option<u64>) -> Result<(), String> {
        if !matches!(self.dialog, Dialog::None) {
            return Err("Finish the active dialog before applying a Project-only symbol variant.".into());
        }
        if self.library_editors.busy()
            || self.files.busy()
            || self.project_action_pending()
            || self.library_sources.mutating()
            || self.library_sources.installing()
        {
            return Err("Finish the active file or library operation before applying a Project-only symbol variant.".into());
        }
        let doc = self.library_editors.documents.get(&id).ok_or("Unknown library document ID.")?;
        if self.library_editors.publisher.unconfirmed() == Some(id) {
            return Err("Publish again to verify the captured publication before applying to the part instance.".into());
        }
        if doc.pending_any() {
            return Err("Apply or reset property fields before applying to the part instance.".into());
        }
        if let Some(expected) = expected_revision
            && doc.session.revision() != expected
        {
            return Err("Library document changed; inspect its current revision before applying.".into());
        }
        if doc.session.snapshot().kind != Kind::Symbol {
            return Err("Only symbol documents can be applied as a Project-only symbol variant.".into());
        }
        let target = doc
            .local_target
            .clone()
            .filter(|target| target.source.kind == pcbcraft_engine::library::sources::Kind::Symbol)
            .ok_or("Use Edit Symbol in This Project… on a placed symbol before applying a Project-only variant.")?;
        let project = self.session.project().ok_or("Open the original project before applying this Project-only symbol variant.")?;
        if project.id() != target.project || self.session.history_root_revision() != target.opening {
            return Err("The project was replaced or reopened. Use Edit Symbol in This Project… again in the current project.".into());
        }
        let (host, return_view) = self
            .local_return_destination(id, target.return_view, crate::Workspace::Schematic)
            .ok_or("No open editor pane is available to return to the schematic.")?;
        let item = serde_json::to_value(doc.session.snapshot().as_ref()).map_err(|error| error.to_string())?;
        let revision = self.session.revision();
        let params = json!({"instances": target.instances, "item": item, "expected_revision": revision});
        #[cfg(not(target_arch = "wasm32"))]
        let started = std::time::Instant::now();
        let applied = self.session.execute(pcbcraft_engine::library::sources::APPLY_LOCAL_SYMBOL, &params).map_err(|error| error.to_string())?;
        #[cfg(not(target_arch = "wasm32"))]
        if self.session.revision() != revision {
            self.autosave.command_took(started.elapsed());
        }
        let references: Vec<&str> = applied["instances"].as_array().into_iter().flatten().filter_map(|row| row["reference"].as_str()).collect();
        let reference = if references.is_empty() { target.reference.clone() } else { references.join(", ") };
        let _ = self.library_editors.close(id, true);
        self.library_editors.notice = None;
        let previous = self.views.host;
        self.bind_editor_host(host);
        self.activate_editor(ctx, return_view);
        if self.views.active.id() == return_view {
            self.views.active.switch(crate::Workspace::Schematic, &self.session);
            self.views.active.release_input();
        }
        self.home = false;
        self.bind_editor_host(previous);
        if host != previous {
            ctx.send_viewport_cmd_to(crate::editor_windows::viewport(host), egui::ViewportCommand::Focus);
        }
        self.views.sync(&self.session);
        self.sync_library_focus();
        self.sync_library_bindings();
        self.message = Some(format!("Applied Project-only symbol variant to {reference}."));
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Apply a layout-forked footprint draft in one project undo step, then leave Home and return
    /// to Layout, even in a detached window. Keep drafts with unconfirmed publications open for
    /// verification. On desktop, report the committed edit's duration to recovery scheduling.
    pub(super) fn apply_local_footprint_document(&mut self, ctx: &Context, id: u64, expected_revision: Option<u64>) -> Result<(), String> {
        self.review_local_footprint(ctx, id, expected_revision, None)
    }

    pub(super) fn loose_end_dialog(&mut self, ctx: &Context, review: LooseEndReview) {
        let (mut apply, mut cancel) = (false, false);
        let dismissed = shell::dialog(ctx, "local_footprint", "Review loose ends", |ui| {
            ui.label("These connections will be lost. The copper will not move with the pads.");
            egui::ScrollArea::both().max_height(300.).show(ui, |ui| {
                for row in &review.rows {
                    ui.label(row);
                }
            });
            ui.horizontal(|ui| {
                apply =
                    pcbcraft_chrome::controls::named_button(ui, true, "Apply anyway", crate::dialog_target!("local_footprint", "apply")).clicked();
                cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", crate::dialog_target!("local_footprint", "cancel")).clicked();
            });
        });
        if apply {
            if let Err(error) = self.review_local_footprint(ctx, review.document, Some(review.draft_revision), Some(&review)) {
                self.message = Some(error);
            }
        } else if !(cancel || dismissed) {
            self.dialog = Dialog::LocalFootprint(review);
        }
    }

    fn review_local_footprint(
        &mut self,
        ctx: &Context,
        id: u64,
        expected_revision: Option<u64>,
        confirmed: Option<&LooseEndReview>,
    ) -> Result<(), String> {
        if !matches!(self.dialog, Dialog::None) {
            return Err("Finish the active dialog before applying a local footprint variant.".into());
        }
        if self.library_editors.busy()
            || self.files.busy()
            || self.project_action_pending()
            || self.library_sources.mutating()
            || self.library_sources.installing()
        {
            return Err("Finish the active file or library operation before applying a local footprint variant.".into());
        }
        let doc = self.library_editors.documents.get(&id).ok_or("Unknown library document ID.")?;
        if self.library_editors.publisher.unconfirmed() == Some(id) {
            return Err("Publish again to verify the captured publication before applying to the part instance.".into());
        }
        if doc.pending_any() {
            return Err("Apply or reset property fields before applying to the part instance.".into());
        }
        if let Some(expected) = expected_revision
            && doc.session.revision() != expected
        {
            return Err("Library document changed; inspect its current revision before applying.".into());
        }
        if doc.session.snapshot().kind != Kind::Footprint {
            return Err("Only footprint documents can be applied to a part instance.".into());
        }
        let target = doc.local_target.clone().ok_or("Fork a footprint from the layout with Edit copy before applying a local variant.")?;
        let project = self.session.project().ok_or("Open the original project before applying this local footprint variant.")?;
        if project.id() != target.project || self.session.history_root_revision() != target.opening {
            return Err("The project was replaced or reopened. Use Edit copy again in the current project.".into());
        }
        let current_footprint = project.footprint_assignments().into_iter().find_map(|assignment| {
            if assignment["component"].as_str() != Some(target.part_instance()) {
                return None;
            }
            Some(pcbcraft_engine::library::sources::Key {
                library: assignment["library"].as_str()?.to_owned(),
                kind: pcbcraft_engine::library::sources::Kind::Footprint,
                id: assignment["definition"].as_str()?.to_owned(),
                revision: u32::try_from(assignment["definition_revision"].as_u64()?).ok()?,
            })
        });
        if current_footprint.as_ref() != Some(&target.source) {
            return Err("This footprint draft is stale because the part instance's footprint changed; fork the current footprint again.".into());
        }
        let (host, return_view) = self
            .local_footprint_return_destination(id, target.return_view)
            .ok_or("No open editor pane is available to return to the board layout.")?;
        let item = serde_json::to_value(doc.session.snapshot().as_ref()).map_err(|error| error.to_string())?;
        let revision = self.session.revision();
        let params = json!({
            "part_instance": target.part_instance(),
            "item": item,
            "expected_revision": revision,
        });
        let preview = self.session.execute(pcbcraft_engine::library::sources::PREVIEW_LOCAL_FOOTPRINT, &params).map_err(|error| error.to_string())?;
        let mut rows = Vec::new();
        for pad in preview["delta"]["pads"].as_array().into_iter().flatten() {
            for end in pad["loose_ends"].as_array().into_iter().flatten() {
                rows.push(format!(
                    "Pad {}: {} {} at ({}, {}) nm",
                    pad["number"].as_str().unwrap_or_default(),
                    end["kind"].as_str().unwrap_or_default(),
                    end["id"].as_str().unwrap_or_default(),
                    end["at"]["x_nm"],
                    end["at"]["y_nm"]
                ));
            }
        }
        if let Some(review) = confirmed {
            if revision != review.project_revision || rows != review.rows {
                return Err("The project changed. Apply again to review the current connections.".into());
            }
        } else if !rows.is_empty() {
            // Window commands supply a draft revision but cannot confirm an interactive review.
            if expected_revision.is_some() {
                return Err("Review loose ends in the Footprint Editor using Apply to part instance before committing this edit.".into());
            }
            self.dialog =
                Dialog::LocalFootprint(LooseEndReview { document: id, draft_revision: doc.session.revision(), project_revision: revision, rows });
            self.repaint_editors(ctx);
            return Ok(());
        }
        #[cfg(not(target_arch = "wasm32"))]
        let started = std::time::Instant::now();
        let applied = self.session.execute(pcbcraft_engine::library::sources::APPLY_LOCAL_FOOTPRINT, &params).map_err(|error| error.to_string())?;
        #[cfg(not(target_arch = "wasm32"))]
        if self.session.revision() != revision {
            self.autosave.command_took(started.elapsed());
        }
        let reference = applied["reference"].as_str().unwrap_or(&target.reference);
        let _ = self.library_editors.close(id, true);
        self.library_editors.notice = None;
        let previous = self.views.host;
        self.bind_editor_host(host);
        self.activate_editor(ctx, return_view);
        if self.views.active.id() == return_view {
            self.views.active.switch(crate::Workspace::Board, &self.session);
            self.views.active.release_input();
        }
        self.home = false;
        self.bind_editor_host(previous);
        if host != previous {
            ctx.send_viewport_cmd_to(crate::editor_windows::viewport(host), egui::ViewportCommand::Focus);
        }
        self.views.sync(&self.session);
        self.sync_library_focus();
        self.sync_library_bindings();
        self.message = Some(format!("Applied Project-only footprint variant to {reference}."));
        self.repaint_editors(ctx);
        Ok(())
    }
    /// Whether the definition editor of the bound host takes commands now.
    fn library_actions_enabled(&self) -> bool {
        matches!(self.dialog, Dialog::None)
            && !self.files.busy()
            && !self.project_action_pending()
            && !self.library_sources.mutating()
            && !self.library_sources.installing()
            && (self.views.host == self.views.main || !self.home)
    }
    /// Whether the Save button of the focused definition is on, for the menu bar's Save entry.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn library_save_available(&self) -> bool {
        self.library_actions_enabled() && self.library_editors.can_save()
    }
    /// Draw authoring chrome for the focused definition and share the host's mixed pane layout.
    /// Show a modal here when this window owns it.
    pub(super) fn library_frame(&mut self, ui: &mut Ui, integrated: bool) -> egui::Rect {
        let ctx = ui.ctx().clone();
        self.sync_library_focus();
        let main = self.views.host == self.views.main;
        // Actions these editors never dispatch (#418) are ignored by every modifier-tolerant
        // dispatch below, so their exact bindings never block an active action's fallback.
        let inactive = crate::keymap::inactive_in_definition_editors();
        #[cfg(not(target_arch = "wasm32"))]
        let assistant_keys = main && self.assistant_shortcuts(&ctx, &inactive);
        #[cfg(target_arch = "wasm32")]
        let assistant_keys = false;
        let enabled = self.library_actions_enabled();
        let active = self.library_editors.active;
        let available = active.and_then(|id| self.library_editors.documents.get(&id));
        let local = available.is_some_and(|doc| doc.local.is_some());
        let can_save = self.library_editors.can_save();
        let can_apply_local = active.is_some_and(|id| self.can_apply_local(id));
        let can_undo = available.is_some_and(|doc| !doc.pending() && doc.session.can_undo());
        let can_redo = available.is_some_and(|doc| !doc.pending() && doc.session.can_redo());
        let title = active.and_then(|id| {
            self.library_editors.documents.get(&id).map(|doc| (doc.session.snapshot().name.clone(), self.library_editors.document_unsaved(id)))
        });
        let tabs: Vec<_> = self
            .library_editors
            .documents
            .iter()
            .filter(|(_, doc)| Some(doc.session.snapshot().kind) == self.library_editors.active_kind())
            .map(|(id, doc)| (*id, format!("{}{}", doc.session.snapshot().name, if self.library_editors.document_unsaved(*id) { " *" } else { "" })))
            .collect();
        enum Intent {
            Home,
            Open,
            Save(bool),
            Publish,
            ApplyLocal,
            Copy,
            Remap,
            PinTable,
            LandPattern,
            PinList,
            Undo,
            Redo,
            Focus(u64),
            Close,
            Quit,
        }
        let intents = std::cell::RefCell::new(Vec::new());
        let mut picked = crate::Utilities::default();
        let assistant = self.assistant_toolbar();
        let update = self.update_version_owned();
        let preferences_shortcut = self.keymap.display_or_empty(crate::keymap::FILE_PREFERENCES);
        let assistant_shortcut = self.keymap.display_or_empty(crate::keymap::ASSISTANT_TOGGLE);
        // The quick actions show the same keymap entries the dispatch below consumes.
        let publish_shortcut = self.keymap.display_or_empty(crate::keymap::FILE_SAVE);
        let undo_shortcut = self.keymap.display_or_empty(crate::keymap::EDIT_UNDO);
        let redo_shortcut = self.keymap.display_or_empty(crate::keymap::EDIT_REDO);
        let draw_views = self.view_controls();
        let mut strip = None;
        shell::app_bar(
            ui,
            title.as_ref().map(|(name, dirty)| (name.as_str(), *dirty)),
            integrated,
            enabled,
            |ui| {
                if menu::quick_action(ui, MenuIcon::Home, "Home", "", true).clicked() {
                    intents.borrow_mut().push(Intent::Home);
                }
            },
            |ui| {
                menu::file(ui, |ui| {
                    if pcbcraft_chrome::MenuItem::new("Open Library Item…")
                        .named("definition_file:open")
                        .enabled(!self.library_editors.busy())
                        .show(ui)
                    {
                        intents.borrow_mut().push(Intent::Open);
                    }
                    if pcbcraft_chrome::MenuItem::new(if IN_BROWSER { "Download Library Item…" } else { "Save Library Copy…" })
                        .named("definition_file:save_copy")
                        .enabled(can_save)
                        .show_response(ui)
                        .on_hover_text("Save an unfinished draft file; this does not publish it to the catalog.")
                        .clicked()
                    {
                        intents.borrow_mut().push(Intent::Save(false));
                    }
                    if pcbcraft_chrome::MenuItem::new("Export Native Definition…").named("definition_file:export").enabled(can_save).show(ui) {
                        intents.borrow_mut().push(Intent::Save(true));
                    }
                    if pcbcraft_chrome::MenuItem::new("Close Library Item").named("definition_file:close").show(ui) {
                        intents.borrow_mut().push(Intent::Close);
                    }
                    if !IN_BROWSER && pcbcraft_chrome::MenuItem::new("Quit").named("definition_file:quit").show(ui) {
                        intents.borrow_mut().push(Intent::Quit);
                    }
                });
                menu::library(ui, |ui| {
                    if self.library_editors.active_kind() == Some(Kind::Symbol) {
                        if pcbcraft_chrome::MenuItem::new("Pin table…").named("definition_library:pin_list").enabled(can_save).show(ui) {
                            intents.borrow_mut().push(Intent::PinList);
                        }
                        if pcbcraft_chrome::MenuItem::new("Preview pin table…").named("definition_library:pin_table").enabled(can_save).show(ui) {
                            intents.borrow_mut().push(Intent::PinTable);
                        }
                        if pcbcraft_chrome::MenuItem::new("Remap pins…").named("definition_library:remap").enabled(can_save).show(ui) {
                            intents.borrow_mut().push(Intent::Remap);
                        }
                    }
                    if self.library_editors.active_kind() == Some(Kind::Footprint) {
                        if pcbcraft_chrome::MenuItem::new("Check land pattern…").named("definition_library:land_pattern").enabled(can_save).show(ui)
                        {
                            intents.borrow_mut().push(Intent::LandPattern);
                        }
                        if pcbcraft_chrome::MenuItem::new("Apply to part instance")
                            .named("definition_library:apply_local_footprint")
                            .enabled(can_apply_local)
                            .show(ui)
                        {
                            intents.borrow_mut().push(Intent::ApplyLocal);
                        }
                    }
                    if self.library_editors.active_kind() == Some(Kind::Symbol)
                        && pcbcraft_chrome::MenuItem::new("Apply to part instance")
                            .named("definition_library:apply_local_symbol")
                            .enabled(can_apply_local)
                            .show(ui)
                    {
                        intents.borrow_mut().push(Intent::ApplyLocal);
                    }
                    if pcbcraft_chrome::MenuItem::new(if local { "Save to project" } else { "Publish…" })
                        .named("definition_library:publish")
                        .enabled(can_save && !IN_BROWSER)
                        .show(ui)
                    {
                        intents.borrow_mut().push(Intent::Publish);
                    }
                    if pcbcraft_chrome::MenuItem::new("Edit copy").named("definition_library:edit_copy").enabled(can_save).show(ui) {
                        intents.borrow_mut().push(Intent::Copy);
                    }
                });
                if menu::quick_action(
                    ui,
                    MenuIcon::Save,
                    if IN_BROWSER {
                        "Download Library Item"
                    } else if local {
                        "Save to project"
                    } else {
                        "Publish Library Item"
                    },
                    &publish_shortcut,
                    can_save,
                )
                .clicked()
                {
                    intents.borrow_mut().push(if IN_BROWSER { Intent::Save(false) } else { Intent::Publish });
                }
                for (icon, label, shortcut, intent, available) in [
                    (MenuIcon::Undo, "Undo Library Edit", &undo_shortcut, Intent::Undo, can_undo),
                    (MenuIcon::Redo, "Redo Library Edit", &redo_shortcut, Intent::Redo, can_redo),
                ] {
                    if menu::quick_action(ui, icon, label, shortcut, available).clicked() {
                        intents.borrow_mut().push(intent);
                    }
                }
            },
            |ui| {
                if tabs.len() > 1 {
                    let response =
                        pcbcraft_chrome::controls::Choice::from_id_salt("library_documents").selected_text("Documents").show_ui(ui, |ui| {
                            for (id, name) in &tabs {
                                let response = ui.selectable_label(active == Some(*id), name);
                                pcbcraft_chrome::automation::publish(ui, &response, format!("definition_file:documents:{id}"));
                                if response.clicked() {
                                    intents.borrow_mut().push(Intent::Focus(*id));
                                }
                            }
                        });
                    pcbcraft_chrome::automation::publish(ui, &response.response, "definition_file:documents");
                }
                strip = draw_views(ui);
            },
            |ui, width| picked = crate::utilities(ui, width, assistant, update.as_deref(), &preferences_shortcut, &assistant_shortcut),
        );
        if let Some(action) = strip {
            self.strip_action(ui.ctx(), action);
        }
        self.apply_utilities(&ctx, picked);
        // Like the project workspaces, Assistant focus withholds editing keys but not Preferences.
        let shortcut_focus = || !ctx.egui_wants_keyboard_input() || pcbcraft_chrome::workspace::browser_has_keyboard_focus(&ctx);
        if enabled && shortcut_focus() && self.keymap.consume_ignoring(&ctx, crate::keymap::FILE_PREFERENCES, &inactive) {
            self.open_preferences();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if enabled && shortcut_focus() && self.keymap.consume_ignoring(&ctx, crate::keymap::FILE_COMMAND_SEARCH, &inactive) {
            self.open_command_search(&ctx);
        }
        if enabled && !assistant_keys && shortcut_focus() {
            // Preserve #418's Shift+Save Publish alias: Save As, Open and the other actions these
            // editors never dispatch are ignored, so extra Shift on FILE_SAVE's chord still reaches
            // Publish unless an action active here is bound to it.
            if self.keymap.consume_ignoring(&ctx, crate::keymap::FILE_SAVE, &inactive) {
                intents.borrow_mut().push(if IN_BROWSER { Intent::Save(false) } else { Intent::Publish });
            }
            // Check Redo before Undo so a shifted Redo chord (Ctrl+Shift+Z) wins over Undo.
            let redo = self.keymap.consume_ignoring(&ctx, crate::keymap::EDIT_REDO, &inactive);
            if self.keymap.consume_ignoring(&ctx, crate::keymap::EDIT_UNDO, &inactive) {
                intents.borrow_mut().push(Intent::Undo);
            }
            if redo || self.keymap.consume_ignoring(&ctx, crate::keymap::EDIT_REDO, &inactive) {
                intents.borrow_mut().push(Intent::Redo);
            }
            if !IN_BROWSER && self.keymap.consume_ignoring(&ctx, crate::keymap::FILE_QUIT, &inactive) {
                self.begin_project_close(&ctx);
            }
        }
        // Menu entries whose shortcut the person cleared run like the shortcuts above. Each intent
        // checks what it needs when it runs, since an Undo may make a Redo after it available.
        #[cfg(any(target_os = "macos", test))]
        for action in std::mem::take(&mut self.menu_unbound) {
            let intent = match action {
                crate::keymap::FILE_SAVE => Intent::Publish,
                crate::keymap::EDIT_UNDO => Intent::Undo,
                crate::keymap::EDIT_REDO => Intent::Redo,
                _ => continue,
            };
            if enabled {
                intents.borrow_mut().push(intent);
            }
        }
        for intent in intents.into_inner() {
            // A strip action or an earlier Documents choice may have changed focus this frame.
            let active = self.library_editors.active;
            // Every intent is a user's menu choice or shortcut; it replaces older messages.
            self.message = None;
            self.library_editors.notice = None;
            let result = match intent {
                Intent::Home => {
                    let _ = self.library_editors.focus(None);
                    self.show_home();
                    Ok(())
                }
                Intent::Open => self.open_library_picker(&ctx),
                Intent::Publish => active.ok_or("No active library item.".into()).and_then(|id| self.begin_library_publish(id)),
                Intent::ApplyLocal => active.ok_or("No active library item.".into()).and_then(|id| self.apply_local_document(&ctx, id, None)),
                Intent::Copy => active.ok_or("No active library item.".into()).and_then(|id| self.copy_library_document(&ctx, id)),
                Intent::Remap => active.ok_or("No active library item.".into()).and_then(|id| self.begin_library_pin_remap(id)),
                Intent::PinTable => active.ok_or("No active library item.".into()).and_then(|id| self.begin_library_pin_table(id)),
                Intent::LandPattern => active.ok_or("No active library item.".into()).and_then(|id| self.begin_library_land_pattern(id)),
                Intent::PinList => active.ok_or("No active library item.".into()).and_then(|id| self.begin_library_pin_list(id)),
                Intent::Save(export) => active.ok_or("No active library item.".into()).and_then(|id| self.library_editors.save(&ctx, id, export)),
                // Undo earlier in this frame may have made Redo available. An empty history stays silent.
                Intent::Redo if !active.and_then(|id| self.library_editors.documents.get(&id)).is_some_and(|doc| doc.session.can_redo()) => Ok(()),
                history @ (Intent::Undo | Intent::Redo) => active.ok_or("No active library item.".into()).and_then(|id| {
                    let revision = self.library_editors.documents.get(&id).ok_or("Unknown library document ID.")?.session.revision();
                    let action = if matches!(history, Intent::Undo) { Action::Undo } else { Action::Redo };
                    self.library_editors.edit(id, revision, action)
                }),
                Intent::Focus(id) => self.place_library_document(&ctx, id, pcbcraft_chrome::workspace::Placement::Here),
                Intent::Close => {
                    if let Some(id) = active {
                        if self.library_editors.document_unsaved(id) {
                            self.dialog = Dialog::LibraryClose(Some(id));
                        } else {
                            if let Err(error) = self.library_editors.close(id, false) {
                                self.library_editors.notice = Some(error);
                            }
                        }
                    }
                    Ok(())
                }
                Intent::Quit => {
                    self.begin_project_close(&ctx);
                    Ok(())
                }
            };
            if let Err(error) = result {
                self.library_editors.notice = Some(error);
            }
        }
        // The ribbon's scope must not leave an item gap above the canvas: nothing paints that band.
        let spacing = std::mem::take(&mut ui.spacing_mut().item_spacing.y);
        let ribbon = ui.add_enabled_ui(enabled, |ui| self.library_ribbon(ui, can_save)).inner;
        ui.spacing_mut().item_spacing.y = spacing;
        let area = ui
            .add_enabled_ui(enabled, |ui| {
                // Messages live in the painted status bar, as in the schematic and board; the band
                // under the ribbon has no surface of its own.
                let publication = self.library_editors.active.and_then(|id| self.library_publication_status(id));
                let (message, notice) = (self.message.as_deref(), self.library_editors.notice.as_deref());
                if publication.is_some() || message.is_some() || notice.is_some() {
                    shell::status_bar(
                        ui,
                        |ui| {
                            if let Some((library, _)) = &publication {
                                ui.label(library.as_str());
                            }
                            shell::status_message(ui, message, notice);
                        },
                        |ui| {
                            if let Some((_, state)) = publication {
                                ui.label(state);
                            }
                        },
                    );
                }
                let area = ui.available_rect_before_wrap();
                self.editor_workspace(ui, area);
                area
            })
            .inner;
        self.paint_ribbon_background(ribbon);
        #[cfg(not(target_arch = "wasm32"))]
        if main {
            let area = self.library_editors.active.and_then(|id| self.library_editors.documents.get(&id)).and_then(|doc| doc.camera.schematic_rect());
            self.host_assistant(&ctx, area, enabled && !self.library_editors.busy(), self.library_editors.active.is_some());
        }
        let dialog_host = self.dialog_host();
        if self.views.host == dialog_host {
            self.project_dialogs(&ctx);
        } else if !matches!(self.dialog, Dialog::None) {
            ctx.send_viewport_cmd_to(crate::editor_windows::viewport(dialog_host), egui::ViewportCommand::Focus);
        }
        area
    }
    /// Authoring uses the shared workspace picker and ribbon while keeping drawing state,
    /// file operations and contextual panels owned by the active definition document. A changed
    /// display toggle (Pin types, Courtyard layer) repaints every editor window, since another
    /// window may show the same document.
    fn library_ribbon(&mut self, ui: &mut Ui, can_save: bool) -> Option<pcbcraft_chrome::workspace::RibbonBackground> {
        use pcbcraft_chrome::workspace::{self, RibbonTool, ToolIcon};
        let entries = self.workspace_entries();
        let split = self.views.is_split();
        let detached = self.views.host != self.views.main;
        let layout_tools = [
            (ToolIcon::SplitView, "Split", "Split library workspace", true, split),
            (
                ToolIcon::EditorWindow,
                if detached { "Dock" } else { "Detach" },
                if detached { "Dock library pane" } else { "Detach library pane" },
                !IN_BROWSER,
                false,
            ),
            (ToolIcon::EditorWindow, "New window", "New library window", !IN_BROWSER, false),
        ]
        .map(|(icon, label, description, enabled, active)| RibbonTool {
            icon,
            label,
            description,
            shortcut: "",
            enabled,
            active,
            menu_check: (label == "Split").then_some(CheckKind::Toggle),
        });
        let mut layout_action = None;
        let search = self.command_search_shortcut();
        let id = self.library_editors.active?;
        let can_apply_local = self.can_apply_local(id);
        let doc = self.library_editors.documents.get_mut(&id)?;
        let kind = doc.session.snapshot().kind;
        let title = if kind == Kind::Symbol { "Symbol Editor" } else { "Footprint Editor" };
        let mut tab = doc.ribbon_tab;
        let mut file_action = None;
        let mut edit_simulation = false;
        let mut browse = false;
        // Other windows may show this document; they repaint when a display toggle changes.
        let display_before = (doc.show_pin_types, doc.show_courtyard);
        let response = workspace::ribbon(
            ui,
            title,
            &["Draw", "Library", "View"],
            &mut tab,
            workspace::Workspaces { entries: &entries, search: Some(&search), ..crate::WORKSPACES },
            &[],
            |ui, shown| match shown {
                0 => doc.tools(ui),
                1 => {
                    let mut tools = vec![
                        (ToolIcon::Sheet, "New", "New definition", true),
                        (ToolIcon::Browser, "Open", "Open library item", !self.library_editors.files.busy()),
                        if doc.local.is_some() {
                            (ToolIcon::Shared("save"), "Save to project", "Save a project library revision", can_save)
                        } else {
                            (ToolIcon::Shared("save"), "Publish", "Publish item to a native library", can_save && !IN_BROWSER)
                        },
                        (ToolIcon::Shared("copy"), "Edit copy", "Edit under a new item identity", can_save),
                        (ToolIcon::Sheet, "Save copy", "Save unfinished draft; does not publish to the catalog", can_save),
                        (ToolIcon::Sheet, "Export", "Export native definition", can_save),
                        if kind == Kind::Symbol {
                            (ToolIcon::Sheet, "Pin table", "Review and edit the symbol's pins in a table", can_save)
                        } else {
                            (ToolIcon::Sheet, "Land pattern", "Compare surface pads against IPC-7351 computed lands", can_save)
                        },
                    ];
                    tools.push(if kind == Kind::Footprint {
                        (
                            ToolIcon::Shared("save"),
                            "Apply to part instance",
                            "Apply this Project-only footprint variant to its part instance and return to the layout",
                            can_apply_local,
                        )
                    } else {
                        (
                            ToolIcon::Shared("save"),
                            "Apply to part instance",
                            "Apply this Project-only symbol variant to its part instances and return to the schematic",
                            can_apply_local,
                        )
                    });
                    let tools: Vec<_> = tools
                        .into_iter()
                        .map(|(icon, label, description, enabled)| RibbonTool {
                            icon,
                            label,
                            description,
                            shortcut: "",
                            enabled,
                            active: false,
                            menu_check: None,
                        })
                        .collect();
                    file_action = workspace::ribbon_group(ui, "Definition", &tools);
                    if kind == Kind::Symbol {
                        workspace::ribbon_separator(ui);
                        let has_model = doc.session.snapshot().simulation.as_ref().is_some_and(|binding| binding.model.semiconductor().is_some());
                        let tool = RibbonTool {
                            icon: ToolIcon::Settings,
                            label: "Simulation model",
                            description: "Edit the symbol's SPICE semiconductor parameters",
                            shortcut: "",
                            enabled: can_save && has_model,
                            active: false,
                            menu_check: None,
                        };
                        edit_simulation = workspace::ribbon_group(ui, "Simulation", &[tool]).is_some();
                    }
                    workspace::ribbon_separator(ui);
                    let browse_tool = [RibbonTool {
                        icon: ToolIcon::Shared("library"),
                        label: "Browse",
                        description: "Show this item in Parts Library beside the document",
                        shortcut: "",
                        enabled: true,
                        active: false,
                        menu_check: None,
                    }];
                    browse = workspace::ribbon_group(ui, "Parts Library", &browse_tool).is_some();
                }
                _ => {
                    doc.view_tools(ui);
                    workspace::ribbon_separator(ui);
                    layout_action = workspace::ribbon_group(ui, "Layout", &layout_tools);
                }
            },
        );
        doc.ribbon_tab = tab;
        if (doc.show_pin_types, doc.show_courtyard) != display_before {
            self.repaint_editors(ui.ctx());
        }
        if let Some(index) = layout_action {
            match index {
                0 => self.split_editors(ui.ctx(), !split),
                1 => self.toggle_editor_window(ui.ctx()),
                // One library editor view, not a copy of the window's layout.
                _ => self.queue_view_action(ui.ctx(), self.views.active.id(), crate::editor_windows::ViewAction::OpenWindow),
            }
        }
        if response.search {
            self.open_command_search(ui.ctx());
        }
        if let Some(pick) = response.workspace {
            self.pick_workspace(ui.ctx(), pick);
        } else if edit_simulation {
            self.message = None;
            self.library_editors.notice = self.begin_library_simulation_model(id).err();
        } else if browse {
            self.message = None;
            self.library_editors.notice = self.browse_library_beside(ui.ctx(), self.views.active.id()).err();
        } else if let Some(action) = file_action {
            // A new action replaces an older shell message as well as the library notice.
            self.message = None;
            self.library_editors.notice = match action {
                0 => {
                    self.new_library_item(kind);
                    self.message.take()
                }
                1 => self.open_library_picker(ui.ctx()).err(),
                2 => self.begin_library_publish(id).err(),
                3 => self.copy_library_document(ui.ctx(), id).err(),
                6 => {
                    if kind == Kind::Symbol {
                        self.begin_library_pin_list(id).err()
                    } else {
                        self.begin_library_land_pattern(id).err()
                    }
                }
                7 => self.apply_local_document(ui.ctx(), id, None).err(),
                _ => self.library_editors.save(ui.ctx(), id, action == 5).err(),
            };
        }
        response.background
    }

    /// Explicit close/quit decisions protect every authoring document, including unapplied fields.
    pub(super) fn library_close_dialog(&mut self, ctx: &Context, id: Option<u64>) {
        let busy = self.library_editors.busy();
        if !busy {
            if let Some(id) = id
                && !self.library_editors.document_unsaved(id)
            {
                self.message = self.library_editors.close(id, false).err();
                return;
            }
            if id.is_none() && !self.library_editors.unsaved() {
                self.begin_project_close(ctx);
                return;
            }
        }
        let (mut discard, mut review, mut cancel) = (false, false, false);
        let dismissed = shell::dialog(ctx, "library_close", if id.is_some() { "Close library item?" } else { "Unsaved library items" }, |ui| {
            ui.label(if busy {
                "Finish the library file operation before closing."
            } else if self.library_editors.publisher.unconfirmed().is_some() {
                "A publication is unconfirmed. Discard closes its recovery state and leaves any published revision on disk."
            } else {
                "Unsaved library edits will be lost."
            });
            ui.horizontal(|ui| {
                review = pcbcraft_chrome::controls::button(ui, "Review edits").clicked();
                discard = pcbcraft_chrome::controls::enabled_button(ui, !busy, "Discard library edits").clicked();
                cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", crate::dialog_target!("library_close", "cancel")).clicked();
            });
        });
        if discard {
            if let Some(id) = id {
                self.message = self.library_editors.close(id, true).err();
            } else {
                self.library_editors.pin_remap = None;
                self.library_editors.parts.clear();
                self.library_editors.documents.clear();
                self.library_editors.publisher = Default::default();
                self.library_editors.active = None;
                self.begin_project_close(ctx);
            }
        } else if review {
            self.review_library_edits(ctx, id);
        } else if !(cancel || dismissed) {
            self.dialog = Dialog::LibraryClose(id);
        }
    }
    /// Expanded and compact properties operate on the same revision-bound field draft.
    /// A committed edit replaces the previous shell message and library notice.
    ///
    /// Closing the dialog (Close, the header close, Escape or a click outside) discards the
    /// fields it left unapplied, as Cancel does in a properties dialog. A dirty draft refuses
    /// every canvas selection, drag and edit, so keeping it after the dialog has gone would
    /// leave the canvas silently unresponsive.
    pub(super) fn library_properties_dialog(&mut self, ctx: &Context, id: u64, view: crate::ViewId) {
        if self.bind_library_view(view) != Some(id) {
            return;
        }
        let Some(doc) = self.library_editors.documents.get_mut(&id) else { return };
        let revision = doc.session.revision();
        let mut close = false;
        let dismissed = shell::scrolling_dialog_width(ctx, &format!("library_details_{id}"), "Library Properties", 760.0, |ui| {
            doc.properties(ui, true);
            close = pcbcraft_chrome::controls::named_button(ui, true, "Close", format!("definition_properties:{}:close", view.0)).clicked();
        });
        if doc.session.revision() != revision {
            self.message = None;
            self.library_editors.notice = None;
        }
        if close || dismissed {
            if doc.pending() {
                doc.draft = None;
                doc.error = None;
            }
        } else {
            self.dialog = Dialog::LibraryProperties(id, view);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl PcbApp {
    /// Live commands validate parameters through window discovery, then use the exact document
    /// handlers called by the canvas, forms and File actions. Project revision is not authority.
    pub(super) fn library_command(&mut self, ctx: &Context, id: &str, params: &Value) -> Result<(), String> {
        let kind = || if params["kind"] == "symbol" { Kind::Symbol } else { Kind::Footprint };
        let document = || params["document"].as_u64().ok_or("A library document ID is required.");
        match id {
            "app.library_document_browse" => {
                // Bind the pane's own window, as the other live Library commands do, so a
                // document in a detached window gets its Parts Library pane activated there.
                let view = crate::ViewId(params["view"].as_u64().ok_or("A view ID is required.")?);
                let host = self.views.owner(view).ok_or("Unknown view ID")?;
                self.bind_editor_host(host);
                let result = self.browse_library_beside(ctx, view);
                self.bind_editor_host(self.views.main);
                result?;
            }
            "app.library_new" => self.create_library_definition(ctx, kind())?,
            "app.library_fork_selected" => {
                let view = crate::ViewId(params["view"].as_u64().ok_or("A source view ID is required.")?);
                let host = self.views.owner(view).ok_or("Unknown source view ID.")?;
                if !matches!(self.dialog, Dialog::None) {
                    return Err("Finish the current dialog before forking a definition.".into());
                }
                let previous = self.views.host;
                self.bind_editor_host(host);
                self.activate_editor(ctx, view);
                let result = self.fork_library_selection(kind());
                self.bind_editor_host(previous);
                result?;
            }
            "app.library_edit_selected" => {
                let view = crate::ViewId(params["view"].as_u64().ok_or("A source view ID is required.")?);
                let placed = self.selected_placed_item(view, kind())?;
                self.edit_placed_library_item(ctx, view, &placed)?;
            }
            "app.library_edit" => {
                let revision = params["expected_revision"].as_u64().ok_or("A library revision is required.")?;
                let action = serde_json::from_value(params["action"].clone()).map_err(|e| e.to_string())?;
                if matches!(&action, Action::RemapPins { .. }) {
                    return Err("Use app.library_pin_remap to review current nets before applying a remap.".into());
                }
                if params["dry_run"].as_bool() == Some(true) {
                    self.library_editors.preview(document()?, revision, action)?;
                } else {
                    self.library_editors.edit(document()?, revision, action)?;
                }
            }
            "app.library_pin_remap" => {
                let document = pcbcraft_engine::authoring::remap::Scalar::Runtime.parse(&params["document"])?;
                self.library_pin_remap_command(document, params)?;
                // Remap changes neither bindings nor pane presentation. Keep the exact inspection
                // state used by its preflight; a generic rebind could change the success reply.
                ctx.request_repaint();
                return Ok(());
            }
            "app.library_focus" => {
                if let Some(id) = params["document"].as_u64() {
                    self.place_library_document(ctx, id, pcbcraft_chrome::workspace::Placement::Here)?;
                } else {
                    self.views.active.definition = None;
                    self.views.active.release_input();
                    self.views.active.sync(&self.session);
                    self.sync_library_focus();
                }
            }
            "app.library_view" => {
                if let Some(view) = params["view"].as_u64()
                    && self.views.view(crate::ViewId(view)).and_then(|view| view.definition) != Some(document()?)
                {
                    return Err("This view does not show the addressed definition.".into());
                }
                if let Some(view) = params["view"].as_u64() {
                    self.bind_library_view(crate::ViewId(view));
                }
                let doc = self.library_editors.documents.get_mut(&document()?).ok_or("Unknown library document ID.")?;
                if (params["definition"] == true && (params.get("selected").is_some() || params.get("selected_objects").is_some()))
                    || (params.get("selected").is_some() && params.get("selected_objects").is_some())
                {
                    return Err("Choose a primitive or definition metadata, not both.".into());
                }
                if params["fit"] == true && (params.get("zoom_percent").is_some() || params.get("center").is_some()) {
                    return Err("Fit cannot be combined with explicit camera coordinates.".into());
                }
                let grid = params["grid_spacing_nm"].as_i64();
                if grid.is_some_and(|grid| {
                    if doc.session.snapshot().kind == Kind::Symbol {
                        grid != 1_270_000
                    } else {
                        ![25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000].contains(&grid)
                    }
                }) {
                    return Err("Choose a grid spacing offered by this library workspace.".into());
                }
                if let Some(ids) = params["selected_objects"].as_array() {
                    doc.select_many(ids.iter().filter_map(Value::as_u64).collect())?;
                } else if params["definition"] == true {
                    doc.select(None)?;
                } else if let Some(id) = params["selected"].as_u64() {
                    doc.select(Some(id))?;
                }
                if let Some(grid) = grid {
                    doc.camera.set_snap_nm(grid);
                }
                if let Some(zoom) = params["zoom_percent"].as_i64() {
                    doc.camera.set_zoom(zoom as f32 / 100.0);
                }
                if let Some(center) = params.get("center") {
                    let center = serde_json::from_value(center.clone()).map_err(|e| e.to_string())?;
                    doc.camera.request_center(center);
                }
                if params["fit"] == true {
                    doc.camera.request_fit();
                }
                if let Some(tab) = params["ribbon_tab"].as_str() {
                    doc.ribbon_tab = match tab {
                        "draw" => 0,
                        "library" => 1,
                        _ => 2,
                    };
                }
                for (index, field) in ["browser", "properties"].iter().enumerate() {
                    if let Some(visible) = params[*field].as_bool() {
                        doc.collapsed[index] = !visible;
                    }
                }
            }
            "app.library_close" => self.library_editors.close(document()?, params["discard"] == true)?,
            "app.library_open" => self.open_library_picker(ctx)?,
            "app.library_save" => self.library_editors.save(ctx, document()?, params["export"] == true)?,
            "app.library_publish" => {
                let revision = params["expected_revision"].as_u64().ok_or("A library document revision is required.")?;
                self.publish_library_item_as(
                    ctx,
                    document()?,
                    revision,
                    params["source"].as_str().ok_or("A destination source is required.")?,
                    params["allow_older"] == true,
                    params["copy"] == true,
                )?;
            }
            "app.library_copy" => self.copy_library_document(ctx, document()?)?,
            "app.library_apply_local_footprint" => {
                let revision = params.get("expected_revision").and_then(Value::as_u64).ok_or("A library document revision is required.")?;
                self.apply_local_footprint_document(ctx, document()?, Some(revision))?;
            }
            "app.library_apply_local_symbol" => {
                let revision = params.get("expected_revision").and_then(Value::as_u64).ok_or("A library document revision is required.")?;
                self.apply_local_symbol_document(ctx, document()?, Some(revision))?;
            }
            "app.library_import_model" => self.import_library_model(ctx, params)?,
            "app.library_verify_model_import" => self.verify_model_import(ctx)?,
            "app.library_import_kicad_symbols" => self.import_kicad_symbols(ctx, params)?,
            _ => return Err("Unknown library command.".into()),
        }
        self.sync_library_bindings();
        ctx.request_repaint();
        Ok(())
    }
}

/// Order primitives for the definition browser so pads and pins sort naturally (`A2` before `A10`,
/// `Y26` before `AA1`), followed by non-electrical primitives in stable ID order.
pub(super) fn browser_objects(item: &Item) -> Vec<(u64, &pcbcraft_engine::authoring::Primitive)> {
    use pcbcraft_engine::authoring::{Primitive, natural_cmp};
    /// Extract the natural-sort pin/pad number key for electrical primitives.
    fn key(primitive: &Primitive) -> Option<&str> {
        match primitive {
            Primitive::Pad { pad } => Some(pad.number.as_str()),
            Primitive::Pin { number, .. } => Some(number.as_str()),
            _ => None,
        }
    }
    let mut entries: Vec<(u64, &Primitive)> = item.objects.iter().map(|(id, p)| (*id, p)).collect();
    entries.sort_by(|(id_a, a), (id_b, b)| match (key(a), key(b)) {
        (Some(na), Some(nb)) => natural_cmp(na, nb).then_with(|| id_a.cmp(id_b)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => id_a.cmp(id_b),
    });
    entries
}

/// Keep a selected courtyard vertex index only for genuine coordinate-only edits (unchanged
/// outline, single-vertex coordinate move, uniform translation, or rigid `Action::Transform`).
/// For structural edits or same-count reorderings, remap by unique point identity and clear if
/// the selected point is gone or ambiguous.
pub(super) fn remap_selected_vertex(
    old_pts: &[pcbcraft_engine::schematic::Point],
    new_pts: &[pcbcraft_engine::schematic::Point],
    idx: usize,
    preserve_index: bool,
) -> Option<usize> {
    let &point = old_pts.get(idx)?;
    if old_pts.len() == new_pts.len() && (preserve_index || is_coordinate_only_vertex_edit(old_pts, new_pts)) {
        return Some(idx);
    }
    let mut matches = new_pts.iter().enumerate().filter_map(|(i, &p)| (p == point).then_some(i));
    matches.next().filter(|_| matches.next().is_none())
}

fn is_coordinate_only_vertex_edit(old_pts: &[pcbcraft_engine::schematic::Point], new_pts: &[pcbcraft_engine::schematic::Point]) -> bool {
    if old_pts.len() != new_pts.len() {
        return false;
    }
    if old_pts.iter().zip(new_pts).filter(|(a, b)| a != b).count() <= 1 {
        return true;
    }
    if let (Some(first_old), Some(first_new)) = (old_pts.first(), new_pts.first())
        && let (Some(dx), Some(dy)) = (first_new.x_nm.checked_sub(first_old.x_nm), first_new.y_nm.checked_sub(first_old.y_nm))
    {
        return old_pts.iter().zip(new_pts).all(|(a, b)| b.x_nm.checked_sub(a.x_nm) == Some(dx) && b.y_nm.checked_sub(a.y_nm) == Some(dy));
    }
    false
}

/// Destination captured when opening a draft, independent of later pane navigation.
#[derive(Clone, Debug)]
pub(crate) struct ProjectDraft {
    pub(crate) owner: uuid::Uuid,
    pub(crate) revision: u64,
    pub(crate) base_digest: Option<String>,
    pub(crate) base: Option<pcbcraft_engine::library::sources::Key>,
}

impl PcbApp {
    pub(crate) fn new_import_draft(&self) -> Option<ProjectDraft> {
        let owner = self.views.active.library.as_ref()?.import_owner()?;
        Some(ProjectDraft { owner, revision: self.session.revision(), base_digest: None, base: None })
    }

    pub(crate) fn import_draft(
        &self,
        project: Option<uuid::Uuid>,
        key: &pcbcraft_engine::library::sources::Key,
        copy: bool,
    ) -> Result<Option<ProjectDraft>, String> {
        if !copy
            && let Some(owner) = project
            && self.project_library_inventory()?.editable_import(key)
        {
            return Ok(Some(ProjectDraft {
                owner,
                revision: self.session.revision(),
                base_digest: self.project_library_inventory()?.item_digest(key),
                base: Some(key.clone()),
            }));
        }
        Ok(None)
    }

    /// Commit only applied editor state and retain the document on any validation failure.
    fn save_import_draft(&mut self, id: u64) -> Result<(), String> {
        use pcbcraft_engine::library::sources::Kind as Sort;
        if self.library_editors.busy() || self.library_sources.busy() || self.library_mutation_busy() {
            return Err("Finish the current library operation first.".into());
        }
        let (target, kind, body) = if let Some(doc) = self.library_editors.parts.get(&id) {
            if doc.has_unapplied() {
                return Err("Apply or reset part fields before saving.".into());
            }
            if doc.has_pending_pin_map() {
                return Err("Apply or cancel the pending pin-map remap before saving.".into());
            }
            let record = doc.session.record();
            (doc.local.as_ref(), record.kind(), serde_json::to_value(record).map_err(|e| e.to_string())?)
        } else {
            let doc = self.library_editors.documents.get(&id).ok_or("Unknown library document.")?;
            if doc.pending_any() {
                return Err("Apply or reset property fields before saving.".into());
            }
            let item = doc.session.snapshot();
            let kind = match item.kind {
                Kind::Symbol => Sort::Symbol,
                Kind::Footprint => Sort::Footprint,
            };
            (doc.local.as_ref(), kind, item.native()?)
        };
        let target = target.ok_or("Missing project library destination.")?;
        let current = self.session.revision();
        if current != target.revision
            && let Some(base) = &target.base
            && (target.base_digest.is_none() || self.project_library_inventory()?.item_digest(base) != target.base_digest)
        {
            return Err("The original definition changed. Your draft remains open.".into());
        }
        let key = self.session.save_import_item(target.owner, current, target.base.as_ref(), kind, body)?;
        self.library_editors.close(id, true)?;
        self.file_notice = None;
        self.views.sync(&self.session);
        self.library_editors.notice = Some(format!("Saved {} r{} to the project library.", key.id, key.revision));
        Ok(())
    }
}
