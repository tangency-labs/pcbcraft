//! Source registration and background loading are application services, separate from project files.
use crate::PcbApp;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod connection;
#[cfg(not(target_arch = "wasm32"))]
mod fetch_part;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod git;
pub(crate) mod items;
pub(super) mod lifecycle;
use pcbcraft_engine::library::sources::{self, NativeSource};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};

pub(super) const STORAGE_KEY: &str = "pcbcraft.native-library-sources.v1";
/// Largest saved registration list `Sources::restore` accepts, in UTF-8 bytes. With no cap on the
/// number of sources, this bound is what keeps the saved list loadable.
const MAX_STORAGE_BYTES: usize = 64 * 1024;
/// Status of a library that loaded but would push the saved list past `MAX_STORAGE_BYTES`.
pub(crate) const LIST_FULL_MESSAGE: &str = "Too many library folders to remember; remove one before adding another";
/// Ends the status of a source whose folder could not be read while its last loaded library stays in use.
const KEPT_LAST_LOADED: &str = " · Showing the library as last loaded. Refresh to try again.";

/// Whether `registered` stays within `MAX_STORAGE_BYTES` with `registration` added, or replacing
/// the registration of the same source. Free of `Sources`, so a worker can check a snapshot.
pub(crate) fn fits(registered: &[Registration], registration: &Registration) -> bool {
    let mut list: Vec<&Registration> = registered.iter().filter(|r| r.source != registration.source).collect();
    list.push(registration);
    serde_json::to_string(&list).is_ok_and(|text| text.len() <= MAX_STORAGE_BYTES)
}

/// Largest saved folder path in UTF-8 bytes; `Sources::restore` drops a list holding a longer one.
pub(crate) const MAX_PATH_BYTES: usize = 4096;
pub(crate) const PATH_LIMIT_MESSAGE: &str = "Choose a UTF-8 folder path of at most 4096 bytes.";

/// The saved form of a library folder. Refuses a path that is not UTF-8 or longer than
/// `MAX_PATH_BYTES`, so every folder that registers also survives `Sources::restore`.
pub(crate) fn folder_locator(path: &std::path::Path) -> Result<String, String> {
    path.to_str().filter(|s| s.len() <= MAX_PATH_BYTES).map(str::to_owned).ok_or_else(|| PATH_LIMIT_MESSAGE.into())
}

/// Personal locators never enter project documents. Browser registrations retain names only.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registration {
    pub(super) source: String,
    pub(super) path: String,
    #[serde(default)]
    pub(super) name: String,
    #[serde(skip)]
    pub(super) writable: bool,
}

#[derive(Debug)]
struct Job {
    generation: u64,
    installing: bool,
    source: String,
    /// Restore this diagnostic if the picker is cancelled while this request is still current.
    previous_status: Option<String>,
    receive: Receiver<LoadResult>,
    /// Folder name chosen in a desktop picker, so a failed read can still be listed by that name.
    picked: Option<Arc<std::sync::OnceLock<String>>>,
    /// Path of an empty folder picked for Add library. The worker sets it before returning
    /// `Ok(None)`, so the host offers **Create a library here** instead of an error (#728).
    empty: Option<Arc<std::sync::OnceLock<String>>>,
    /// Whether this job came from the startup `pending` queue rather than an explicit user refresh.
    #[cfg(not(target_arch = "wasm32"))]
    startup: bool,
    /// Exact saved `git-snapshot:...` locator checked by this job (for startup reopen or Git refresh).
    #[cfg(not(target_arch = "wasm32"))]
    git_locator: Option<String>,
}

/// None is a cancelled picker; a successful load carries parsed content and an optional personal locator.
type LoadResult = Result<Option<(Arc<NativeSource>, Option<String>, bool)>, String>;

/// Retain one worker slot until completion, including after removal, so a stalled filesystem
/// cannot accumulate unbounded workers. Dropping the app never joins a blocking reader.
#[derive(Debug, Default)]
pub(super) struct Sources {
    pub(super) registered: Vec<Registration>,
    pending: Vec<Registration>,
    // Verified offline snapshots that did not load on their own. Each stays here with its status
    // until the offline restore installs it, a refresh replaces it or it is removed.
    #[cfg(not(target_arch = "wasm32"))]
    deferred: std::collections::BTreeMap<String, Arc<NativeSource>>,
    job: Option<Job>,
    #[cfg(not(target_arch = "wasm32"))]
    git: git::State,
    #[cfg(not(target_arch = "wasm32"))]
    fetch: fetch_part::State,
    pub(super) statuses: std::collections::BTreeMap<String, String>,
    /// Display names for sources whose first read failed before they were registered.
    pub(super) failed_names: std::collections::BTreeMap<String, String>,
    /// Sources whose last read failed while the catalog kept the library they last loaded. Held
    /// apart from `statuses`, whose text a discarded or refused retry replaces.
    kept: std::collections::BTreeMap<String, u64>,
    next: u64,
    #[cfg(target_arch = "wasm32")]
    last_browser_text: Option<String>,
    mutation: Option<lifecycle::Job>,
    #[cfg(not(target_arch = "wasm32"))]
    item_delete_pending: bool,
    #[cfg(not(target_arch = "wasm32"))]
    item_delete_canceled: bool,
    /// An empty folder picked through Add library, waiting for the host to offer
    /// **Create a library here**. Nothing has been written to it.
    pub(super) create_here: Option<String>,
    /// The live command that owns the pending or shown item deletion, so the other deletion
    /// command can't cancel or confirm it before or after its review dialog opens.
    #[cfg(not(target_arch = "wasm32"))]
    item_delete_command: &'static str,
    /// How many source reads have finished, whatever their outcome. Reads run one at a time,
    /// so the running read is number `finished + 1`; see [`Self::running_read`].
    finished: u64,
    /// The latest finished reads, by ticket, oldest first and at most [`READ_OUTCOMES`] of them.
    read_outcomes: std::collections::VecDeque<(u64, ReadOutcome)>,
}

