//! Desktop source publication is a bounded host operation; definition preparation stays in engine.
use super::*;
use pcbcraft_chrome::controls;
use pcbcraft_engine::{
    authoring::publishing::{self as engine},
    library::sources,
};
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) mod tests;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};

#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_engine::authoring::publishing::Publication;
#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_engine::kicad_import::symbol_library::import::publication;

/// Both document types pass validated captures through one immutable host publisher.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub(crate) enum Capture {
    Drawing(engine::Prepared),
    Part(Arc<pcbcraft_engine::part_authoring::Prepared>),
    /// A model import, owned by no editor document; its request uses document 0.
    Model(Arc<pcbcraft_engine::library::model_import::Prepared>),
    /// One symbol of a KiCad symbol import, owned by no editor document; document 0.
    KicadSymbol(Arc<pcbcraft_engine::kicad_import::symbol_library::import::publication::Prepared>),
}
#[cfg(not(target_arch = "wasm32"))]
impl Publication for Capture {
    fn documents(&self) -> &sources::Documents {
        match self {
            Self::Drawing(p) => p.documents(),
            Self::Part(p) => p.documents(),
            Self::Model(p) => p.documents(),
            Self::KicadSymbol(p) => p.documents(),
        }
    }
    fn manifest(&self) -> &str {
        match self {
            Self::Drawing(p) => p.manifest(),
            Self::Part(p) => p.manifest(),
            Self::Model(p) => p.manifest(),
            Self::KicadSymbol(p) => p.manifest(),
        }
    }
    fn latest(&self) -> u32 {
        match self {
            Self::Drawing(p) => p.latest(),
            Self::Part(p) => p.latest(),
            Self::Model(p) => p.latest(),
            Self::KicadSymbol(p) => p.latest(),
        }
    }
    fn reference(&self) -> pcbcraft_engine::library::parts::Reference {
        match self {
            Self::Drawing(p) => p.reference(),
            Self::Part(p) => p.reference(),
            Self::Model(p) => p.reference(),
            Self::KicadSymbol(p) => p.reference(),
        }
    }
    fn kind(&self) -> sources::Kind {
        match self {
            Self::Drawing(p) => p.kind(),
            Self::Part(p) => p.kind(),
            Self::Model(p) => p.kind(),
            Self::KicadSymbol(p) => p.kind(),
        }
    }
    fn asset(&self) -> Option<(&str, &[u8])> {
        match self {
            Self::Drawing(p) => p.asset(),
            Self::Part(p) => p.asset(),
            Self::Model(p) => p.asset(),
            Self::KicadSymbol(p) => p.asset(),
        }
    }
}

/// Short destination form retains its captured document authority while open.
#[derive(Clone, Debug)]
pub(crate) struct Draft {
    pub(crate) document: u64,
    pub(crate) revision: u64,
    pub(crate) source: String,
    pub(crate) allow_older: bool,
    pub(crate) copy: bool,
    pub(crate) error: Option<String>,
}

/// Native library creation asks for portable metadata before invoking the host folder picker,
/// or before writing into a folder already chosen through Add library.
#[derive(Debug)]
pub(crate) struct NewLibrary {
    id: String,
    name: String,
    pub(crate) license: String,
    error: Option<String>,
    pub(crate) return_to: Option<Box<Draft>>,
    /// An empty folder chosen through Add library (#728). When set, confirming creates the
    /// library in exactly this folder without opening a picker.
    pub(crate) folder: Option<String>,
}
impl NewLibrary {
    /// Return the newly created destination to either kind of captured publication dialog.
    pub(crate) fn returning(license: String, draft: Draft) -> Self {
        Self { license, return_to: Some(Box::new(draft)), ..Default::default() }
    }

    /// **Create a library here** for an empty folder picked through Add library. The name
    /// starts as the folder's name and the ID follows it until edited; nothing is written
    /// until the person confirms.
    pub(crate) fn in_folder(folder: String) -> Self {
        let mut draft = Self::default();
        if let Some(name) = std::path::Path::new(&folder).file_name().and_then(|name| name.to_str()).filter(|name| !name.trim().is_empty()) {
            let id = collection_id(name);
            if !id.is_empty() {
                draft.name = name.to_owned();
                draft.id = id;
            }
        }
        draft.folder = Some(folder);
        draft
    }
}
impl Default for NewLibrary {
    /// Original libraries start with the application's native authoring license, editable by the user.
    fn default() -> Self {
        Self { id: "my-library".into(), name: "My library".into(), license: "MIT OR Apache-2.0".into(), error: None, return_to: None, folder: None }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub(crate) document: u64,
    pub(crate) source: String,
    pub(crate) path: String,
    pub(crate) generation: u64,
    pub(crate) prepared: Capture,
}
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub(crate) enum Completion {
    NotWritten(String),
    Published(Request, Result<Arc<sources::NativeSource>, String>),
    Unconfirmed(Request, String),
    Created {
        source: String,
        path: String,
        parsed: Arc<sources::NativeSource>,
        generation: u64,
        return_to: Option<Box<Draft>>,
    },
    Cancelled(Option<Box<Draft>>),
    /// The person picked a STEP file to import; the form asks for its library and metadata.
    ModelPicked(std::path::PathBuf),
    /// A KiCad symbol import ended: what became of each chosen symbol, the reloaded destination
    /// when a symbol was written, and the symbol left unconfirmed, if any.
    KicadImported {
        target: KicadTarget,
        symbols: Vec<Value>,
        refresh: Option<Result<Arc<sources::NativeSource>, String>>,
        unconfirmed: Option<(Request, String)>,
    },
    /// An unconfirmed KiCad symbol couldn't be confirmed, for `error`, and is no longer held;
    /// the destination reloaded, with what earlier symbols of its import saved.
    KicadReleased {
        request: Request,
        error: String,
        refresh: Result<Arc<sources::NativeSource>, String>,
    },
}

/// Where a KiCad symbol import writes, and whether it only checks.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub(crate) struct KicadTarget {
    /// The destination's registered source ID.
    source: String,
    /// The destination's registered folder.
    path: String,
    /// The destination's library ID; a reload of a folder that holds another library isn't adopted.
    library: String,
    /// The catalog generation when the import started; a later one refuses adopting the result.
    generation: u64,
    /// Report what the import would do and write nothing.
    dry_run: bool,
}

/// Capture the originating draft before opening the native file picker.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
struct PackageTarget {
    document: u64,
    revision: u64,
    package: Option<String>,
}

/// The Import 3D model form: a picked STEP file, its destination and the record metadata that
/// `app.library_import_model` needs. The record stores only the file name, never the path.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub(crate) struct ModelImport {
    package: Option<PackageTarget>,
    path: std::path::PathBuf,
    source: String,
    name: String,
    license: String,
    /// Empty until the person chooses: redistribution records a decision and has no default.
    redistribution: String,
    origin: String,
    error: Option<String>,
}

/// Preserve Unicode path components and escape non-UTF-8 bytes for display in
/// the import form, without relying on a font's replacement-character glyph.
/// This text never replaces the original path used for validation or file I/O.
#[cfg(not(target_arch = "wasm32"))]
fn model_path_text(component: Option<&std::ffi::OsStr>) -> String {
    component
        .map(|value| match value.to_str() {
            Some(text) => text.to_owned(),
            None => value.as_encoded_bytes().escape_ascii().to_string(),
        })
        .unwrap_or_default()
}

/// Progress captures retry authority before any write; a final result releases the worker slot.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub(crate) enum Event {
    Prepared(Request),
    Finished(Result<Completion, String>),
}