/// What one finished source read left: the source's status (`None` when the source was
/// removed) and, when that read made it available, the source's catalog row at that moment
/// (name, counts and problems), so a later read can't change what is reported for this one.
#[derive(Debug, Clone, Default)]
pub(super) struct ReadOutcome {
    pub(super) status: Option<String>,
    pub(super) catalog: Option<Value>,
}

/// A source status cut to the 512 characters `inspect_editor.library_sources` shows. A status
/// that ends with [`KEPT_LAST_LOADED`] keeps that note whole and loses the end of its error
/// instead, so a long error can't hide that the items are the library as last loaded.
#[cfg(not(target_arch = "wasm32"))]
fn inspected_status(text: &str) -> String {
    const LIMIT: usize = 512;
    match text.strip_suffix(KEPT_LAST_LOADED) {
        Some(error) if text.chars().count() > LIMIT => {
            error.chars().take(LIMIT.saturating_sub(KEPT_LAST_LOADED.chars().count())).chain(KEPT_LAST_LOADED.chars()).collect()
        }
        _ => text.chars().take(LIMIT).collect(),
    }
}

/// How many finished reads' outcomes [`Sources`] keeps for waited refreshes to collect.
const READ_OUTCOMES: usize = 16;

impl Sources {
    /// Remember browser names immediately, including Remove, rather than depending on a later
    /// periodic application save. Storage errors are reported once per changed registration list.
    #[cfg(target_arch = "wasm32")]
    fn persist_browser(&mut self) -> Result<(), String> {
        let text = self.storage_text();
        if self.last_browser_text.as_ref() == Some(&text) {
            return Ok(());
        }
        self.last_browser_text = Some(text.clone());
        web::remember_sources(STORAGE_KEY, &text).map_err(|e| format!("Could not remember library names in this browser: {e:?}"))
    }