/// One host worker owns publication resources; dropping the app never joins blocked folder I/O.
#[derive(Debug, Default)]
pub(crate) struct Publisher {
    #[cfg(not(target_arch = "wasm32"))]
    pending: Option<Receiver<Event>>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) recovery: Option<Request>,
    #[cfg(not(target_arch = "wasm32"))]
    resume: Option<Box<Draft>>,
    #[cfg(not(target_arch = "wasm32"))]
    package: Option<PackageTarget>,
    /// Held separately so other picker jobs cannot consume a pending assignment.
    #[cfg(not(target_arch = "wasm32"))]
    recovery_target: Option<PackageTarget>,
    /// A model form whose file was picked while another dialog was open.
    #[cfg(not(target_arch = "wasm32"))]
    resume_model: Option<Box<ModelImport>>,
    /// The summary of the last KiCad symbol import, until the next one starts.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) kicad_import: Option<Value>,
    /// That the last KiCad symbol import wrote symbols the catalog couldn't reload.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) kicad_refresh_error: Option<String>,
    /// How many symbols the running KiCad import has begun to write.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) kicad_progress: usize,
    /// Counts the KiCad symbol imports and verifications started, so the window that started
    /// one doesn't take another's summary for its own.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) kicad_job: u64,
    /// The **Import from KiCad…** window while its **New library…** form or folder picker is open.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) kicad_window: Option<Box<super::kicad_import::State>>,
    /// The destination of the last import from that window, offered again by the next one.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) kicad_into: Option<String>,
    /// The ticket of the running `app.library_import_model` job, if the running job is one.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) model_job: Option<u64>,
    /// The last ticket handed out; tickets start at 1.
    #[cfg(not(target_arch = "wasm32"))]
    last_model_job: u64,
    /// The latest finished model import: its ticket and the saved model, or why it was not
    /// saved. A live request held with `wait: true` takes the outcome whose ticket it holds.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) model_outcome: Option<(u64, Result<Value, String>)>,
}
impl Publisher {
    /// Stand in for a KiCad import that is writing `request`'s symbol and doesn't end: its
    /// capture waits for the next frame. Dropping the result is a worker that died meanwhile.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) fn hold_kicad_import(&mut self, request: Request) -> impl Sized + use<> {
        let (send, receive) = mpsc::sync_channel(1);
        assert!(send.send(Event::Prepared(request)).is_ok());
        self.pending = Some(receive);
        send
    }

    /// Live inspection exposes retry ownership and portable addresses, never host filesystem paths.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn inspect(&self) -> Value {
        json!({"busy":self.busy(),"unconfirmed":self.recovery.as_ref().map(|request| json!({
            "document":request.document,"source":request.source,"address":{"library":request.prepared.reference().library,"id":request.prepared.reference().id,"revision":request.prepared.reference().revision}
        })),"kicad_import":self.kicad_import})
    }
    /// Uncertain visible records keep their destination protected until verified or discarded.
    pub(crate) fn unconfirmed_in(&self, library: &str) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.recovery.as_ref().is_some_and(|request| request.prepared.reference().library == library)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = library;
            false
        }
    }
    /// The unresolved publication belongs to one explicit document, even after a worker disconnect.
    pub(crate) fn unconfirmed(&self) -> Option<u64> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.recovery.as_ref().map(|request| request.document)
        }
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
    }
    /// Explicit discard closes its retry state without removing any published native record.
    pub(super) fn discard(&mut self, document: u64) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.unconfirmed() == Some(document) {
            self.recovery = None;
            self.recovery_target = None;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = document;
    }
    /// Publication and creation share one slot with ordinary library file operations.
    pub(crate) fn busy(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.pending.is_some()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    /// A channel disconnect releases the slot, while the captured publication is retained for
    /// verification rather than risking a second revision after an uncertain worker failure.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn start(
        &mut self,
        ctx: &Context,
        work: impl FnOnce(&mpsc::SyncSender<Event>) -> Result<Completion, String> + Send + 'static,
    ) -> Result<(), String> {
        if self.busy() {
            return Err("A library publication is already running.".into());
        }
        let (send, receive) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("pcbcraft-library-publish".into())
            .spawn(move || {
                let result = work(&send);
                let _ = send.send(Event::Finished(result));
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        self.pending = Some(receive);
        Ok(())
    }
}

impl PcbApp {
    /// Publish-capable host registrations are discoverable separately from engine-only source caches.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn inspect_library_destinations(&self) -> Value {
        let loaded = self.session.libraries().inspect();
        json!(
            self.writable_libraries()
                .into_iter()
                .map(|(source, name)| {
                    let library =
                        loaded.as_array().into_iter().flatten().find(|entry| entry["source"] == source).map(|entry| entry["library"].clone());
                    json!({"source":source,"library":library,"name":name,"kind":"native_folder","writable":true})
                })
                .collect::<Vec<_>>()
        )
    }
    /// Bind the retry to the captured source before starting the worker. The current destination
    /// selection cannot grant permission to write the original folder.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn publication_verifier(&self, request: Request) -> impl FnOnce() -> Result<Completion, String> + use<> {
        let confirm_only = self.library_sources.kept_last_loaded(self.session.libraries(), &request.source);
        move || verify_publication(request, confirm_only)
    }

    /// Only available, registered native folders with nonreserved identities advertise publication.
    pub(crate) fn writable_libraries(&self) -> Vec<(String, String)> {
        let mut destinations = self.library_access().writable();
        destinations.retain(|(source, _)| !self.library_sources.kept_last_loaded(self.session.libraries(), source));
        destinations
    }

    /// New items inherit the explicitly selected writable collection; this is a suggestion,
    /// not a published identity, and remains editable in the Publish dialog.
    pub(crate) fn preferred_library_source(&self) -> Option<String> {
        let source = self.views.active.library.as_ref().and_then(|state| state.source_id()).or_else(|| {
            self.library_editors.active.and_then(|id| self.library_editors.documents.get(&id)).and_then(|doc| doc.publish_source.as_deref())
        });
        source.filter(|source| self.writable_libraries().iter().any(|(id, _)| id == *source)).map(str::to_owned)
    }

    /// Open one destination picker for ordinary publication and explicit Save As copies.
    pub(crate) fn begin_library_publish(&mut self, document: u64) -> Result<(), String> {
        if self.library_editors.parts.get(&document).is_some_and(|d| d.local.is_some())
            || self.library_editors.documents.get(&document).is_some_and(|d| d.local.is_some())
        {
            return self.save_import_draft(document);
        }
        if self.library_editors.parts.contains_key(&document) {
            return self.begin_part_publish(document);
        }
        if IN_BROWSER {
            return Err("Publishing is desktop-only; download a draft or export a native definition instead.".into());
        }
        let doc = self.library_editors.documents.get(&document).ok_or("Unknown library document ID.")?;
        if doc.pending_any() {
            return Err("Apply or reset property fields before publishing.".into());
        }
        if self.library_editors.busy() || self.library_sources.busy() || self.library_mutation_busy() {
            return Err("Finish the current library operation first.".into());
        }
        let destinations = self.writable_libraries();
        let loaded = self.session.libraries().inspect();
        let item = doc.session.snapshot();
        let source = doc
            .publish_source
            .as_ref()
            .filter(|source| destinations.iter().any(|(id, _)| id == *source))
            .cloned()
            .or_else(|| {
                destinations
                    .iter()
                    .find(|(id, _)| loaded.as_array().into_iter().flatten().any(|entry| entry["source"] == *id && entry["library"] == item.library))
                    .map(|(id, _)| id.clone())
            })
            .unwrap_or_default();
        self.dialog =
            Dialog::LibraryPublish(Draft { document, revision: doc.session.revision(), source, allow_older: false, copy: false, error: None });
        Ok(())
    }

    /// Keep routine publication compact; source addresses, paths and licenses are available in
    /// Details, while an older-base decision has its own clearly spaced warning section.
    pub(crate) fn library_publish_dialog(&mut self, ctx: &Context, mut draft: Draft) {
        if self.library_editors.parts.contains_key(&draft.document) {
            self.part_publish_dialog(ctx, draft);
            return;
        }
        let destinations = self.writable_libraries();
        if !destinations.iter().any(|(source, _)| *source == draft.source) {
            draft.source.clear();
        }
        let loaded = self.session.libraries().inspect();
        let library =
            loaded.as_array().into_iter().flatten().find(|source| source["source"] == draft.source).and_then(|source| source["library"].as_str());
        let doc = self.library_editors.documents.get(&draft.document);
        let item = doc.map(|doc| doc.session.snapshot());
        let existing = item.as_ref().is_some_and(|item| item.library != "user");
        let different = item.as_ref().is_some_and(|item| existing && library.is_some_and(|library| item.library != library));
        let copy = draft.copy || different;
        let latest = item
            .as_ref()
            .map(|item| self.session.libraries().highest_revision(library.unwrap_or(&item.library), source_kind(item.kind), &item.id))
            .unwrap_or(0);
        let base = doc.and_then(|doc| doc.session.published()).map(|base| base.revision);
        let needs_confirmation = !copy && latest > 0 && base.is_none_or(|base| latest > base);
        let changed = doc.is_some_and(|doc| doc.session.publication_dirty());
        let verifying = self.library_editors.publisher.unconfirmed() == Some(draft.document);
        let origin = self.library_editors.origin(draft.document);
        let title = format!("Publish {}", item.as_ref().map(|item| item.name.as_str()).unwrap_or("library item"));
        let scope = format!("library_publish:{}", draft.document);
        let mut create = false;
        let action = pcbcraft_chrome::catalog::property_form_enabled(
            ctx,
            "library_publish",
            &title,
            452.,
            if verifying {
                "Verify publication"
            } else if copy {
                "Publish copy"
            } else {
                "Publish"
            },
            verifying || (!draft.source.is_empty() && (copy || changed) && (!needs_confirmation || draft.allow_older)),
            |ui| {
                let choices: Vec<_> = destinations.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
                let before = draft.source.clone();
                create = properties::choice_with_action(
                    ui,
                    "Library",
                    egui::Id::unique("publish_destination"),
                    &mut draft.source,
                    &choices,
                    "New library…",
                    &format!("{scope}:destination"),
                );
                if before != draft.source {
                    draft.allow_older = false;
                    draft.error = None;
                    ctx.request_repaint();
                }
                if existing {
                    if different {
                        properties::field(ui, "Save as", |ui| {
                            ui.label("New item").on_hover_text("Creates a new item and continues editing that copy. The original remains unchanged.");
                        });
                    } else {
                        let mut mode = if draft.copy { "copy" } else { "revision" }.to_owned();
                        properties::named_choice(
                            ui,
                            "Save as",
                            egui::Id::unique("publication_mode"),
                            &mut mode,
                            &[("revision", "New revision".into()), ("copy", "New item".into())],
                            &format!("{scope}:mode"),
                        )
                        .on_hover_text("New item creates an independent copy. New revision continues the existing item.");
                        if draft.copy != (mode == "copy") {
                            draft.copy = mode == "copy";
                            ctx.request_repaint();
                        }
                    }
                }
                // A part opened from a placed part names who sees the revision and what the part keeps.
                if !copy
                    && let Some((origin, _)) = origin
                    && let Some((_, name)) = destinations.iter().find(|(id, _)| *id == draft.source)
                {
                    ui.add(egui::Label::new(origin.publish_effect(name)).wrap());
                }
                if needs_confirmation {
                    properties::section(ui, "Newer revision available");
                    let warning = base
                        .map(|base| format!("This draft is based on revision {base} and may omit changes from revision {latest}."))
                        .unwrap_or_else(|| "This draft does not record its starting revision and may omit newer changes.".into());
                    ui.label(warning);
                    if controls::named_checkbox(ui, &mut draft.allow_older, "Publish without merging", format!("{scope}:allow_older")).changed() {
                        ctx.request_repaint();
                    }
                    ui.add_space(pcbcraft_chrome::Tokens::get().space_8);
                }
                controls::named_collapsing(ui, ("publication_details", draft.document), "Details", false, None, format!("{scope}:details"), |ui| {
                    if let Some(item) = &item {
                        for (label, value) in [
                            ("Type", if item.kind == Kind::Symbol { "Symbol".into() } else { "Footprint".into() }),
                            (if copy { "Source ID" } else { "Item ID" }, item.id.clone()),
                            ("Based on", base.map(|revision| format!("Revision {revision}")).unwrap_or_else(|| "Not recorded".into())),
                            ("Library ID", library.unwrap_or("Not selected").into()),
                            ("License", item.license.clone()),
                        ] {
                            properties::field(ui, label, |ui| {
                                ui.add(egui::Label::new(&value).truncate()).on_hover_text(&value);
                            });
                        }
                    }
                    if let Some(registration) = self.library_sources.registered.iter().find(|entry| entry.source == draft.source) {
                        properties::field(ui, "Folder", |ui| {
                            ui.add(egui::Label::new(&registration.path).truncate()).on_hover_text(&registration.path);
                        });
                    }
                });
                if let Some(error) = &draft.error {
                    ui.colored_label(pcbcraft_chrome::Tokens::get().error, error);
                }
            },
        );
        if create {
            let license = item.as_ref().map(|item| item.license.clone()).unwrap_or_else(|| "MIT OR Apache-2.0".into());
            self.dialog = Dialog::NewLibrary(NewLibrary { license, return_to: Some(Box::new(draft)), ..Default::default() });
        } else if action.primary {
            let result = if draft.copy {
                self.publish_library_item_as(ctx, draft.document, draft.revision, &draft.source, draft.allow_older, true)
            } else {
                self.publish_library_item(ctx, draft.document, draft.revision, &draft.source, draft.allow_older)
            };
            match result {
                Ok(()) => {}
                Err(error) => {
                    draft.error = Some(error);
                    self.dialog = Dialog::LibraryPublish(draft);
                }
            }
        } else if !action.close {
            self.dialog = Dialog::LibraryPublish(draft);
        }
    }

    /// A native library form is metadata, followed by a host-owned folder selection. When the
    /// draft already names a folder from Add library, the form shows it and the primary action
    /// reads **Create library here**; cancelling writes nothing either way.
    pub(crate) fn new_library_dialog(&mut self, ctx: &Context, mut draft: NewLibrary) {
        let mut valid = engine::new_library(&draft.id, &draft.name, &draft.license);
        if valid.is_ok() && self.session.libraries().inspect().as_array().into_iter().flatten().any(|source| source["library"] == draft.id) {
            valid = Err("This library ID already exists. Choose a new ID, or use Add library for another copy.".into());
        }
        let action = pcbcraft_chrome::catalog::property_form_enabled(
            ctx,
            "new_native_library",
            "New library",
            452.0,
            if draft.folder.is_some() { "Create library here" } else { "Choose folder…" },
            valid.is_ok(),
            |ui| {
                if let Some(folder) = &draft.folder {
                    properties::field(ui, "Folder", |ui| {
                        ui.add(egui::Label::new(folder).truncate()).on_hover_text(folder);
                    });
                }
                let previous_name = draft.name.clone();
                if properties::named_text(ui, "Name", &mut draft.name, "new_library:name").changed() && draft.id == collection_id(&previous_name) {
                    draft.id = collection_id(&draft.name);
                }
                properties::named_text(ui, "Library ID", &mut draft.id, "new_library:id");
                properties::named_text(ui, "License", &mut draft.license, "new_library:license");
                if let Some(error) = &draft.error {
                    ui.colored_label(pcbcraft_chrome::Tokens::get().error, error);
                }
                if draft.error.is_none()
                    && let Err(error) = &valid
                {
                    ui.colored_label(pcbcraft_chrome::Tokens::get().error, error);
                }
            },
        );
        if action.primary {
            let result = engine::new_library(&draft.id, &draft.name, &draft.license)
                .and_then(|manifest| self.create_native_library(ctx, manifest, draft.folder.clone(), draft.return_to.clone()));
            if let Err(error) = result {
                draft.error = Some(error);
                self.dialog = Dialog::NewLibrary(draft);
            }
        } else if !action.close {
            self.dialog = Dialog::NewLibrary(draft);
        } else if let Some(return_to) = draft.return_to {
            self.dialog = Dialog::LibraryPublish(*return_to);
        }
    }

    /// Ordinary publication and explicit Save As use one registered-source handler.
    pub(crate) fn publish_library_item(
        &mut self,
        ctx: &Context,
        document: u64,
        revision: u64,
        source: &str,
        allow_older: bool,
    ) -> Result<(), String> {
        self.publish_library_item_as(ctx, document, revision, source, allow_older, false)
    }

    /// Destination changes prepare an explicit derivative; only host-confirmed writes rebind it.
    /// If a failed refresh kept the original library, a retry can only confirm files that
    /// match the captured bytes exactly. Missing files leave the publication unconfirmed
    /// until the library reloads successfully and the user retries.
    pub(crate) fn publish_library_item_as(
        &mut self,
        ctx: &Context,
        document: u64,
        revision: u64,
        source: &str,
        allow_older: bool,
        copy: bool,
    ) -> Result<(), String> {
        if self.library_editors.parts.contains_key(&document) {
            return self.publish_part_document(ctx, document, revision, source, allow_older, copy);
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (ctx, document, revision, source, allow_older, copy);
            Err("Publishing is unavailable in the browser.".into())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.library_editors.busy() || self.library_sources.busy() || self.library_mutation_busy() {
                return Err("Finish the current library operation first.".into());
            }
            let doc = self.library_editors.documents.get(&document).ok_or("Unknown library document ID.")?;
            if revision != doc.session.revision() || doc.pending_any() {
                return Err("Library item changed or has unapplied fields; review it before publishing.".into());
            }
            if let Some(recovery) = self.library_editors.publisher.recovery.clone() {
                if recovery.document != document {
                    return Err("Verify the previous uncertain publication before publishing another item.".into());
                }
                let verify = self.publication_verifier(recovery);
                let result = self.library_editors.publisher.start(ctx, move |_| verify());
                if result.is_ok() {
                    self.message = None;
                    self.library_editors.notice = Some("Verifying published revision…".into());
                }
                return result;
            }
            if !self.writable_libraries().iter().any(|(id, _)| id == source) {
                return Err("Choose an available writable native folder library.".into());
            }
            let loaded = self.session.libraries().inspect();
            let entry = loaded.as_array().into_iter().flatten().find(|entry| entry["source"] == source).ok_or("Library is unavailable.")?;
            let library = entry["library"].as_str().ok_or("Missing library identity.")?;
            let item = doc.session.snapshot();
            let copy = copy || (item.library != "user" && item.library != library);
            if !copy && doc.session.published().is_some() && !doc.session.publication_dirty() {
                return Err("This revision is already published.".into());
            }
            let manifest = engine::new_library(library, entry["name"].as_str().unwrap_or(library), entry["license"].as_str().unwrap_or_default())?;
            let latest = self.session.libraries().highest_revision(library, source_kind(doc.session.snapshot().kind), &doc.session.snapshot().id);
            // The worker reads the exact on-disk manifest; preparation there still uses the
            // captured revision/catalog authority and the shared engine function below.
            let item = doc.session.snapshot();
            let base = doc.session.published().map(|address| address.revision);
            if copy {
                engine::prepare_copy(item.clone(), &manifest)?;
            } else {
                engine::prepare(item.clone(), &manifest, latest, base, allow_older)?;
            }
            let path = self.library_sources.registered.iter().find(|r| r.source == source).ok_or("Missing library registration.")?.path.clone();
            let source = source.to_owned();
            let generation = self.session.libraries().generation();
            let source_for_notice = source.clone();
            let result = self.library_editors.publisher.start(ctx, move |send| {
                let disk_manifest = pcbcraft_storage::library::publishing::read_manifest(std::path::Path::new(&path))?;
                if serde_json::from_str::<Value>(&disk_manifest).map_err(|e| e.to_string())?
                    != serde_json::from_str::<Value>(&manifest).map_err(|e| e.to_string())?
                {
                    return Err("Destination library changed; refresh before publishing.".into());
                }
                let prepared = if copy {
                    engine::prepare_copy(item, &disk_manifest)?
                } else {
                    engine::prepare(item, &disk_manifest, latest, base, allow_older)?
                };
                // Name the file against disk contents and release the decoded source before writing.
                let prepared = prepared.in_library(&pcbcraft_storage::library::load(std::path::Path::new(&path))?)?;
                let request = Request { document, source, path, generation, prepared: Capture::Drawing(prepared) };
                // Retain retry identity on the UI side before any final record can become visible.
                send.send(Event::Prepared(request.clone())).map_err(|_| "Publisher owner disconnected before writing.")?;
                match pcbcraft_storage::library::publishing::publish(std::path::Path::new(&request.path), &request.prepared) {
                    Ok(()) => Ok(refresh_publication(request)),
                    Err(pcbcraft_storage::library::publishing::Failure::BeforeWrite(error)) => Ok(Completion::NotWritten(error)),
                    Err(pcbcraft_storage::library::publishing::Failure::Published(error)) => Ok(Completion::Unconfirmed(request, error)),
                }
            });
            if result.is_ok() {
                self.message = None;
                if let Some(doc) = self.library_editors.documents.get_mut(&document) {
                    doc.publish_source = Some(source_for_notice);
                }
                self.library_editors.notice = Some(if copy { "Publishing copy…" } else { "Publishing…" }.into());
            }
            result
        }
    }

    /// Import a STEP file from `params["path"]` into the registered writable source
    /// `params["source"]` (`app.library_import_model`). Cheap checks run here; the bounded read,
    /// the shared engine preparation (which parses the STEP) and the asset-then-record write run
    /// on the publication worker. While a model import is unconfirmed, only a retry of that
    /// capture (same destination, metadata and file digest) runs, and it verifies the capture;
    /// any other import or uncertain publication refuses until it is verified.
    ///
    /// A started import (or verifying retry) gets a ticket in `publisher.model_job`; when it
    /// finishes, [`Self::poll_library_publication`] records its outcome under that ticket in
    /// `publisher.model_outcome`, which a live request sent with `wait: true` is answered from.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn import_library_model(&mut self, ctx: &Context, params: &Value) -> Result<(), String> {
        self.start_library_model_import(ctx, params)?;
        let publisher = &mut self.library_editors.publisher;
        publisher.last_model_job += 1;
        publisher.model_job = Some(publisher.last_model_job);
        Ok(())
    }

    /// Start the import worker for [`Self::import_library_model`].
    /// After a failed refresh, a retry can only confirm an exact match for the captured model
    /// and its record in the retained library. If either file is missing, the import stays
    /// unconfirmed until the library reloads successfully and the user retries.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_library_model_import(&mut self, ctx: &Context, params: &Value) -> Result<(), String> {
        use pcbcraft_engine::library::model_import;
        if self.library_editors.busy() || self.library_sources.busy() || self.library_mutation_busy() {
            return Err("Finish the current library operation first.".into());
        }
        if let Some(recovery) = self.library_editors.publisher.recovery.clone() {
            let Capture::Model(captured) = &recovery.prepared else {
                return Err("Verify the previous uncertain publication before importing a model.".into());
            };
            let refusal = format!(
                "The import of {} r{} to {} is unconfirmed. Verify it first with app.library_verify_model_import (Parts Library › New › 3D model), or retry it with the same file and metadata, then import this model.",
                captured.record().name,
                captured.record().revision,
                recovery.source
            );
            let retry = params["source"] == recovery.source.as_str()
                && model_import::Metadata::parse(&params["metadata"]).is_ok_and(|metadata| captured.matches(&metadata));
            let file = params["path"].as_str().filter(|_| retry).ok_or(refusal.clone())?;
            let (file, digest) = (std::path::PathBuf::from(file), captured.record().geometry.sha256.clone());
            let verify = self.publication_verifier(recovery);
            return self.start_model_verify(ctx, move || {
                use sha2::{Digest, Sha256};
                if format!("{:x}", Sha256::digest(read_model(&file)?)) != digest {
                    return Err(refusal);
                }
                verify()
            });
        }
        let source = params["source"].as_str().ok_or("A destination source is required.")?.to_owned();
        if !self.writable_libraries().iter().any(|(id, _)| *id == source) {
            return Err("Choose an available writable native folder library.".into());
        }
        let file = std::path::PathBuf::from(params["path"].as_str().ok_or("A STEP file path is required.")?);
        let extension = file.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
        if !matches!(extension.as_deref(), Some("step" | "stp")) {
            return Err("Choose a .step or .stp file.".into());
        }
        let metadata = model_import::Metadata::parse(&params["metadata"])?;
        let loaded = self.session.libraries().inspect();
        let entry = loaded.as_array().into_iter().flatten().find(|entry| entry["source"] == source).ok_or("Library is unavailable.")?;
        let library = entry["library"].as_str().ok_or("Missing library identity.")?.to_owned();
        let known = self.session.libraries().highest_revision(&library, sources::Kind::Model, &metadata.item_id());
        let base = params["base_revision"].as_u64().and_then(|revision| u32::try_from(revision).ok());
        let allow_older = params["allow_older"] == true;
        // Refuse an unconfirmed new revision against the loaded catalog here, so the call itself
        // fails and names `base_revision`; the worker repeats the check against the folder.
        model_import::check_revision(&metadata, &library, known, base, allow_older)?;
        let path = self.library_sources.registered.iter().find(|r| r.source == source).ok_or("Missing library registration.")?.path.clone();
        let generation = self.session.libraries().generation();
        let result = self.library_editors.publisher.start(ctx, move |send| {
            let bytes = read_model(&file)?;
            let root = std::path::Path::new(&path);
            let manifest = pcbcraft_storage::library::publishing::read_manifest(root)?;
            if engine::destination(&manifest)? != library {
                return Err("Destination library changed; refresh before importing.".into());
            }
            let destination = pcbcraft_storage::library::load(root)?;
            let latest = model_import::latest_revision(&destination, known, &metadata);
            let prepared = model_import::prepare(&bytes, &metadata, &destination, &manifest, latest, base, allow_older)?;
            drop((bytes, destination));
            let request = Request { document: 0, source, path, generation, prepared: Capture::Model(Arc::new(prepared)) };
            // Retain retry identity on the UI side before the asset or record can become visible.
            send.send(Event::Prepared(request.clone())).map_err(|_| "Publisher owner disconnected before writing.")?;
            match pcbcraft_storage::library::publishing::publish(std::path::Path::new(&request.path), &request.prepared) {
                Ok(()) => Ok(refresh_publication(request)),
                Err(pcbcraft_storage::library::publishing::Failure::BeforeWrite(error)) => Ok(Completion::NotWritten(error)),
                Err(pcbcraft_storage::library::publishing::Failure::Published(error)) => Ok(Completion::Unconfirmed(request, error)),
            }
        });
        if result.is_ok() {
            self.message = None;
            self.library_editors.notice = Some("Importing 3D model…".into());
        }
        result
    }

    /// Verify the unconfirmed model import without preparing another
    /// (`app.library_verify_model_import`, Parts Library › New › 3D model, Review edits).
    /// While the library is retained after a failed refresh, verification only confirms files
    /// that match the captured bytes exactly. Missing files leave the import unconfirmed
    /// until the library reloads successfully and the user retries.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn verify_model_import(&mut self, ctx: &Context) -> Result<(), String> {
        if self.library_editors.busy() || self.library_sources.busy() || self.library_mutation_busy() {
            return Err("Finish the current library operation first.".into());
        }
        let recovery = self.library_editors.publisher.recovery.clone();
        let recovery = recovery.filter(|recovery| matches!(recovery.prepared, Capture::Model(_))).ok_or("No 3D model import is unconfirmed.")?;
        let verify = self.publication_verifier(recovery);
        self.start_model_verify(ctx, verify)
    }

    /// Import the chosen `params["symbols"]` of the KiCad symbol library at `params["path"]`, a
    /// `.kicad_sym` file or `.kicad_symdir` folder, into the registered writable source
    /// `params["source"]` (`app.library_import_kicad_symbols`). Cheap checks run here; reading
    /// the library, the engine's preparation and the writes, one new symbol after the other, run
    /// on the publication worker, and the summary arrives in `publication.kicad_import`. With
    /// `params["dry_run"]` nothing is written. While a symbol of an earlier import is
    /// unconfirmed, the call, dry run or not, only verifies that symbol without writing
    /// ([`verify_kicad_symbol`]); another uncertain publication refuses.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn import_kicad_symbols(&mut self, ctx: &Context, params: &Value) -> Result<(), String> {
        if self.verify_kicad_symbols(ctx)? {
            return Ok(());
        }
        let choices = publication::parse_choices(&params["symbols"])?;
        let source = params["source"].as_str().ok_or("A destination source is required.")?.to_owned();
        let file = std::path::PathBuf::from(params["path"].as_str().ok_or("A KiCad symbol library path is required.")?);
        if !kicad_import::is_symbol_library(&file) {
            return Err("Choose a .kicad_sym file or a .kicad_symdir folder.".into());
        }
        self.start_kicad_import(ctx, source, choices, params["dry_run"] == true, move || kicad_import::Opened::read(&file).map(Arc::new))
    }

    /// Verify the symbol an earlier KiCad import left unconfirmed, if there is one; `false` when
    /// there is none and an import can start. Refuses while another library operation runs or
    /// another uncertain publication is open.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn verify_kicad_symbols(&mut self, ctx: &Context) -> Result<bool, String> {
        self.kicad_import_allowed()?;
        let Some(recovery) = self.library_editors.publisher.recovery.clone() else { return Ok(false) };
        if !matches!(recovery.prepared, Capture::KicadSymbol(_)) {
            return Err("Verify the previous uncertain publication before importing KiCad symbols.".into());
        }
        self.library_editors.publisher.start(ctx, move |_| Ok(verify_kicad_symbol(recovery)))?;
        self.message = None;
        // The summary named this symbol as unconfirmed; the notice now reports it.
        self.library_editors.publisher.kicad_import = None;
        self.library_editors.publisher.kicad_refresh_error = None;
        self.library_editors.publisher.kicad_progress = 0;
        self.library_editors.publisher.kicad_job += 1;
        self.library_editors.notice = Some("Verifying the unconfirmed KiCad symbol…".into());
        Ok(true)
    }

    /// Refuse a KiCad import or its verification while another library operation runs. A folder
    /// being deleted stays registered until its worker ends, so writing now could lose symbols.
    #[cfg(not(target_arch = "wasm32"))]
    fn kicad_import_allowed(&self) -> Result<(), String> {
        if self.library_editors.busy() || self.library_sources.busy() || self.library_mutation_busy() {
            return Err("Finish the current library operation first.".into());
        }
        Ok(())
    }

    /// Import `choices` of the KiCad library that `open` gives into the writable `source`, or
    /// only report what that would do. `open` runs on the publication worker: the command reads
    /// the library there, and the window hands over the one it shows.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn start_kicad_import(
        &mut self,
        ctx: &Context,
        source: String,
        choices: Vec<publication::Choice>,
        dry_run: bool,
        open: impl FnOnce() -> Result<Arc<kicad_import::Opened>, String> + Send + 'static,
    ) -> Result<(), String> {
        self.kicad_import_allowed()?;
        if !self.writable_libraries().iter().any(|(id, _)| *id == source) {
            return Err("Choose an available writable native folder library.".into());
        }
        let (library, path) = self.registered_library(&source)?;
        // Revisions whose files are gone still count, as for a 3D model import.
        let remembered = self.session.libraries().highest_revisions(&library, sources::Kind::Symbol);
        let generation = self.session.libraries().generation();
        let target = KicadTarget { source, path, library, generation, dry_run };
        self.library_editors.publisher.start(ctx, move |send| {
            let opened = open()?;
            let (destination, manifest) = kicad_import::open_destination(std::path::Path::new(&target.path), &target.library)?;
            let outcomes = publication::prepare(&opened.library, &opened.file_name, &choices, &destination, &remembered, &manifest)?;
            publication::check_size(destination.size(), outcomes.iter().map(|(_, outcome)| outcome))?;
            drop((opened, destination));
            Ok(publish_kicad_symbols(target, outcomes, send))
        })?;
        self.message = None;
        self.library_editors.publisher.kicad_import = None;
        self.library_editors.publisher.kicad_refresh_error = None;
        self.library_editors.publisher.kicad_progress = 0;
        self.library_editors.publisher.kicad_job += 1;
        self.library_editors.notice = Some(if dry_run { "Checking KiCad symbols…" } else { "Importing KiCad symbols…" }.into());
        Ok(())
    }

    /// The library ID and registered folder of the loaded source `source`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn registered_library(&self, source: &str) -> Result<(String, String), String> {
        let loaded = self.session.libraries().inspect();
        let entry = loaded.as_array().into_iter().flatten().find(|entry| entry["source"] == source).ok_or("Library is unavailable.")?;
        let library = entry["library"].as_str().ok_or("Missing library identity.")?.to_owned();
        let path = self.library_sources.registered.iter().find(|r| r.source == source).ok_or("Missing library registration.")?.path.clone();
        Ok((library, path))
    }

    /// Adopt the end of a KiCad symbol import: keep its summary for inspection, install the
    /// reloaded destination when a symbol was written and keep an unconfirmed symbol for
    /// verification. An unconfirmed symbol kept after its own batch's reload was installed
    /// takes the catalog generation that install gave, so verifying it later isn't refused as a
    /// change by another operation; any later change still refuses it. Returns the notice,
    /// which counts the symbols by status.
    #[cfg(not(target_arch = "wasm32"))]
    fn finish_kicad_symbol_import(
        &mut self,
        target: KicadTarget,
        symbols: Vec<Value>,
        refresh: Option<Result<Arc<sources::NativeSource>, String>>,
        unconfirmed: Option<(Request, String)>,
    ) -> String {
        let count = |status: &str| symbols.iter().filter(|symbol| symbol["status"] == status).count();
        let parts: Vec<String> = [
            ("imported", "imported"),
            ("unconfirmed", "unconfirmed"),
            ("new", "to import"),
            ("available", "already in the library"),
            ("differs", "skipped as different"),
            ("refused", "refused"),
            ("not_written", "not written"),
            ("not_attempted", "not attempted"),
        ]
        .into_iter()
        .filter_map(|(status, label)| Some(count(status)).filter(|n| *n > 0).map(|n| format!("{n} {label}")))
        .collect();
        self.library_editors.publisher.kicad_import = Some(json!({"dry_run":target.dry_run,"symbols":symbols}));
        let mut notice = format!("KiCad symbols: {}.", parts.join(", "));
        let mut adopted = false;
        if let Some(refresh) = refresh {
            match self.adopt_published_source(&target.source, &target.path, target.generation, refresh) {
                Ok(()) => adopted = true,
                Err(error) => {
                    let warning = format!("Refresh failed: {error}. The symbols are saved; refresh the source without importing again.");
                    notice.push_str(&format!(" {warning}"));
                    self.library_editors.publisher.kicad_refresh_error = Some(warning);
                }
            }
        }
        match unconfirmed {
            Some((mut request, error)) => {
                if adopted {
                    request.generation = self.session.libraries().generation();
                }
                self.library_editors.publisher.recovery = Some(request);
                notice.push_str(&format!(" {error}. Import KiCad symbols again to verify that symbol without writing another."));
            }
            None => self.library_editors.publisher.recovery = None,
        }
        notice
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start_model_verify(&mut self, ctx: &Context, verify: impl FnOnce() -> Result<Completion, String> + Send + 'static) -> Result<(), String> {
        let result = self.library_editors.publisher.start(ctx, move |_| verify());
        if result.is_ok() {
            self.message = None;
            self.library_editors.notice = Some("Verifying imported model…".into());
        }
        result
    }

    /// The selected pane may change while picking or publishing. Only edit the captured draft.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn import_package_step(&mut self, ctx: &Context, document: u64) -> Result<(), String> {
        let doc = self.library_editors.parts.get(&document).ok_or("Part closed.")?;
        if doc.has_unapplied() {
            return Err("Apply or reset the pending fields before importing a model.".into());
        }
        if self.writable_libraries().is_empty() {
            return Err("Create a writable library with New → Library before importing a STEP file.".into());
        }
        if self.library_editors.publisher.recovery.is_some() {
            return Err("Verify the previous publication before importing a model.".into());
        }
        let package = doc.package.clone().ok_or("Choose a package first.")?;
        let target = PackageTarget { document, revision: doc.session.revision(), package: Some(package) };
        self.pick_model_import(ctx)?;
        self.library_editors.publisher.package = Some(target);
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn import_footprint_step(&mut self, ctx: &Context, document: u64, revision: u64) -> Result<(), String> {
        if self.writable_libraries().is_empty() {
            return Err("Create a writable library with New → Library before importing a STEP file.".into());
        }
        if self.library_editors.publisher.recovery.is_some() {
            return Err("Verify the previous publication before importing a model.".into());
        }
        self.pick_model_import(ctx)?;
        self.library_editors.publisher.package = Some(PackageTarget { document, revision, package: None });
        Ok(())
    }

    /// Import 3D model…: pick a STEP file on the publication worker, then open the import form.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn pick_model_import(&mut self, ctx: &Context) -> Result<(), String> {
        if self.library_editors.busy() || self.library_sources.busy() || self.library_mutation_busy() {
            return Err("Finish the current library operation first.".into());
        }
        self.library_editors.publisher.start(ctx, |_| {
            Ok(match rfd::FileDialog::new().set_title("Import 3D model").add_filter("STEP model", &["step", "stp", "STEP", "STP"]).pick_file() {
                Some(path) => Completion::ModelPicked(path),
                None => Completion::Cancelled(None),
            })
        })
    }

    /// The import form; Import runs `app.library_import_model` with the form's values, so the
    /// GUI and MCP share one path. A refusal before the worker starts stays in the form.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn model_import_dialog(&mut self, ctx: &Context, mut draft: Box<ModelImport>) {
        let destinations = self.writable_libraries();
        let ready = destinations.iter().any(|(id, _)| *id == draft.source)
            && [&draft.name, &draft.license, &draft.redistribution, &draft.origin].iter().all(|value| !value.trim().is_empty());
        let file = model_path_text(draft.path.file_name());
        let action = pcbcraft_chrome::catalog::property_form_enabled(ctx, "model_import", "Import 3D model", 452., "Import", ready, |ui| {
            properties::field(ui, "File", |ui| {
                ui.add(egui::Label::new(&file).truncate());
            });
            let choices: Vec<_> = destinations.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
            properties::named_choice(ui, "Library", egui::Id::unique("model_import_library"), &mut draft.source, &choices, "model_import:library");
            properties::named_text(ui, "Name", &mut draft.name, "model_import:name");
            properties::named_text(ui, "License", &mut draft.license, "model_import:license");
            properties::named_choice(
                ui,
                "Redistribution",
                egui::Id::unique("model_import_redistribution"),
                &mut draft.redistribution,
                &[("allowed", "Allowed".into()), ("not_allowed", "Not allowed".into()), ("unknown", "Unknown".into())],
                "model_import:redistribution",
            );
            properties::named_text(ui, "Source", &mut draft.origin, "model_import:source")
                .on_hover_text("Where the file came from, such as a vendor page. It is recorded, never fetched.");
            if let Some(error) = &draft.error {
                ui.colored_label(pcbcraft_chrome::Tokens::get().error, error);
            }
        });
        if action.primary && draft.path.to_str().is_none() {
            draft.error = Some("Rename the file so its path is valid UTF-8, then pick it again.".into());
            self.dialog = Dialog::ModelImport(draft);
        } else if action.primary {
            let params = json!({"source":draft.source,"path":draft.path,"metadata":{
                "name":draft.name.trim(),"license":draft.license.trim(),"redistribution":draft.redistribution,
                "source":{"kind":"file","reference":file,"locator":draft.origin.trim()}}});
            if let Err(error) = self.import_library_model(ctx, &params) {
                draft.error = Some(error);
                self.dialog = Dialog::ModelImport(draft);
            } else {
                self.library_editors.publisher.package = draft.package;
            }
        } else if !action.close {
            self.dialog = Dialog::ModelImport(draft);
        }
    }

    /// Create a library in the absolute folder `path` without a picker, exactly as if it had been
    /// chosen in the New library folder picker: an empty folder becomes the library, an occupied
    /// one is refused with nothing written. `name` defaults to the folder name, `library_id`
    /// follows the name as the form does, and `license` defaults to the form's license.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn create_native_library_at(&mut self, ctx: &Context, path: std::path::PathBuf, params: &Value) -> Result<(), String> {
        let name = match params["name"].as_str() {
            Some(name) => name.to_owned(),
            None => path.file_name().and_then(|name| name.to_str()).ok_or("Name the library or choose a folder with a UTF-8 name.")?.to_owned(),
        };
        let id = params["library_id"].as_str().map_or_else(|| collection_id(&name), str::to_owned);
        let license = params["license"].as_str().map_or_else(|| NewLibrary::default().license, str::to_owned);
        let manifest = engine::new_library(&id, &name, &license)?;
        let folder = crate::native_sources::folder_locator(&path)?;
        self.create_native_library(ctx, manifest, Some(folder), None)
    }

    /// Start one create worker after validating capacity. Without a `folder` the worker asks for
    /// one; with a folder already chosen through Add library it writes there directly. An empty
    /// folder becomes the library, an occupied one is refused with nothing written, and
    /// cancelling the picker registers nothing.
    pub(crate) fn create_native_library(
        &mut self,
        ctx: &Context,
        manifest: String,
        folder: Option<String>,
        return_to: Option<Box<Draft>>,
    ) -> Result<(), String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (ctx, manifest, folder, return_to);
            Err("Native library creation is desktop-only.".into())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let library = engine::destination(&manifest)?;
            if self.session.libraries().inspect().as_array().into_iter().flatten().any(|source| source["library"] == library) {
                return Err("This library ID already exists. Choose a new ID, or add another copy of the existing library.".into());
            }
            if self.library_editors.busy() || self.library_mutation_busy() || !self.library_sources.can_add() {
                return Err("Finish the current library operation first.".into());
            }
            let source = self.library_sources.next_source(&self.session);
            // The new source retains just its manifest, so a catalog already at its data budget
            // refuses here, before the folder is written; registration rechecks changes meanwhile.
            self.session.libraries().check_budget(&source, manifest.len()).map_err(|e| e.to_string())?;
            let generation = self.session.libraries().generation();
            // `destination` above validated the manifest, so its name is the one `create` will parse.
            let name =
                serde_json::from_str::<serde_json::Value>(&manifest).ok().and_then(|m| m["name"].as_str().map(str::to_owned)).unwrap_or_default();
            let registered = self.library_sources.registered.clone();
            let result = self.library_editors.publisher.start(ctx, move |_| {
                // A folder picker, so an empty folder the person picks becomes the library itself
                // and a new one can be made in the picker (#728); `create` refuses occupied folders.
                let path = match folder {
                    Some(folder) => std::path::PathBuf::from(folder),
                    None => match rfd::FileDialog::new().set_title("Choose an empty folder for the new library").pick_folder() {
                        Some(path) => path,
                        None => return Ok(Completion::Cancelled(return_to)),
                    },
                };
                let locator = crate::native_sources::folder_locator(&path)?;
                // Preflight before writing, so a full list leaves the chosen folder empty; the
                // adoption check still covers list changes while this worker runs.
                let registration = crate::native_sources::Registration { source: source.clone(), path: locator.clone(), name, writable: true };
                if !crate::native_sources::fits(&registered, &registration) {
                    return Err(crate::native_sources::LIST_FULL_MESSAGE.into());
                }
                let parsed = pcbcraft_storage::library::publishing::create(&path, &manifest)?;
                Ok(Completion::Created { source, path: locator, parsed: Arc::new(parsed), generation, return_to })
            });
            if result.is_ok() {
                self.message = None;
                self.library_editors.notice = Some("Creating library…".into());
            }
            result
        }
    }

    /// Adopt only durably confirmed snapshots. Refresh failures are separate and never cause a
    /// second publication; newer edits and project history remain untouched. Every completion
    /// except a cancellation, including a stopped publisher, marks its notice as written, so the
    /// same frame's `adopt_opened_library` clears an open error the shell is still showing.
    pub(crate) fn poll_library_publication(&mut self, ctx: &Context) {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if matches!(self.dialog, Dialog::None)
                && !self.library_editors.busy()
                && !self.files.busy()
                && !self.library_sources.busy()
                && !self.library_mutation_busy()
                && let Some(draft) = self.library_editors.publisher.resume.take()
            {
                self.resume_library_publish(draft);
            }
            if matches!(self.dialog, Dialog::None)
                && let Some(draft) = self.library_editors.publisher.resume_model.take()
            {
                self.dialog = Dialog::ModelImport(draft);
            }
            self.resume_kicad_window();
            let Some(receive) = self.library_editors.publisher.pending.as_ref() else { return };
            let result = match receive.try_recv() {
                Ok(Event::Prepared(request)) => {
                    if matches!(request.prepared, Capture::KicadSymbol(_)) {
                        self.library_editors.publisher.kicad_progress += 1;
                    }
                    self.library_editors.publisher.recovery = Some(request);
                    ctx.request_repaint();
                    return;
                }
                Ok(Event::Finished(result)) => result,
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.library_editors.publisher.pending = None;
                    let publisher = &mut self.library_editors.publisher;
                    if matches!(publisher.recovery.as_ref().map(|r| &r.prepared), Some(Capture::Model(_))) && publisher.package.is_some() {
                        publisher.recovery_target = publisher.package.take();
                    } else {
                        publisher.package = None;
                    }
                    let again = match publisher.recovery.as_ref().map(|request| &request.prepared) {
                        // The next import verifies the symbol and reloads the destination, which
                        // also adopts the symbols written before it.
                        Some(Capture::KicadSymbol(_)) => "Import KiCad symbols again to verify the captured symbol before retrying.",
                        _ => "Publish again to verify the captured revision before retrying.",
                    };
                    self.library_editors.notice_written = true;
                    let notice = format!("Library publisher stopped unexpectedly. {again}");
                    if let Some(job) = self.library_editors.publisher.model_job.take() {
                        self.library_editors.publisher.model_outcome = Some((job, Err(notice.clone())));
                    }
                    self.library_editors.notice = Some(notice);
                    return;
                }
            };
            self.library_editors.publisher.pending = None;
            let package = self.library_editors.publisher.package.take();
            // A finished model import keeps what it saved for a live request waiting on it.
            let model_job = self.library_editors.publisher.model_job.take();
            let saved_model = match (&model_job, &result) {
                (Some(_), Ok(Completion::Published(request, _))) => match &request.prepared {
                    Capture::Model(prepared) => {
                        let record = prepared.record();
                        Some(json!({"source":request.source,"library":record.library,"id":record.id,"revision":record.revision,
                            "name":record.name,"sha256":record.geometry.sha256,"size_bytes":record.geometry.size_bytes}))
                    }
                    _ => None,
                },
                _ => None,
            };
            // Like a save or export result, the publication outcome replaces a shown open error
            // (see `adopt_opened_library`); a cancelled publication writes no notice and keeps it.
            self.library_editors.notice_written = true;
            self.library_editors.notice = Some(match result {
                Ok(Completion::ModelPicked(path)) => {
                    self.library_editors.notice_written = false;
                    self.library_editors.notice = None;
                    let file = model_path_text(path.file_name());
                    let name = model_path_text(path.file_stem());
                    let source = package
                        .as_ref()
                        .and_then(|target| match target.package {
                            Some(_) => self.library_editors.parts.get(&target.document).and_then(|doc| doc.source.clone()),
                            None => self.library_editors.documents.get(&target.document).and_then(|doc| doc.publish_source.clone()),
                        })
                        .filter(|id| self.writable_libraries().iter().any(|(source, _)| source == id))
                        .or_else(|| self.preferred_library_source())
                        .or_else(|| self.writable_libraries().into_iter().next().map(|(id, _)| id));
                    let draft = Box::new(ModelImport {
                        package,
                        path,
                        source: source.unwrap_or_default(),
                        name,
                        license: String::new(),
                        redistribution: String::new(),
                        origin: file,
                        error: None,
                    });
                    if matches!(self.dialog, Dialog::None) {
                        self.dialog = Dialog::ModelImport(draft);
                    } else {
                        self.library_editors.publisher.resume_model = Some(draft);
                    }
                    ctx.request_repaint();
                    return;
                }
                Ok(Completion::Cancelled(return_to)) => {
                    self.library_editors.notice_written = false;
                    self.library_editors.notice = None;
                    if let Some(draft) = return_to {
                        self.resume_library_publish(draft);
                    }
                    ctx.request_repaint();
                    return;
                }
                Ok(Completion::NotWritten(error)) => {
                    self.library_editors.publisher.recovery = None;
                    self.library_editors.publisher.recovery_target = None;
                    error
                }
                Err(error) => error,
                Ok(Completion::Unconfirmed(request, error)) => {
                    let again = match request.prepared {
                        Capture::Model(_) => "Use New › 3D model (app.library_verify_model_import) or import the same model again",
                        Capture::KicadSymbol(_) => "Import KiCad symbols again (app.library_import_kicad_symbols)",
                        _ => "Publish again",
                    };
                    if package.is_some() {
                        self.library_editors.publisher.recovery_target = package;
                    }
                    self.library_editors.publisher.recovery = Some(request);
                    format!("{error}. {again} to verify this same revision without writing another.")
                }
                Ok(Completion::Published(request, refresh)) => {
                    if let Some(doc) = self.library_editors.documents.get_mut(&request.document)
                        && let Capture::Drawing(prepared) = &request.prepared
                    {
                        doc.session.confirm_publication(prepared);
                    }
                    self.confirm_part_publication(request.document, &request.prepared);
                    self.library_editors.publisher.recovery = None;
                    let package = package.or(self.library_editors.publisher.recovery_target.take());
                    // Confirm with the display name rather than the item ID and revision (#618).
                    let saved = format!(
                        "Saved {} to the library",
                        match &request.prepared {
                            Capture::Part(prepared) => prepared.record().name(),
                            Capture::Drawing(prepared) => prepared.item().name.as_str(),
                            Capture::Model(prepared) => prepared.record().name.as_str(),
                            Capture::KicadSymbol(prepared) => prepared.name(),
                        }
                    );
                    match self.adopt_published_source(&request.source, &request.path, request.generation, refresh) {
                        Ok(()) => {
                            if let Capture::Drawing(prepared) = &request.prepared {
                                self.queue_part_dependency_updates(prepared);
                            }
                            if let (Some(target), Capture::Model(prepared)) = (package, &request.prepared) {
                                if let Some(package) = target.package {
                                    let field = pcbcraft_engine::part_authoring::ReferenceField::Model { package };
                                    match self.choose_part_reference(target.document, target.revision, &field, Some(prepared.reference())) {
                                        Ok(()) => format!("{saved} and assigned it to the package."),
                                        Err(error) => format!("{saved}. Package unchanged. {error} Use Browse to select the saved model."),
                                    }
                                } else {
                                    match self.assign_footprint_model(target.document, target.revision, Some((prepared.reference(), None))) {
                                        Ok(()) => format!("{saved} and assigned it to the footprint."),
                                        Err(error) => format!("{saved}. Footprint unchanged. {error}"),
                                    }
                                }
                            } else {
                                format!("{saved}.")
                            }
                        }
                        Err(error) if package.is_some() => format!(
                            "{saved}. Refresh failed: {error}. The model was not attached. Refresh the source and use Browse to select the saved model."
                        ),
                        Err(error) => format!("{saved}. Refresh failed: {error}. The revision is saved; refresh the source without republishing."),
                    }
                }
                Ok(Completion::KicadImported { target, symbols, refresh, unconfirmed }) => {
                    self.finish_kicad_symbol_import(target, symbols, refresh, unconfirmed)
                }
                Ok(Completion::KicadReleased { request, error, refresh }) => {
                    self.library_editors.publisher.recovery = None;
                    let name = match &request.prepared {
                        Capture::KicadSymbol(prepared) => prepared.name().to_owned(),
                        _ => "the symbol".into(),
                    };
                    let released = format!("KiCad symbol {name} couldn't be confirmed and is no longer held: {error}");
                    match self.adopt_published_source(&request.source, &request.path, request.generation, refresh) {
                        Ok(()) => format!("{released} Import KiCad symbols again to see what the library holds."),
                        Err(error) => format!("{released} Refresh failed: {error}. Refresh the source, then import KiCad symbols again."),
                    }
                }
                Ok(Completion::Created { source, path, parsed, generation, return_to }) => {
                    match self.adopt_published_source(&source, &path, generation, Ok(parsed)) {
                        Ok(()) => {
                            if let Some(window) = &mut self.library_editors.publisher.kicad_window {
                                window.import_into(source.clone());
                            }
                            if let Some(mut draft) = return_to
                                && let Some(revision) = self.library_editors.document_revision(draft.document)
                            {
                                self.library_editors.set_part_destination(draft.document, source.clone());
                                if let Some(doc) = self.library_editors.documents.get_mut(&draft.document) {
                                    doc.publish_source = Some(source.clone());
                                }
                                draft.source = source;
                                draft.revision = revision;
                                draft.error = None;
                                self.resume_library_publish(draft);
                            }
                            "Created and registered library".into()
                        }
                        Err(error) => format!("Library was created at {path}, but registration failed: {error}. Add its existing folder to recover."),
                    }
                }
            });
            if let Some(job) = model_job {
                let notice = self.library_editors.notice.clone().unwrap_or_default();
                let outcome = match saved_model {
                    Some(model) => Ok(json!({"state":"saved","model":model,"notice":notice})),
                    None => Err(notice),
                };
                self.library_editors.publisher.model_outcome = Some((job, outcome));
            }
            self.repaint_editors(ctx);
        }
    }

    /// A delayed library creation never replaces another dialog or a close decision. Its
    /// originating document is checked again when that decision has finished.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn resume_library_publish(&mut self, mut draft: Box<Draft>) {
        let revision = self.library_editors.document_revision(draft.document);
        let Some(revision) = revision else { return };
        draft.revision = revision;
        if matches!(self.dialog, Dialog::None) {
            self.dialog = Dialog::LibraryPublish(*draft);
        } else {
            self.library_editors.publisher.resume = Some(draft);
        }
    }

    /// A delayed refresh cannot replace a catalog changed through another host or MCP call.
    #[cfg(not(target_arch = "wasm32"))]
    fn adopt_published_source(
        &mut self,
        source: &str,
        path: &str,
        generation: u64,
        refresh: Result<Arc<sources::NativeSource>, String>,
    ) -> Result<(), String> {
        if generation != self.session.libraries().generation() {
            return Err("Library sources changed while publishing.".into());
        }
        let parsed = refresh?;
        let registration =
            crate::native_sources::Registration { source: source.into(), path: path.into(), name: parsed.name().to_owned(), writable: true };
        // Refused before installing, so the saved list stays loadable and the loaded source is untouched.
        if !self.library_sources.fits(&registration) {
            return Err(crate::native_sources::LIST_FULL_MESSAGE.into());
        }
        self.session.install_library_source(source, parsed).map_err(|e| e.to_string())?;
        self.library_sources.registered.retain(|registration| registration.source != source);
        self.library_sources.registered.push(registration);
        self.library_sources.set_available(source);
        Ok(())
    }

    /// Open the selected catalog revision with its identity intact, or explicitly create a fork.
    /// Both paths use the normal document and pane host, leaving pinned project records untouched.
    pub(crate) fn edit_catalog_selection(&mut self, ctx: &Context, copy: bool) -> Result<(), String> {
        let preferred = self.preferred_library_source();
        let state = self.views.active.library.as_ref().ok_or("Choose a Parts Library pane first.")?;
        let key = state.selected_key().ok_or("Select a library item first.")?;
        if matches!(key.kind, sources::Kind::Part | sources::Kind::ManufacturerPart) {
            return self.edit_part_selection(ctx, copy);
        }
        let project = state.project_id();
        if project.is_some() && project != self.session.project().map(|project| project.id()) {
            return Err("This project selection is no longer current.".into());
        }
        let local = self.import_draft(project, key, copy)?;
        if !copy && local.is_none() && !state.source_id().is_some_and(|source| self.writable_libraries().iter().any(|(id, _)| id == source)) {
            return Err("This library is read-only; use Edit copy instead.".into());
        }
        // A conflicting catalog revision is refused before anything is shown, including an
        // already open document of the same identity: Parts Library disables Edit for it, and the
        // part and orderable paths refuse it in the same order.
        if project.is_none() && self.session.libraries().conflicting(key) {
            return Err("Resolve this item's conflicting revision before editing.".into());
        }
        let selected_revision = key.revision;
        if !copy && let Some(id) = self.library_editors.open_definition_with_key(key) {
            if self.library_editors.documents.get(&id).and_then(|d| d.local.as_ref()).map(|d| d.owner) != local.as_ref().map(|d| d.owner) {
                return Err("Close the other library draft first.".into());
            }
            return self.switch_to_open_definition(ctx, id, selected_revision);
        }
        let catalog = self.session.libraries();
        let inventory = project.map(|_| self.project_library_inventory()).transpose()?;
        let pinned = inventory.as_ref().and_then(|inventory| inventory.item(key));
        let mut published_symbol = None;
        let item = match key.kind {
            sources::Kind::Symbol => {
                let definition =
                    if project.is_some() { pinned.and_then(|item| item.symbol()) } else { catalog.symbol(&key.library, &key.id, key.revision) }
                        .ok_or("Selected symbol is unavailable.")?;
                if copy {
                    Item::from_symbol(&definition)?
                } else {
                    let item = Item::edit_symbol(&definition)?;
                    published_symbol = Some(definition);
                    item
                }
            }
            sources::Kind::Footprint => {
                let definition =
                    if project.is_some() { pinned.and_then(|item| item.footprint()) } else { catalog.footprint(&key.library, &key.id, key.revision) }
                        .ok_or("Selected footprint is unavailable.")?;
                if copy { Item::from_footprint(&definition)? } else { Item::edit_footprint(&definition)? }
            }
            _ => return Err("This editor supports symbols and footprints.".into()),
        };
        let id = if copy {
            let id = self.library_editors.open(item, false)?;
            self.library_editors.suggest_destination(id, preferred);
            id
        } else {
            let id = self.open_published_definition(item, published_symbol, preferred, None)?;
            if let Some(doc) = self.library_editors.documents.get_mut(&id) {
                doc.local = local;
            }
            id
        };
        self.place_library_document(ctx, id, pcbcraft_chrome::workspace::Placement::Here)
    }

    /// Open a published revision under its own identity, without placing it in a pane. `symbol`
    /// is the exact native body of a symbol revision, and `destination` the suggested source.
    /// The caller closes the document `replacing` on success, which frees its place in the limit.
    pub(super) fn open_published_definition(
        &mut self,
        item: Item,
        symbol: Option<std::sync::Arc<pcbcraft_engine::schematic::SymbolDefinition>>,
        destination: Option<String>,
        replacing: Option<u64>,
    ) -> Result<u64, String> {
        let id = self.library_editors.open_replacing(item, true, replacing)?;
        self.library_editors.suggest_destination(id, destination);
        self.library_editors.documents.get_mut(&id).ok_or("Missing library document.")?.session.bind_published(symbol);
        Ok(id)
    }

    /// Show the already open definition for a Parts Library Edit instead of refusing it. The
    /// document keeps its edits, history, view and publication binding; the notice names a
    /// revision that differs from the one selected. Document limits do not apply. Like a save,
    /// export or publication result, the notice replaces a shown failed-open error (see
    /// `adopt_opened_library`); the live command path does not clear the shell message itself.
    fn switch_to_open_definition(&mut self, ctx: &Context, id: u64, selected_revision: u32) -> Result<(), String> {
        let notice = self.open_definition_notice(id, selected_revision)?;
        self.library_editors.focus(Some(id))?;
        self.library_editors.notice_written = true;
        self.library_editors.notice = Some(notice);
        self.place_library_document(ctx, id, pcbcraft_chrome::workspace::Placement::Here)
    }

    /// Say that an open definition was shown instead of opened again, naming the revision it
    /// was opened from when that differs from `selected_revision`.
    pub(super) fn open_definition_notice(&self, id: u64, selected_revision: u32) -> Result<String, String> {
        let doc = self.library_editors.documents.get(&id).ok_or("Missing library document.")?;
        let snapshot = doc.session.snapshot();
        let noun = if snapshot.kind == Kind::Symbol { "symbol" } else { "footprint" };
        // An edit draft carries the next revision number; the revision it was opened from is its
        // published base, which is what the selected catalog revision is compared with.
        let open_revision = doc.session.published().map_or(snapshot.revision, |address| address.revision);
        Ok(if open_revision == selected_revision {
            format!("Switched to the open {noun}; its edits were kept.")
        } else {
            format!("Switched to the open {noun}, open at revision {}; its edits were kept.", open_revision)
        })
    }

    /// Explicit editor forks retain unfinished geometry but receive a fresh native item identity.
    pub(super) fn copy_library_document(&mut self, ctx: &Context, document: u64) -> Result<(), String> {
        let preferred = self.preferred_library_source();
        let doc = self.library_editors.documents.get(&document).ok_or("Unknown library document ID.")?;
        if doc.pending_any() {
            return Err("Apply or reset property fields before making a copy.".into());
        }
        let item = doc.session.snapshot().edit_copy()?;
        let id = self.library_editors.open(item, false)?;
        self.library_editors.suggest_destination(id, preferred);
        self.place_library_document(ctx, id, pcbcraft_chrome::workspace::Placement::Here)
    }

    /// Keep the collection and publication state visible using the ordinary workspace status bar.
    pub(super) fn library_publication_status(&self, document: u64) -> Option<(String, &'static str)> {
        let doc = self.library_editors.documents.get(&document)?;
        if IN_BROWSER {
            return Some(("Draft file".into(), if doc.unsaved() { "Unsaved changes" } else { "Unchanged" }));
        }
        let name = doc
            .publish_source
            .as_ref()
            .and_then(|source| self.library_sources.registered.iter().find(|entry| entry.source == *source))
            .map(|entry| entry.name.as_str());
        let left = if let Some(address) = doc.session.published() {
            let loaded = self.session.libraries().inspect();
            let name = loaded
                .as_array()
                .into_iter()
                .flatten()
                .find(|source| source["library"] == address.library)
                .and_then(|source| source["name"].as_str())
                .unwrap_or(&address.library);
            format!("Library: {name} · r{}", address.revision)
        } else if let Some(name) = name {
            format!("Publish to: {name}")
        } else if doc.session.snapshot().library != "user" {
            format!("Library: {} · Draft", doc.session.snapshot().library)
        } else {
            "Library not selected".into()
        };
        let right = if doc.pending_any() {
            "Unapplied fields"
        } else if doc.session.published().is_none() {
            if doc.session.snapshot().library == "user" { "Not published" } else { "Draft file" }
        } else if doc.session.publication_dirty() {
            "Unpublished changes"
        } else {
            "Published"
        };
        Some((left, right))
    }
}

/// Authoring kinds map explicitly to catalog kinds, without interpreting file extensions.
fn source_kind(kind: Kind) -> sources::Kind {
    if kind == Kind::Symbol { sources::Kind::Symbol } else { sources::Kind::Footprint }
}

/// Suggest a portable ID as the name changes, while retaining any independently edited ID.
fn collection_id(name: &str) -> String {
    let mut id = String::new();
    for character in name.chars().take(64) {
        if character.is_ascii_alphanumeric() {
            id.push(character.to_ascii_lowercase());
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
    }
    let id = id.trim_matches('-');
    if id.is_empty() { "library".into() } else { id.into() }
}

/// Publish the new symbols of a prepared KiCad import into `target`, one after the other, and
/// summarize every chosen symbol. They share one
/// [`Batch`](pcbcraft_storage::library::publishing::Batch), so the library is read once and stays
/// locked meanwhile. When the library can't be opened, or the new symbols don't fit into it
/// together any more, all of them are `not_written`. Each symbol's capture reaches the UI
/// before it is written, so a stopped worker leaves it verifiable. A symbol whose write fails
/// before it is visible is `not_written` and the next one is tried; one that may be visible
/// without durable confirmation is `unconfirmed` and ends the import, leaving the rest
/// `not_attempted`. A dry run writes nothing and reports the new symbols as `new`.
#[cfg(not(target_arch = "wasm32"))]
fn publish_kicad_symbols(
    target: KicadTarget,
    outcomes: Vec<(String, pcbcraft_engine::kicad_import::symbol_library::import::publication::Outcome)>,
    send: &mpsc::SyncSender<Event>,
) -> Completion {
    use pcbcraft_engine::kicad_import::symbol_library::import::publication::{Outcome, check_size};
    use pcbcraft_storage::library::publishing::{Batch, Failure};
    // Only for a write with something new. Another publisher may have filled the library since
    // the import was prepared, so the size is checked again now that it is locked.
    let manifest = outcomes.iter().find_map(|(_, outcome)| match outcome {
        Outcome::New(prepared) if !target.dry_run => Some(prepared.manifest()),
        _ => None,
    });
    let mut batch = manifest.map(|manifest| {
        let batch = Batch::open(std::path::Path::new(&target.path), manifest)?;
        check_size(batch.size(), outcomes.iter().map(|(_, outcome)| outcome))?;
        Ok::<_, String>(batch)
    });
    let (mut symbols, mut written, mut unconfirmed, mut stopped) = (Vec::new(), false, None, false);
    for (name, outcome) in outcomes {
        let mut entry = outcome.inspect();
        entry["name"] = json!(name);
        if let Outcome::New(prepared) = outcome
            && let Some(opened) = &mut batch
        {
            let request = Request {
                document: 0,
                source: target.source.clone(),
                path: target.path.clone(),
                generation: target.generation,
                prepared: Capture::KicadSymbol(prepared),
            };
            stopped = stopped || unconfirmed.is_some() || send.send(Event::Prepared(request.clone())).is_err();
            if stopped {
                entry["status"] = json!("not_attempted");
            } else {
                let result = match opened {
                    Ok(batch) => batch.publish(&request.prepared),
                    Err(error) => Err(Failure::BeforeWrite(error.clone())),
                };
                match result {
                    Ok(()) => {
                        entry["status"] = json!("imported");
                        written = true;
                    }
                    Err(Failure::BeforeWrite(error)) => {
                        entry["status"] = json!("not_written");
                        entry["reason"] = json!(error);
                    }
                    Err(Failure::Published(error)) => {
                        entry["status"] = json!("unconfirmed");
                        entry["reason"] = json!(error);
                        written = true;
                        unconfirmed = Some((request, error));
                    }
                }
            }
        }
        symbols.push(entry);
    }
    // Release the library before it is read again and before an unconfirmed symbol is verified.
    drop(batch);
    let refresh = written.then(|| reload_library(&target.path, &target.library));
    Completion::KicadImported { target, symbols, refresh, unconfirmed }
}

/// The library folder at `path` reloaded for adoption after a publication, refused when it now
/// holds a library other than `library`: the folder was replaced after the write or check, and
/// installing it would swap what the registration shows without the person choosing to refresh.
#[cfg(not(target_arch = "wasm32"))]
fn reload_library(path: &str, library: &str) -> Result<Arc<sources::NativeSource>, String> {
    let source = pcbcraft_storage::library::load(std::path::Path::new(path))?;
    if source.library() != library {
        return Err("the destination folder now holds another library; check it, then refresh the source".into());
    }
    Ok(Arc::new(source))
}

/// Refresh is intentionally a separate result after a successful durable write; the reload is
/// adopted only while the folder holds the publication's library ([`reload_library`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn refresh_publication(request: Request) -> Completion {
    let refresh = reload_library(&request.path, &request.prepared.reference().library);
    Completion::Published(request, refresh)
}