    /// Restore only a bounded, valid personal source list; disk reads start later on workers.
    pub(super) fn restore(text: Option<String>) -> Self {
        let registered = text
            .filter(|text| text.len() <= MAX_STORAGE_BYTES)
            .and_then(|text| serde_json::from_str::<Vec<Registration>>(&text).ok())
            .filter(|entries| {
                entries.iter().all(|r| {
                    !r.source.is_empty()
                        && r.source.len() <= 64
                        && r.source.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                        && (cfg!(target_arch = "wasm32") || !r.path.is_empty())
                        && r.path.len() <= MAX_PATH_BYTES
                }) && entries.iter().map(|r| &r.source).collect::<std::collections::BTreeSet<_>>().len() == entries.len()
            });
        #[cfg(not(target_arch = "wasm32"))]
        let valid = registered.is_some();
        let registered = registered.unwrap_or_default();
        let pending = if cfg!(target_arch = "wasm32") { Vec::new() } else { registered.clone() };
        let statuses = if cfg!(target_arch = "wasm32") {
            registered.iter().map(|r| (r.source.clone(), "Needs reopening".into())).collect()
        } else {
            Default::default()
        };
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            git: git::State::restored(&registered, valid),
            pending,
            registered,
            statuses,
            ..Self::default()
        }
    }
    /// Persist personal folder registrations on desktop and names/IDs on the browser; never cache definitions.
    pub(super) fn storage_text(&self) -> String {
        serde_json::to_string(&self.registered).unwrap_or_else(|_| "[]".into())
    }

    /// Whether the saved list stays within `MAX_STORAGE_BYTES` with `registration` added, or
    /// replacing the registration of the same source.
    pub(crate) fn fits(&self, registration: &Registration) -> bool {
        fits(&self.registered, registration)
    }

    /// Allocate a session source ID that cannot collide with restored or MCP-loaded registrations.
    pub(super) fn next_source(&mut self, session: &pcbcraft_engine::Session) -> String {
        loop {
            self.next += 1;
            let source = format!("native-{}", self.next);
            if !self.registered.iter().any(|r| r.source == source)
                && !self.statuses.contains_key(&source)
                && !session.libraries().inspect().as_array().into_iter().flatten().any(|s| s["source"] == source)
            {
                return source;
            }
        }
    }

    /// Name to show for a source: its catalog name, then its registered name, then the folder
    /// name of a first read that failed, and only then the internal source ID.
    pub(super) fn display_name<'a>(&'a self, id: &'a str, catalog_name: Option<&'a str>) -> &'a str {
        catalog_name
            .or_else(|| self.registered.iter().find(|r| r.source == id).map(|r| r.name.as_str()).filter(|name| !name.is_empty()))
            .or_else(|| self.failed_names.get(id).map(String::as_str))
            .unwrap_or(id)
    }

    /// Allow one folder or bundle read at a time; the number of registrations is not capped.
    pub(super) fn can_add(&self) -> bool {
        !self.busy() && self.mutation.is_none()
    }

    /// Start exactly one folder read. The same parsed snapshot is installed by the source command
    /// transaction; errors and disconnects are reported to the registration that owns the request.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn load_path(&mut self, source: String, path: String, ctx: &egui::Context, generation: u64) -> Result<(), String> {
        self.load_path_inner(source, path, ctx, generation, false)
    }

    /// Start a folder read or reopen a cached Git snapshot unless a read, part fetch or
    /// mutation is active. On successful spawn, keep the catalog generation, startup flag
    /// and Git locator with the job so completion can check which request it belongs to.
    #[cfg(not(target_arch = "wasm32"))]
    fn load_path_inner(&mut self, source: String, path: String, ctx: &egui::Context, generation: u64, startup: bool) -> Result<(), String> {
        if !self.can_add() {
            return Err("A library read is already running".into());
        }
        let git_locator = path.starts_with(git::PREFIX).then(|| path.clone());
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        let cache = self.git.cache_root();
        std::thread::Builder::new()
            .name("pcbcraft-native-library".into())
            .spawn(move || {
                if let Some(text) = path.strip_prefix(git::PREFIX) {
                    let _ = send.send(git::reopen(text, cache));
                    ctx.request_repaint();
                    return;
                }
                let root = std::path::Path::new(&path);
                let writable = pcbcraft_storage::library::writable(root);
                let result = pcbcraft_storage::library::load(root).map(|source| Some((Arc::new(source), Some(path), writable)));
                let _ = send.send(result);
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        let previous_status = self.statuses.insert(source.clone(), "Loading…".into());
        self.job = Some(Job { source, previous_status, receive, generation, installing: false, picked: None, empty: None, startup, git_locator });
        Ok(())
    }

    /// Open a desktop picker inside the worker, or read `folder` without one when a live client
    /// names it. Cancel preserves registration, catalog and prior status.
    /// With `offer_create` (a new Add library, not Relocate), an empty folder completes like a
    /// cancelled picker and is kept in [`Self::create_here`] so the host can offer
    /// **Create a library here**; picking a folder never writes files.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn pick_folder(
        &mut self,
        source: String,
        ctx: &egui::Context,
        generation: u64,
        offer_create: bool,
        folder: Option<std::path::PathBuf>,
    ) -> Result<(), String> {
        if !self.can_add() {
            return Err("A library read is already running".into());
        }
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        let picked = Arc::new(std::sync::OnceLock::new());
        let picked_name = picked.clone();
        let empty = Arc::new(std::sync::OnceLock::new());
        let empty_path = empty.clone();
        std::thread::Builder::new()
            .name("pcbcraft-library-picker".into())
            .spawn(move || {
                let result = match folder.or_else(|| rfd::FileDialog::new().set_title("Native PCBcraft library folder").pick_folder()) {
                    Some(path) => read_picked(&path, offer_create, &picked_name, &empty_path),
                    None => Ok(None),
                };
                let _ = send.send(result);
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        let previous_status = self.statuses.insert(source.clone(), "Loading…".into());
        self.job = Some(Job {
            source,
            previous_status,
            receive,
            generation,
            installing: false,
            picked: Some(picked),
            empty: Some(empty),
            startup: false,
            git_locator: None,
        });
        Ok(())
    }

    /// Bundle input uses the same decoder on desktop and browser; browser selection is initiated
    /// synchronously during the click to retain its user-activation permission. Cancellation
    /// restores the source's previous status without changing its catalog or registration.
    pub(super) fn add_bundle(
        &mut self,
        source: String,
        ctx: &egui::Context,
        catalog: pcbcraft_engine::library::sources::Catalog,
    ) -> Result<(), String> {
        if !self.can_add() {
            return Err("A library read is already running".into());
        }
        let generation = catalog.generation();
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::Builder::new()
            .name("pcbcraft-library-upload".into())
            .spawn(move || {
                use std::io::Read;
                let result = rfd::FileDialog::new()
                    .add_filter("PCBcraft library bundle", &["json"])
                    .pick_file()
                    .map(|path| {
                        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
                        let mut bytes = Vec::new();
                        file.take((sources::MAX_SOURCE_BYTES * 2 + 1) as u64).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
                        let parsed = NativeSource::from_bundle(&bytes)?;
                        if catalog.contains_source(&parsed) {
                            return Err("Every included revision is already installed with identical content".into());
                        }
                        let Some(destination) =
                            rfd::FileDialog::new().set_title("Install library into a new folder").set_file_name("library").save_file()
                        else {
                            return Ok(None);
                        };
                        let locator = folder_locator(&destination)?;
                        pcbcraft_storage::library::install_bundle(&bytes, &destination).map(|source| Some((Arc::new(source), Some(locator), true)))
                    })
                    .transpose();
                let _ = send.send(result.map(Option::flatten));
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        #[cfg(target_arch = "wasm32")]
        {
            let promise = web::pick();
            wasm_bindgen_futures::spawn_local(async move {
                let result = web::read(promise).await;
                let _ = send.send(result);
                ctx.request_repaint();
            });
        }
        let previous_status = self.statuses.insert(source.clone(), "Loading…".into());
        self.job = Some(Job {
            source,
            previous_status,
            receive,
            generation,
            installing: cfg!(not(target_arch = "wasm32")),
            picked: None,
            empty: None,
            #[cfg(not(target_arch = "wasm32"))]
            startup: false,
            #[cfg(not(target_arch = "wasm32"))]
            git_locator: None,
        });
        Ok(())
    }

    /// A request slot spans browser selection and reads; removing it invalidates completion.
    /// The browser has no folder to write into, so `offer_create` is ignored, and it cannot name
    /// a folder path, so `folder` is refused.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn pick_folder(
        &mut self,
        source: String,
        ctx: &egui::Context,
        generation: u64,
        offer_create: bool,
        folder: Option<std::path::PathBuf>,
    ) -> Result<(), String> {
        let _ = offer_create;
        if folder.is_some() {
            return Err("A library folder path needs the desktop app".into());
        }
        if self.job.is_some() || self.mutation.is_some() {
            return Err("A library read is already running".into());
        }
        let (send, receive) = mpsc::channel();
        let promise = web::pick_folder();
        let context = ctx.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let _ = send.send(web::read_folder(promise).await);
            context.request_repaint();
        });
        let previous_status = self.statuses.insert(source.clone(), "Loading…".into());
        self.job = Some(Job { source, previous_status, receive, generation, installing: false, picked: None, empty: None });
        Ok(())
    }

    /// Source reads are bounded to one worker across add, reload and relocation.
    /// Installing holds source mutation authority until validation/publication completes.
    pub(super) fn installing(&self) -> bool {
        self.job.as_ref().is_some_and(|job| job.installing)
    }

    /// A source job or desktop part fetch owns the read slot until polled to completion,
    /// even after a cancellation request. Mutations are tracked separately.
    pub(super) fn busy(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if self.fetch.running() {
            return true;
        }
        self.job.is_some()
    }

    /// Only the entry that survived the failed read is read-only. A live load can replace
    /// it between editor frames, before the next poll retires the old status.
    pub(super) fn kept_last_loaded(&self, catalog: &sources::Catalog, source: &str) -> bool {
        self.kept.get(source).is_some_and(|generation| catalog.source_generation(source) == Some(*generation))
    }

    /// Ignore a stale notice even when inspection immediately follows a live replacement.
    pub(super) fn status(&self, catalog: &sources::Catalog, source: &str) -> Option<&str> {
        let text = self.statuses.get(source)?;
        if self.kept.contains_key(source) && !self.kept_last_loaded(catalog, source) && text.ends_with(KEPT_LAST_LOADED) {
            return catalog.has_available_source(source).then_some("Available");
        }
        Some(text)
    }

    /// Report a read of `source` that installed nothing. The text is followed by
    /// [`KEPT_LAST_LOADED`] while a failed read is recorded and the catalog still serves the
    /// library last loaded, so the source row keeps saying what its items are.
    fn report(&mut self, session: &pcbcraft_engine::Session, source: String, text: String) {
        let kept = self.kept_last_loaded(session.libraries(), &source);
        self.statuses.insert(source, if kept { text + KEPT_LAST_LOADED } else { text });
    }

    /// Report `source` available after its library was installed, ending any earlier failed read.
    pub(super) fn set_available(&mut self, source: &str) {
        self.kept.remove(source);
        self.statuses.insert(source.into(), "Available".into());
    }

    /// The running read's ticket and source, if a read is running. Its ticket is at most
    /// [`Self::finished_reads`] once it has finished, cancelled and discarded results included.
    pub(super) fn running_read(&self) -> Option<(u64, &str)> {
        self.job.as_ref().map(|job| (self.finished + 1, job.source.as_str()))
    }

    /// How many source reads have finished; compare a ticket from [`Self::running_read`].
    pub(super) fn finished_reads(&self) -> u64 {
        self.finished
    }

    /// What the read with `ticket` left when it finished, or `None` if that outcome is no longer
    /// kept (or the read hasn't finished), when a caller falls back to the current state.
    pub(super) fn read_outcome(&self, ticket: u64) -> Option<&ReadOutcome> {
        self.read_outcomes.iter().find(|(done, _)| *done == ticket).map(|(_, outcome)| outcome)
    }

    /// The local folder reads for `inspect_editor.library_sources`: the source being read now
    /// (`null` when none), and the status of every registered local folder (`Loading…` while
    /// read, `Available`, or why it isn't). A caller needs no open project to follow a refresh.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn folder_status(&self, catalog: &sources::Catalog) -> Value {
        let reading = self.job.as_ref().map(|job| job.source.as_str());
        let sources: std::collections::BTreeMap<_, _> = self
            .registered
            .iter()
            .filter(|r| !r.path.is_empty() && !r.path.starts_with(git::PREFIX))
            .filter_map(|r| self.status(catalog, &r.source).map(|text| (&r.source, inspected_status(text))))
            .collect();
        json!({"reading": reading, "sources": sources})
    }

    /// End the running read, counting it as finished.
    fn take_job(&mut self) -> Option<Job> {
        let job = self.job.take();
        if job.is_some() {
            self.finished += 1;
        }
        job
    }

    /// Shared desktop and live-editor exclusion. Adoption reads the catalog before editing
    /// the project, so even an ordinary refresh (not an install) must finish first.
    pub(super) fn command_refusal(&self, command: &str) -> Option<&'static str> {
        if self.busy()
            && matches!(command, sources::AVAILABLE_REVISIONS | sources::PREVIEW_ADOPTION | sources::APPLY_ADOPTION | sources::SAVE_PROJECT_ITEM)
        {
            return Some("Finish the current library folder operation before reviewing or adopting revisions");
        }
        if (self.mutating() || self.installing())
            && (command.starts_with("library.") || command.starts_with("app.library_") || command.starts_with("app.part_"))
        {
            return Some("Finish the current library folder operation before changing its sources or editors");
        }
        None
    }

    /// Hold an ordinary refresh open deterministically, without starting a filesystem worker.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    #[allow(clippy::unwrap_used)]
    pub(super) fn hold_refresh_for_test(&mut self, source: &str, generation: u64) -> impl FnOnce() + use<> {
        assert!(self.job.is_none());
        let (send, receive) = mpsc::channel();
        let source = source.to_owned();
        let previous_status = self.statuses.insert(source.clone(), "Loading…".into());
        self.job = Some(Job {
            source,
            previous_status,
            receive,
            generation,
            installing: false,
            picked: None,
            empty: None,
            startup: false,
            git_locator: None,
        });
        move || send.send(Ok(None)).unwrap()
    }

    /// Hold a library deletion inspection open, without starting a filesystem worker. The release
    /// reports a deletion of an unregistered folder, which changes nothing.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) fn hold_mutation_for_test(&mut self) -> impl FnOnce() + use<> {
        assert!(self.mutation.is_none());
        let (send, receive) = mpsc::channel();
        self.mutation = Some(lifecycle::Job { receive });
        move || assert!(send.send(Ok(lifecycle::Outcome::Deleted { source: String::new(), path: String::new() })).is_ok())
    }

    /// Folder deletion owns separate mutation authority; an immutable publication can coexist
    /// with definition edits while still excluding competing source writes.
    pub(crate) fn mutating(&self) -> bool {
        self.mutation.is_some()
    }

    /// Remove registration immediately but retain an in-flight slot; late results cannot restore it.
    pub(super) fn remove(&mut self, source: &str, session: &mut pcbcraft_engine::Session) {
        self.registered.retain(|r| r.source != source);
        self.pending.retain(|r| r.source != source);
        #[cfg(not(target_arch = "wasm32"))]
        if self.deferred.remove(source).is_some() {
            // Removing an uninstalled peer changes the retry set, not the catalog generation.
            self.git.retry_generation = None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.git.cache_unverified.remove(source);
        self.statuses.remove(source);
        self.failed_names.remove(source);
        self.kept.remove(source);
        let _ = session.execute(sources::REMOVE, &json!({"source":source}));
    }

    /// Record the cache verification verdict from a Git worker only if the saved registration
    /// still points to the exact locator that the worker checked.
    #[cfg(not(target_arch = "wasm32"))]
    fn record_git_cache_outcome(&mut self, source: &str, checked_locator: Option<&str>, cache_verified: Option<bool>) {
        let (Some(verified), Some(checked_locator)) = (cache_verified, checked_locator) else {
            return;
        };
        if !self.registered.iter().any(|r| r.source == source && r.path == checked_locator) {
            return;
        }
        if verified {
            self.git.cache_unverified.remove(source);
        } else {
            self.git.cache_unverified.insert(source.to_owned());
        }
    }

    /// Preserve a saved startup registration whose ID is temporarily occupied by a live catalog
    /// source so it can still restore offline if that occupant is later removed via the engine.
    #[cfg(not(target_arch = "wasm32"))]
    fn park_occupied_startup(&mut self, source_id: &str, verified_git: Option<Arc<NativeSource>>, previous_status: Option<String>) {
        if let Some(source) = verified_git {
            self.git.cache_unverified.remove(source_id);
            let deferred_bytes: usize = self.deferred.iter().filter(|(id, _)| id.as_str() != source_id).map(|(_, s)| s.bytes()).sum();
            if deferred_bytes + source.bytes() <= sources::MAX_CATALOG_BYTES {
                self.deferred.insert(source_id.to_owned(), source);
                self.git.retry_generation = None;
            } else if let Some(reg) = self.registered.iter().find(|r| r.source == source_id).cloned()
                && !self.pending.iter().any(|r| r.source == source_id)
            {
                self.pending.push(reg);
            }
        } else if let Some(reg) = self.registered.iter().find(|r| r.source == source_id).cloned()
            && !self.pending.iter().any(|r| r.source == source_id)
            && !self.deferred.contains_key(source_id)
        {
            self.pending.push(reg);
        }
        if let Some(previous) = previous_status {
            self.statuses.insert(source_id.to_owned(), previous);
        } else {
            self.statuses.remove(source_id);
        }
    }

    /// Take the running read's result, if it has one, and apply it: install the source or record
    /// why not in its status. Returns false where the rest of [`Self::poll`] (restoring deferred
    /// Git sources and starting a pending read) waits for a later pass.
    fn finish_read(&mut self, session: &mut pcbcraft_engine::Session, ctx: &egui::Context) -> bool {
        let result = self.job.as_ref().map(|job| job.receive.try_recv());
        if let Some(result) = result {
            #[cfg(not(target_arch = "wasm32"))]
            let active = if matches!(&result, Err(TryRecvError::Empty)) { None } else { self.git.active.take() };
            #[cfg(not(target_arch = "wasm32"))]
            let mode = if matches!(&result, Err(TryRecvError::Empty)) { git::WorkerMode::Direct } else { std::mem::take(&mut self.git.worker_mode) };
            #[cfg(not(target_arch = "wasm32"))]
            let cancelled = active.as_ref().is_some_and(|p| p.cancelled.load(std::sync::atomic::Ordering::Relaxed));
            #[cfg(not(target_arch = "wasm32"))]
            let cache_verified = if cancelled { None } else { active.as_ref().and_then(|p| p.cache_verified()) };
            #[cfg(not(target_arch = "wasm32"))]
            let result = if cancelled { Ok(Ok(None)) } else { result };
            #[cfg(not(target_arch = "wasm32"))]
            if mode == git::WorkerMode::Preview {
                if let Some(job) = self.job.take() {
                    self.finish_git_preview(session, job.source, job.generation, result);
                    ctx.request_repaint();
                }
                return false;
            }
            #[cfg(not(target_arch = "wasm32"))]
            if mode == git::WorkerMode::Save {
                if let Some(job) = self.job.take() {
                    self.finish_git_save(job.source, job.generation, result);
                    ctx.request_repaint();
                }
                return false;
            }
            #[cfg(not(target_arch = "wasm32"))]
            let preserve = active.is_some();
            #[cfg(not(target_arch = "wasm32"))]
            if preserve
                && let Some(job) = &self.job
                && !self.registered.iter().any(|r| r.source == job.source)
                && let Some(old) = self.git.latest_attempt.replace(job.source.clone())
                && old != job.source
                && !self.registered.iter().any(|r| r.source == old)
            {
                self.statuses.remove(&old);
            }
            #[cfg(target_arch = "wasm32")]
            let preserve = false;
            match result {
                Ok(result) => {
                    if let Some(job) = self.take_job()
                        && self.statuses.contains_key(&job.source)
                    {
                        #[cfg(not(target_arch = "wasm32"))]
                        let startup_git_cache = !preserve
                            && matches!(
                                &result,
                                Ok(Some((_, Some(path), false)))
                                    if path.starts_with(git::PREFIX)
                                        && self.registered.iter().any(|r| r.source == job.source && r.path == *path)
                            );
                        #[cfg(target_arch = "wasm32")]
                        let startup_git_cache = false;
                        #[cfg(not(target_arch = "wasm32"))]
                        let occupied_startup =
                            !preserve && (job.startup || job.git_locator.is_some()) && session.libraries().has_available_source(&job.source);
                        #[cfg(not(target_arch = "wasm32"))]
                        if occupied_startup {
                            let verified_git =
                                if startup_git_cache { if let Ok(Some((source, _, _))) = result { Some(source) } else { None } } else { None };
                            self.park_occupied_startup(&job.source, verified_git, job.previous_status);
                            ctx.request_repaint();
                            return false;
                        }
                        #[cfg(not(target_arch = "wasm32"))]
                        self.record_git_cache_outcome(&job.source, job.git_locator.as_deref(), cache_verified);
                        // An unrelated load can invalidate this job without replacing its entry.
                        // Never attribute a late failure to an entry installed after the read began.
                        if result.is_err()
                            && !preserve
                            && let Some(installed) = session.libraries().source_generation(&job.source)
                            && installed <= job.generation
                        {
                            self.kept.insert(job.source.clone(), installed);
                        }
                        if job.generation != session.libraries().generation() && !startup_git_cache {
                            self.report(session, job.source, "Library sources changed during loading; load this source again".into());
                            ctx.request_repaint();
                            return false;
                        }
                        let picked = job.picked.as_ref().and_then(|picked| picked.get().cloned());
                        let empty = job.empty.as_ref().and_then(|empty| empty.get().cloned());
                        match result {
                            Ok(Some((source, path, writable))) => {
                                // Browser reads are pathless and read-only, but count against the same saved-list bound.
                                let (path, writable) = if cfg!(target_arch = "wasm32") { (Some(String::new()), false) } else { (path, writable) };
                                let registration =
                                    path.map(|path| Registration { source: job.source.clone(), path, name: source.name().to_owned(), writable });
                                if registration.as_ref().is_some_and(|registration| !self.fits(registration)) {
                                    // Refused before installing, so the saved list stays loadable and a loaded
                                    // source keeps its catalog, path and history.
                                    if let Some(name) = picked {
                                        self.failed_names.insert(job.source.clone(), name);
                                    }
                                    self.report(session, job.source, LIST_FULL_MESSAGE.into());
                                } else {
                                    match session.install_library_source(&job.source, source.clone()) {
                                        Ok(()) => {
                                            #[cfg(not(target_arch = "wasm32"))]
                                            {
                                                self.deferred.remove(&job.source);
                                                self.git.cache_unverified.remove(&job.source);
                                            }
                                            self.pending.retain(|r| r.source != job.source);
                                            self.failed_names.remove(&job.source);
                                            self.set_available(&job.source);
                                            if let Some(registration) = registration {
                                                self.registered.retain(|r| r.source != job.source);
                                                self.registered.push(registration);
                                            }
                                        }
                                        Err(error) => {
                                            #[cfg(not(target_arch = "wasm32"))]
                                            if !preserve
                                                && registration.is_some_and(|r| r.path.starts_with(git::PREFIX))
                                                && self.deferred.values().map(|s| s.bytes()).sum::<usize>() + source.bytes()
                                                    <= sources::MAX_CATALOG_BYTES
                                            {
                                                self.deferred.insert(job.source.clone(), source);
                                                self.git.retry_generation = None;
                                            }
                                            if !preserve && !matches!(error, pcbcraft_engine::CommandError::CapExceeded(_)) {
                                                session.mark_library_unavailable(&job.source);
                                            }
                                            if let Some(name) = picked {
                                                self.failed_names.insert(job.source.clone(), name);
                                            }
                                            self.report(session, job.source, error.to_string());
                                        }
                                    }
                                }
                            }
                            Ok(None) => {
                                if let Some(previous) = job.previous_status {
                                    self.statuses.insert(job.source, previous);
                                } else {
                                    self.statuses.remove(&job.source);
                                }
                                // Nothing was registered or written; the host offers creation.
                                if empty.is_some() {
                                    self.create_here = empty;
                                }
                            }
                            Err(error) => {
                                if let Some(name) = picked {
                                    self.failed_names.insert(job.source.clone(), name);
                                }
                                self.report(session, job.source, error);
                            }
                        }
                        ctx.request_repaint();
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    if let Some(job) = self.take_job()
                        && self.statuses.contains_key(&job.source)
                    {
                        #[cfg(not(target_arch = "wasm32"))]
                        if !preserve && (job.startup || job.git_locator.is_some()) && session.libraries().has_available_source(&job.source) {
                            self.park_occupied_startup(&job.source, None, job.previous_status);
                            ctx.request_repaint();
                            return false;
                        }
                        if job.generation != session.libraries().generation() {
                            self.report(session, job.source, "Library sources changed during loading; load this source again".into());
                            ctx.request_repaint();
                            return false;
                        }
                        // A source already serving its last loaded library after a failed read keeps it.
                        if !preserve && !self.kept_last_loaded(session.libraries(), &job.source) {
                            session.mark_library_unavailable(&job.source);
                        }
                        self.report(session, job.source, "Library reader disconnected".into());
                    }
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(50)),
            }
        }
        true
    }

    /// Consume a worker result only while its registration request is still current.
    /// A folder that cannot be read, or whose content does not load as a library, keeps serving
    /// the library it last loaded and reports the error with [`KEPT_LAST_LOADED`]; a source with
    /// nothing loaded just reports the error. That failure stays recorded for
    /// [`Self::kept_last_loaded`] while later retries are discarded or refused.
    /// A loaded library the catalog refuses to install makes the source unavailable, except that
    /// revision history limits preserve its prior availability. Refreshes never change pinned
    /// project copies or project history.
    /// Cancelled pickers restore their prior status only while the source request remains current.
    fn poll(&mut self, session: &mut pcbcraft_engine::Session, ctx: &egui::Context) {
        // Live commands can replace or remove an entry without going through this manager.
        self.kept.retain(|id, generation| {
            if session.libraries().source_generation(id) == Some(*generation) {
                return true;
            }
            // A picker opened after replacement can still hold the obsolete notice for Cancel.
            let available = session.libraries().has_available_source(id);
            if let Some(job) = self.job.as_mut().filter(|job| job.source == *id)
                && job.previous_status.as_deref().is_some_and(|text| text.ends_with(KEPT_LAST_LOADED))
            {
                job.previous_status = available.then(|| "Available".into());
            }
            if self.statuses.get(id).is_some_and(|text| text.ends_with(KEPT_LAST_LOADED)) {
                if available {
                    self.statuses.insert(id.clone(), "Available".into());
                } else {
                    self.statuses.remove(id);
                }
            }
            false
        });
        #[cfg(not(target_arch = "wasm32"))]
        if self.fetch.running() {
            self.poll_part_fetch(ctx);
            return;
        }
        // The read this pass may finish, by its ticket and source.
        let finishing = self.job.as_ref().map(|job| (self.finished + 1, job.source.clone()));
        let carry_on = self.finish_read(session, ctx);
        // Record the finished read's outcome before the drain below can start another read of
        // the same source and overwrite its status.
        if let Some((ticket, source)) = finishing
            && self.finished >= ticket
        {
            let status = self.statuses.get(&source).cloned();
            let catalog = (status.as_deref() == Some("Available"))
                .then(|| session.libraries().inspect().as_array().into_iter().flatten().find(|row| row["source"] == source.as_str()).cloned())
                .flatten();
            self.read_outcomes.push_back((ticket, ReadOutcome { status, catalog }));
            while self.read_outcomes.len() > READ_OUTCOMES {
                self.read_outcomes.pop_front();
            }
        }
        if !carry_on {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.job.is_none()
            && !self.pending.iter().any(|r| !session.libraries().has_available_source(&r.source))
            && !self.deferred.is_empty()
            && self.git.retry_generation != Some(session.libraries().generation())
        {
            // Restore only deferred entries whose ID is not currently occupied by an available live
            // source; occupied entries remain deferred so they can restore offline if that temporary
            // occupant is later removed via the engine.
            let ids: Vec<_> = self.deferred.keys().filter(|id| !session.libraries().has_available_source(id)).cloned().collect();
            if !ids.is_empty() {
                // The restore repeats its own passes while one installs anything. Record the generation
                // only after the whole call; a later catalog change or a removal runs it again.
                let mut errors = session.restore_git_sources(&mut self.deferred);
                for id in ids {
                    match errors.remove(&id) {
                        Some(error) => {
                            self.statuses.insert(id, error);
                        }
                        None => self.set_available(&id),
                    }
                }
            }
            self.git.retry_generation = Some(session.libraries().generation());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.job.is_none()
            && self.mutation.is_none()
            && let Some(index) = self.pending.iter().position(|r| !session.libraries().has_available_source(&r.source))
        {
            let registration = self.pending.remove(index);
            if let Err(error) = self.load_path_inner(registration.source.clone(), registration.path, ctx, session.libraries().generation(), true) {
                self.statuses.insert(registration.source, error);
            }
        }
    }
}

/// Read a folder picked on desktop. A folder holding a library loads as usual. With
/// `offer_create`, an existing empty real folder is not an error: its UTF-8 path is stored in
/// `empty` and the result is `Ok(None)`, so the host can offer **Create a library here**. Any
/// other folder without `library.json` keeps the ordinary load error. Nothing is written.
#[cfg(not(target_arch = "wasm32"))]
fn read_picked(path: &std::path::Path, offer_create: bool, picked: &std::sync::OnceLock<String>, empty: &std::sync::OnceLock<String>) -> LoadResult {
    if let Some(name) = path.file_name().map(|name| name.to_string_lossy().into_owned()) {
        let _ = picked.set(name);
    }
    let locator = folder_locator(path)?;
    if offer_create
        && std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
        && std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
    {
        let _ = empty.set(locator);
        return Ok(None);
    }
    let writable = pcbcraft_storage::library::writable(path);
    pcbcraft_storage::library::load(path).map(|source| Some((Arc::new(source), Some(locator), writable)))
}

impl PcbApp {
    /// Commit captured symbol-only or native-part data through the appropriate shared engine command.
    pub(super) fn place_native_template(&mut self, placement: &crate::parts_browser::Placement, mut params: serde_json::Value) {
        if let Some(part) = &placement.part {
            let definition = &part.resolved.definition;
            params["library"] = json!(definition.library);
            params["definition"] = json!(definition.id);
            params["definition_revision"] = json!(definition.revision);
            params["definition_digest"] = json!(sources::part_digest(&part.resolved));
            params["package"] = json!(part.package);
            params["requirements"] = json!(part.requirements);
            if let Some(manufacturer) = &part.manufacturer {
                params["manufacturer"] = json!(manufacturer.reference());
                params["manufacturer_digest"] = json!(sources::manufacturer_digest(manufacturer));
            }
            self.run(pcbcraft_engine::part_instances::PLACE_PART, &params);
        } else {
            self.place_catalog_symbol(&placement.definition, params);
        }
    }
    /// Bind symbol placement to the exact previewed content, including across source refresh/removal.
    pub(super) fn place_catalog_symbol(&mut self, definition: &pcbcraft_engine::schematic::SymbolDefinition, mut params: serde_json::Value) {
        params["definition"] = json!(definition.id);
        match sources::symbol_digest(definition) {
            Ok(digest) => {
                params["library"] = json!(definition.library);
                params["definition_revision"] = json!(definition.revision());
                params["definition_digest"] = json!(digest);
                self.run(pcbcraft_engine::PLACE_SYMBOL, &params);
            }
            Err(error) => self.message = Some(error),
        }
    }

    /// Poll the shared catalog service once per root frame, independently of project replacement.
    /// A successful reread of the captured folder lets a later publication retry update that entry.
    pub(super) fn poll_library_sources(&mut self, ctx: &egui::Context) {
        self.poll_library_mutation(ctx);
        let generation = self.session.libraries().generation();
        if !self.library_editors.publisher.busy() {
            self.library_sources.poll(&mut self.session, ctx);
            #[cfg(not(target_arch = "wasm32"))]
            if self.session.libraries().generation() != generation
                && let Some(request) = self.library_editors.publisher.recovery.as_mut()
                && self.session.libraries().source_generation(&request.source) == Some(self.session.libraries().generation())
                && self.library_sources.registered.iter().any(|r| r.source == request.source && r.path == request.path)
            {
                request.generation = self.session.libraries().generation();
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(outcome) = self.library_sources.git.preview_outcome.take()
            && let crate::Dialog::AddConnection(flow) = &mut self.dialog
        {
            flow.on_preview_outcome(outcome);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(outcome) = self.library_sources.git.save_outcome.take() {
            self.finish_connection_save(ctx, outcome);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !matches!(&self.dialog, crate::Dialog::AddConnection(flow) if flow.has_staged_preview()) {
            self.library_sources.clear_staged_git_preview();
        }
        #[cfg(target_arch = "wasm32")]
        if let Err(error) = self.library_sources.persist_browser() {
            self.message = Some(error);
        }
        // An empty folder from Add library opens New library aimed at it once no other dialog
        // is open; only its explicit confirmation writes files (#728).
        if matches!(self.dialog, crate::Dialog::None)
            && let Some(folder) = self.library_sources.create_here.take()
        {
            self.dialog = crate::Dialog::NewLibrary(crate::library_editors::publishing::NewLibrary::in_folder(folder));
        }
        if self.session.libraries().generation() != generation {
            self.repaint_editors(ctx);
        }
    }
}

/// Diagnose unsupported folder item paths before loading the transported document map so a bad
/// filename (such as a dotfile under `lifecycle-assertions/`) becomes an adapter problem rather
/// than aborting the whole browser folder import.
#[cfg(any(target_arch = "wasm32", test))]
fn load_folder_documents(documents: sources::Documents, mut problems: Vec<String>) -> Result<NativeSource, String> {
    let mut supported = sources::Documents::new();
    for (path, text) in documents {
        if sources::is_document_path(&path) {
            supported.insert(path, text);
        } else {
            problems.push(format!("{path}: unsupported native item path"));
        }
    }
    let mut source = NativeSource::load(&supported)?;
    source.add_adapter_problems(problems);
    Ok(source)
}

#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen(inline_js = r#"
    function chooseLibrary(folder,maxFiles,maxFileBytes,maxSourceBytes) {
      return new Promise((resolve,reject)=>{
        const input=document.createElement('input'); input.type='file';
        if(folder){input.webkitdirectory=true;input.multiple=true;}else{input.accept='.json';}
        input.oncancel=()=>resolve(null);
        input.onchange=async()=>{try{
          const files=input.files||[];if(!files.length)return resolve(null);
          if(!folder){if(files[0].size>maxSourceBytes*2)throw Error(`Library bundle exceeds ${maxSourceBytes*2/1048576} MiB`);return resolve(await files[0].arrayBuffer());}
          const documents={};const problems=[];let total=0,count=0;
          const utf8=new TextEncoder();
          const isDocumentPath=(path)=>{
            if(path==='library.json')return true;
            const slash=path.indexOf('/');
            if(slash<0)return false;
            const dir=path.slice(0,slash),name=path.slice(slash+1);
            return /^(symbols|footprints|categories|parts|manufacturer-parts|lifecycle-assertions)$/.test(dir)
              &&name.endsWith('.json')&&!name.startsWith('.')
              &&!/[/\\]|\p{Cc}/u.test(name)&&utf8.encode(name).length<=128;
          };
          for(const file of files){
            const pieces=file.webkitRelativePath.split('/');pieces.shift();const path=pieces.join('/');
            // Root notices are not native documents; preserve the native folder adapter's scope.
            if(path!=='library.json'&&!/^(symbols|footprints|categories|parts|manufacturer-parts|lifecycle-assertions)\//.test(path))continue;
            if(++count>maxFiles)throw Error(`Library source exceeds ${maxFiles} files`);
            if(!isDocumentPath(path)){problems.push(path+': unsupported native item path');continue;}
            if(file.size>maxFileBytes){if(path==='library.json')throw Error('Manifest exceeds 1 MiB');problems.push(path+': file exceeds 1 MiB');continue;}
            if((total+=file.size)>maxSourceBytes)throw Error(`Library source exceeds ${maxSourceBytes/1048576} MiB`);
            if(Object.hasOwn(documents,path))throw Error('Duplicate library path');
            try{documents[path]=new TextDecoder('utf-8',{fatal:true}).decode(await file.arrayBuffer());}catch(error){if(path==='library.json')throw error;problems.push(path+': could not read UTF-8 document');}
          }
          resolve({documents,problems});
        }catch(error){reject(error)}};input.click();
      });
    }
    export function rememberLibrarySources(key,text){localStorage.setItem(key,text)}
    export function pickLibraryBundle(...limits){return chooseLibrary(false,...limits)}
    export function pickLibraryFolder(...limits){return chooseLibrary(true,...limits)}
    "#)]
    extern "C" {
        #[wasm_bindgen(catch,js_name=rememberLibrarySources)]
        pub(super) fn remember_sources(key: &str, text: &str) -> Result<(), JsValue>;
        #[wasm_bindgen(js_name=pickLibraryBundle)]
        fn pick_bundle(max_files: usize, max_file_bytes: usize, max_source_bytes: usize) -> js_sys::Promise;
        #[wasm_bindgen(js_name=pickLibraryFolder)]
        fn pick_folder_raw(max_files: usize, max_file_bytes: usize, max_source_bytes: usize) -> js_sys::Promise;
    }
    /// Start selection synchronously in the triggering click's browser activation.
    pub(super) fn pick() -> js_sys::Promise {
        pick_bundle(sources::MAX_FILES, sources::MAX_FILE_BYTES, sources::MAX_SOURCE_BYTES)
    }
    /// Folder preflight uses the engine bounds rather than a second browser-only limit.
    pub(super) fn pick_folder() -> js_sys::Promise {
        pick_folder_raw(sources::MAX_FILES, sources::MAX_FILE_BYTES, sources::MAX_SOURCE_BYTES)
    }
    /// Validate transported folder text with exactly the engine's native document limits.
    pub(super) async fn read_folder(promise: js_sys::Promise) -> LoadResult {
        let value = wasm_bindgen_futures::JsFuture::from(promise).await.map_err(|e| format!("Could not open library: {e:?}"))?;
        if value.is_null() {
            return Ok(None);
        }
        let text =
            js_sys::JSON::stringify(&value).map_err(|e| format!("Could not read library: {e:?}"))?.as_string().ok_or("Invalid library documents")?;
        #[derive(Deserialize)]
        struct Folder {
            documents: sources::Documents,
            problems: Vec<String>,
        }
        let folder: Folder = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let source = load_folder_documents(folder.documents, folder.problems)?;
        Ok(Some((Arc::new(source), None, false)))
    }
    /// Bound picked bytes before copying into Wasm memory and use the native snapshot validator.
    pub(super) async fn read(promise: js_sys::Promise) -> LoadResult {
        let value = wasm_bindgen_futures::JsFuture::from(promise).await.map_err(|e| format!("Could not open library: {e:?}"))?;
        if value.is_null() {
            return Ok(None);
        }
        let bytes = js_sys::Uint8Array::new(&value);
        if bytes.length() as usize > sources::MAX_SOURCE_BYTES * 2 {
            return Err("Library bundle exceeds 16 MiB".into());
        }
        NativeSource::from_bundle(&bytes.to_vec()).map(|source| Some((Arc::new(source), None, false)))
    }
}

#[cfg(test)]
mod tests;