/// Retry the captured revision. A failed refresh allows confirmation of existing bytes only,
/// because recovery would otherwise publish a missing record.
#[cfg(not(target_arch = "wasm32"))]
fn verify_publication(request: Request, confirm_only: bool) -> Result<Completion, String> {
    use pcbcraft_storage::library::publishing::{Failure, confirm, recover};
    let path = std::path::Path::new(&request.path);
    let result = if confirm_only {
        confirm(path, &request.prepared).map_err(|error| format!("{error} Refresh the library successfully before retrying publication"))
    } else {
        recover(path, &request.prepared).map_err(|failure| match failure {
            Failure::Published(error) | Failure::BeforeWrite(error) => error,
        })
    };
    match result {
        Ok(()) => Ok(refresh_publication(request)),
        Err(error) => Ok(Completion::Unconfirmed(request, error)),
    }
}

/// Confirm an unconfirmed KiCad symbol without writing: when its record is at the captured path
/// with the captured bytes, it is published and the destination reloads as after any
/// publication. Otherwise, whether the record is missing, renamed, holds other bytes or can't
/// be read, the capture is released and the destination reloaded. Writing it later could use
/// a registration or revision allocation that changed since the capture, and importing again
/// judges every symbol afresh, reporting saved ones as available. The reload is offered for
/// adoption only while the folder still holds the captured library ([`reload_library`]).
#[cfg(not(target_arch = "wasm32"))]
fn verify_kicad_symbol(request: Request) -> Completion {
    match pcbcraft_storage::library::publishing::confirm(std::path::Path::new(&request.path), &request.prepared) {
        Ok(()) => refresh_publication(request),
        Err(error) => {
            let refresh = reload_library(&request.path, &request.prepared.reference().library);
            Completion::KicadReleased { request, error, refresh }
        }
    }
}

/// Read one byte past the limit so an oversized file is refused without reading it all.
#[cfg(not(target_arch = "wasm32"))]
fn read_model(file: &std::path::Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    open_model_file(file)
        .and_then(|opened| {
            opened.take(pcbcraft_engine::library::parts::MAX_MODEL_BYTES + 1).read_to_end(&mut bytes).map_err(|error| error.to_string())
        })
        .map_err(|error| format!("Could not read {}: {error}", file.display()))?;
    Ok(bytes)
}

/// Check the opened descriptor before reading. On Unix, a picked path that is (or was replaced
/// with) a FIFO cannot block the publication worker while it opens the descriptor.
#[cfg(not(target_arch = "wasm32"))]
fn open_model_file(path: &std::path::Path) -> Result<std::fs::File, String> {
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()).map(std::fs::File::from)
    };
    #[cfg(not(unix))]
    let file = std::fs::File::open(path);
    let file = file.map_err(|error| error.to_string())?;
    if !file.metadata().map_err(|error| error.to_string())?.is_file() {
        return Err("not a regular file".into());
    }
    Ok(file)
}
