//! Browsing one KiCad symbol library before importing from it (#338): the opened library, what
//! is searched, chosen and previewed, and what importing each chosen symbol would do.
//!
//! The state knows nothing of how it is drawn; [`window`] is the **Import from KiCad…** window
//! over it. Reading the library, converting symbols and comparing them with the destination run
//! on workers, and a result is taken only while it still answers the question that is open.
//! Nothing here writes: the import itself goes through the publication worker, which the
//! `app.library_import_kicad_symbols` command uses too.

use pcbcraft_engine::{
    kicad_import::symbol_library::{
        ConvertedLibrarySymbol,
        import::{
            KicadSymbolLibrary,
            publication::{self, Choice, MAX_CHOICES},
        },
    },
    library::sources::{Kind, NativeSource},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, OnceLock,
    mpsc::{self, Receiver, TryRecvError},
};

mod folder;
mod window;
use folder::{Folder, Found};
pub(crate) use window::{SCOPE, TITLE};

/// A KiCad symbol library as it was read. The window keeps it until it closes or opens another,
/// so what is previewed and checked is exactly what is imported, even when the file changes.
#[derive(Debug)]
pub(crate) struct Opened {
    pub(crate) library: KicadSymbolLibrary,
    /// The file's or folder's name, which an imported symbol records as its origin.
    pub(crate) file_name: String,
    /// The file or folder that was read, for display only.
    path: PathBuf,
}

impl Opened {
    /// Read the library at `path`, a `.kicad_sym` file or `.kicad_symdir` folder. Call from a worker.
    pub(crate) fn read(path: &Path) -> Result<Self, String> {
        let (library, root) = pcbcraft_storage::kicad::load_symbol_library(path)?;
        let file_name = root.file_name().and_then(|name| name.to_str()).ok_or("The KiCad library's name is not UTF-8.")?.to_owned();
        Ok(Self { library, file_name, path: root })
    }

    /// Why the symbol at `position` can't be imported, as far as the index tells without
    /// converting it.
    fn problem(&self, position: usize) -> Option<&str> {
        match self.library.native_id(position) {
            Some(Err(problem)) => Some(problem),
            Some(Ok(_)) => self.library.symbols()[position].problem.as_deref(),
            None => Some("the library has no such symbol"),
        }
    }

    /// The names of the symbols the one at `position` extends, nearest first.
    fn extends(&self, position: usize) -> Vec<&str> {
        let symbols = self.library.symbols();
        let mut chain = Vec::new();
        let mut next = symbols.get(position).and_then(|symbol| symbol.extends.as_deref());
        while let Some(name) = next.filter(|name| chain.len() < 16 && !chain.contains(name)) {
            chain.push(name);
            next = symbols.iter().find(|symbol| symbol.name == name && symbol.was_read()).and_then(|symbol| symbol.extends.as_deref());
        }
        chain
    }
}

/// Whether `path` names a KiCad symbol library: a `.kicad_sym` file or `.kicad_symdir` folder.
pub(crate) fn is_symbol_library(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "kicad_sym" || extension == "kicad_symdir")
}

/// The native library an import would write into.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    /// Its registered source ID.
    source: String,
    /// Its registered folder.
    path: String,
    /// Its library ID.
    library: String,
    /// The catalog's generation of this source; a later one means its content changed.
    generation: Option<u64>,
}

/// The destination's documents, read from its folder once, by the first check that needs them.
#[derive(Debug)]
struct Destination {
    target: Target,
    /// The highest revision of each symbol ID the catalog has seen in the library.
    remembered: BTreeMap<String, u32>,
    loaded: OnceLock<Result<(NativeSource, String), String>>,
}

impl Destination {
    /// What importing `choices` would do, in their order. Call from a worker.
    fn check(&self, opened: &Opened, choices: &[Choice]) -> Result<Checked, String> {
        let loaded = self.loaded.get_or_init(|| open_destination(Path::new(&self.target.path), &self.target.library));
        let (source, manifest) = loaded.as_ref().map_err(Clone::clone)?;
        let outcomes = publication::prepare(&opened.library, &opened.file_name, choices, source, &self.remembered, manifest)?;
        Ok(Checked {
            statuses: outcomes.iter().map(|(_, outcome)| Status::read(&outcome.inspect())).collect(),
            overflow: publication::check_size(source.size(), outcomes.iter().map(|(_, outcome)| outcome)).err(),
        })
    }
}

/// Load the native library `library` from its `folder`, with its manifest. Refuses a folder that
/// holds another library by now. Call from a worker.
pub(crate) fn open_destination(folder: &Path, library: &str) -> Result<(NativeSource, String), String> {
    let manifest = pcbcraft_storage::library::publishing::read_manifest(folder)?;
    if pcbcraft_engine::authoring::publishing::destination(&manifest)? != library {
        return Err("Destination library changed; refresh before importing.".into());
    }
    Ok((pcbcraft_storage::library::load(folder)?, manifest))
}

/// What a check found out about the chosen symbols.
#[derive(Debug, Default)]
struct Checked {
    /// What importing each comes to, in their order.
    statuses: Vec<Status>,
    /// Why the new ones together don't fit into the destination, if so.
    overflow: Option<String>,
}

/// What importing a symbol comes to or came to.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Status {
    New,
    Available,
    Differs,
    Refused(String),
    Imported,
    NotWritten(String),
    Unconfirmed(String),
    NotAttempted,
}

impl Status {
    /// Read one entry of an import summary; see [`publication::Outcome::inspect`].
    fn read(entry: &Value) -> Self {
        let reason = || entry["reason"].as_str().unwrap_or_default().to_owned();
        match entry["status"].as_str() {
            Some("new") => Self::New,
            Some("available") => Self::Available,
            Some("differs") => Self::Differs,
            Some("imported") => Self::Imported,
            Some("not_written") => Self::NotWritten(reason()),
            Some("unconfirmed") => Self::Unconfirmed(reason()),
            Some("not_attempted") => Self::NotAttempted,
            _ => Self::Refused(reason()),
        }
    }

    /// Whether an import tried or meant to write the symbol and didn't surely do so.
    fn failed(&self) -> bool {
        matches!(self, Self::NotWritten(_) | Self::Unconfirmed(_) | Self::NotAttempted)
    }

    /// The status as the symbol table names it.
    fn label(&self) -> &'static str {
        match self {
            Self::New => "New",
            Self::Available => "In library",
            Self::Differs => "Differs",
            Self::Refused(_) => "Can't import",
            Self::Imported => "Imported",
            Self::NotWritten(_) => "Not written",
            Self::Unconfirmed(_) => "Unconfirmed",
            Self::NotAttempted => "Not attempted",
        }
    }

    /// The status as one sentence, with its reason where it has one.
    fn sentence(&self) -> String {
        match self {
            Self::New => "New in this library".into(),
            Self::Available => "Already in this library with the same content".into(),
            Self::Differs => "This library has a different symbol under the same ID".into(),
            Self::Refused(reason) => format!("Can't be imported: {reason}"),
            Self::Imported => "Imported".into(),
            Self::NotWritten(reason) => format!("Not written: {reason}"),
            Self::Unconfirmed(reason) => format!("Its write isn't confirmed: {reason}"),
            Self::NotAttempted => "Not attempted; the import stopped before it".into(),
        }
    }
}

/// Which symbols the table lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Show {
    #[default]
    All,
    Selected,
    /// Symbols known not to be importable: all the index refuses, and of the others those a
    /// preview or check has refused so far.
    Refused,
}

/// The selection a check answers for; any change to it makes an earlier answer stale.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Question {
    target: Option<Target>,
    positions: Vec<usize>,
    choices: Vec<Choice>,
}

/// One kind of check: the question last answered and the one a worker is on. One worker runs at
/// a time; questions that pass meanwhile are never asked.
#[derive(Debug)]
struct Check<T> {
    answered: Option<Question>,
    pending: Option<(Question, Receiver<T>)>,
}

impl<T> Default for Check<T> {
    fn default() -> Self {
        Self { answered: None, pending: None }
    }
}

/// A finished worker's result, or that it stopped without one.
enum Finished<T> {
    Done(T),
    Lost,
}

impl<T: Send + 'static> Check<T> {
    /// Take a finished result with its question, and release the worker's place.
    fn take(&mut self) -> Option<(Question, Finished<T>)> {
        let result = finished(&self.pending.as_ref()?.1)?;
        let (question, _) = self.pending.take()?;
        Some((question, result))
    }

    /// Ask `question` unless it is answered or a worker is busy. A worker that can't start
    /// counts as an answer, so it isn't tried every frame; the error is returned once.
    fn ask(&mut self, ctx: &egui::Context, question: Question, work: impl FnOnce(Question) -> T + Send + 'static) -> Result<(), String> {
        if self.pending.is_some() || self.answered.as_ref() == Some(&question) {
            return Ok(());
        }
        let asked = question.clone();
        match spawn(ctx, move || work(asked)) {
            Ok(receive) => {
                self.pending = Some((question, receive));
                Ok(())
            }
            Err(error) => {
                self.answered = Some(question);
                Err(error)
            }
        }
    }
}

/// Run `work` on a worker and repaint when it ends. Dropping the receiver discards its result.
fn spawn<T: Send + 'static>(ctx: &egui::Context, work: impl FnOnce() -> T + Send + 'static) -> Result<Receiver<T>, String> {
    let (send, receive) = mpsc::sync_channel(1);
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("pcbcraft-kicad-browse".into())
        .spawn(move || {
            // Repaint also when the work panics, so its disconnect is noticed.
            struct Wake(egui::Context);
            impl Drop for Wake {
                fn drop(&mut self) {
                    self.0.request_repaint();
                }
            }
            let _wake = Wake(ctx);
            let _ = send.send(work());
        })
        .map_err(|error| error.to_string())?;
    Ok(receive)
}

/// A worker's result once it has one; `None` while it runs.
fn finished<T>(receive: &Receiver<T>) -> Option<Finished<T>> {
    match receive.try_recv() {
        Ok(result) => Some(Finished::Done(result)),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Finished::Lost),
    }
}

/// The previewed symbol, converted as an import would convert it.
#[derive(Debug)]
struct Preview {
    position: usize,
    converted: Result<Box<ConvertedLibrarySymbol>, String>,
    /// The unit drawn, by position.
    unit: usize,
    /// Draw the destination's symbol of the same ID instead.
    in_library: bool,
    camera: crate::library_preview::Camera,
}

/// A preview's result: the converted symbol and, with a destination, what importing it does.
type Previewed = (Result<Box<ConvertedLibrarySymbol>, String>, Option<Result<Status, String>>);

/// Where a started import ends up: its job, and the destination it writes to.
#[derive(Debug)]
struct Import {
    job: u64,
    source: String,
    /// How many symbols it was asked to write.
    count: usize,
    /// It only verifies a symbol an earlier import left unconfirmed.
    verifying: bool,
}

/// The **Import from KiCad…** window's state; see the module documentation.
#[derive(Debug, Default)]
pub(crate) struct State {
    opened: Option<Arc<Opened>>,
    opening: Option<Receiver<Result<Option<Found>, String>>>,
    /// The folder whose libraries can be opened one after the other.
    folder: Option<Folder>,
    /// The folder's libraries are listed in place of the open library's symbols.
    browsing: bool,
    query: String,
    show: Show,
    /// The positions the table lists, for the query and filter in `listed`.
    rows: Vec<usize>,
    listed: Option<(String, Show, u64)>,
    /// Counts changes that the Selected and Can't import filters depend on.
    epoch: u64,
    selected: BTreeSet<usize>,
    /// Native IDs for the symbols to import as a copy.
    copies: BTreeMap<usize, String>,
    current: Option<usize>,
    /// Scroll the table to the current row once.
    reveal: bool,
    destination: Option<Arc<Destination>>,
    /// The chosen destination's source ID; empty while there is no writable library.
    into: String,
    selection: Check<Result<Checked, String>>,
    /// The selection's statuses, from its last check.
    statuses: BTreeMap<usize, Status>,
    /// Why that selection doesn't fit into the destination, if so; it can't be imported then.
    overflow: Option<String>,
    previewing: Check<Previewed>,
    preview: Option<Preview>,
    /// Statuses found for symbols that needn't be chosen any more.
    known: BTreeMap<usize, Status>,
    /// What the last imports into the chosen destination did.
    results: BTreeMap<usize, Status>,
    importing: Option<Import>,
    /// The first symbol the last import saved: its destination and native ID.
    saved: Option<(String, String)>,
    error: Option<String>,
    /// Why the last check of the destination couldn't tell; gone with the next one that can.
    check_error: Option<String>,
    /// How a verification ended, until the selection changes.
    notice: Option<String>,
    compact: usize,
    /// Focus the search field once.
    focus: bool,
}

impl State {
    /// An empty window importing into the source `into`.
    fn new(into: String) -> Self {
        Self { into, ..Self::default() }
    }

    /// Read the library at `path`, or list the libraries of the folder it is, on a worker. What
    /// is open stays until that succeeds.
    fn open(&mut self, ctx: &egui::Context, path: PathBuf) -> Result<(), String> {
        self.start_opening(ctx, move || Found::read(&path).map(Some))
    }

    /// Open what `read` gives, or keep what is open when it gives nothing. One at a time.
    fn start_opening(&mut self, ctx: &egui::Context, read: impl FnOnce() -> Result<Option<Found>, String> + Send + 'static) -> Result<(), String> {
        if self.opening.is_some() {
            return Err("A KiCad symbol library is already being opened.".into());
        }
        if self.importing.is_some() {
            return Err("Wait for the running import to finish.".into());
        }
        self.opening = Some(spawn(ctx, read)?);
        self.error = None;
        Ok(())
    }

    /// Show a newly read library; everything chosen in the one before goes with it. The listed
    /// folder stays for a library from it.
    fn show_library(&mut self, opened: Opened) {
        let into = std::mem::take(&mut self.into);
        let folder = self.folder.take().filter(|folder| opened.path.parent() == Some(folder.path.as_path()));
        *self = Self { opened: Some(Arc::new(opened)), into, folder, focus: true, compact: self.compact, ..Self::default() };
        self.list();
        self.current = self.rows.first().copied();
    }

    /// List the libraries of `folder`; the open library and its selection stay until one of them
    /// is opened.
    fn show_folder(&mut self, folder: Folder) {
        self.folder = Some(folder);
        self.browsing = true;
        self.focus = true;
    }

    /// Whether the symbol at `position` can be chosen.
    fn choosable(&self, position: usize) -> bool {
        self.opened.as_ref().is_some_and(|opened| opened.problem(position).is_none())
    }

    /// What is known of importing the symbol at `position`.
    fn status(&self, position: usize) -> Option<Status> {
        if let Some(problem) = self.opened.as_ref()?.problem(position) {
            return Some(Status::Refused(problem.to_owned()));
        }
        // Why a symbol wasn't written outlasts the check that finds it still new.
        if let Some(failed) = self.results.get(&position).filter(|status| status.failed()) {
            return Some(failed.clone());
        }
        if self.selected.contains(&position) {
            return self.statuses.get(&position).or_else(|| self.results.get(&position)).cloned();
        }
        self.results.get(&position).or_else(|| self.known.get(&position)).cloned()
    }

    /// Rebuild the listed rows when the query, the filter or what the filter depends on changed.
    /// Every word of the query must occur in the name, description, keywords or footprint.
    fn list(&mut self) {
        let Some(opened) = self.opened.clone() else { return };
        let epoch = if self.show == Show::All { 0 } else { self.epoch };
        let key = (self.query.trim().to_lowercase(), self.show, epoch);
        if self.listed.as_ref() == Some(&key) {
            return;
        }
        let words: Vec<&str> = key.0.split_whitespace().collect();
        let symbols = opened.library.symbols();
        self.rows = (0..symbols.len())
            .filter(|&position| match self.show {
                Show::All => true,
                Show::Selected => self.selected.contains(&position),
                Show::Refused => matches!(self.status(position), Some(Status::Refused(_))),
            })
            .filter(|&position| {
                if words.is_empty() {
                    return true;
                }
                let symbol = &symbols[position];
                let fields = [Some(&symbol.name), symbol.description.as_ref(), symbol.keywords.as_ref(), symbol.footprint.as_ref()];
                let text: Vec<String> = fields.into_iter().flatten().map(|field| field.to_lowercase()).collect();
                words.iter().all(|word| text.iter().any(|field| field.contains(word)))
            })
            .collect();
        self.listed = Some(key);
        self.reveal = true;
    }

    /// Choose the symbol at `position` for import, or no longer. Refuses one that can't be
    /// imported and one past the most an import takes.
    fn choose(&mut self, position: usize, chosen: bool) -> Result<(), String> {
        self.notice = None;
        if !chosen {
            self.copies.remove(&position);
            if self.selected.remove(&position) {
                self.forget_failure(position);
                self.epoch += 1;
            }
            return Ok(());
        }
        if !self.choosable(position) {
            return Err("This symbol can't be imported.".into());
        }
        if !self.selected.contains(&position) && self.selected.len() == MAX_CHOICES {
            return Err(format!("One import takes at most {MAX_CHOICES} symbols."));
        }
        if self.selected.insert(position) {
            self.forget_failure(position);
        }
        self.epoch += 1;
        Ok(())
    }

    /// Drop why the symbol at `position` wasn't written, once its choice changed.
    fn forget_failure(&mut self, position: usize) {
        if self.results.get(&position).is_some_and(Status::failed) {
            self.results.remove(&position);
        }
    }

    /// Drop why symbols weren't written, when another attempt starts or an unconfirmed write
    /// was verified.
    fn forget_failures(&mut self) {
        self.results.retain(|_, status| !status.failed());
        self.epoch += 1;
    }

    /// Choose every listed symbol that can be imported, up to what one import takes; the error
    /// says that some were left out.
    fn choose_listed(&mut self) -> Result<(), String> {
        for position in self.rows.clone() {
            if self.choosable(position) && !matches!(self.status(position), Some(Status::Refused(_))) {
                self.choose(position, true)?;
            }
        }
        Ok(())
    }

    /// Choose none.
    fn choose_none(&mut self) {
        self.selected.clear();
        self.copies.clear();
        self.forget_failures();
    }

    /// Move the previewed symbol one listed row down or up.
    fn step(&mut self, forward: bool) {
        let at = self.current.and_then(|current| self.rows.iter().position(|&row| row == current));
        let next = match (at, forward) {
            (Some(at), true) => (at + 1).min(self.rows.len().saturating_sub(1)),
            (Some(at), false) => at.saturating_sub(1),
            (None, true) => 0,
            (None, false) => self.rows.len().saturating_sub(1),
        };
        if let Some(&position) = self.rows.get(next) {
            self.current = Some(position);
            self.reveal = true;
        }
    }

    /// Import the symbol at `position` as a copy under `id`, or under its own ID.
    fn copy_as(&mut self, position: usize, id: Option<String>) -> Result<(), String> {
        self.forget_failure(position);
        match id {
            Some(id) => {
                self.choose(position, true)?;
                self.copies.insert(position, id);
            }
            None => {
                self.copies.remove(&position);
            }
        }
        Ok(())
    }

    /// A native ID to offer for a copy of the symbol at `position`.
    fn suggested_copy(&self, position: usize) -> String {
        const SUFFIX: &str = "-kicad";
        let id = self.opened.as_ref().and_then(|opened| opened.library.native_id(position)?.ok().map(str::to_owned)).unwrap_or_default();
        let kept: String = id.chars().take(64 - SUFFIX.len()).collect();
        format!("{}{SUFFIX}", kept.trim_end_matches('-'))
    }

    /// The question importing `positions` into the destination asks.
    fn question(&self, positions: Vec<usize>) -> Question {
        let symbols = self.opened.as_ref().map(|opened| opened.library.symbols()).unwrap_or_default();
        let choices = positions
            .iter()
            .filter_map(|position| Some(Choice { name: symbols.get(*position)?.name.clone(), copy_as: self.copies.get(position).cloned() }))
            .collect();
        Question { target: self.destination.as_ref().map(|destination| destination.target.clone()), positions, choices }
    }

    /// Whether the statuses answer for the selection as it is now.
    fn checked(&self) -> bool {
        self.selection.answered.as_ref() == Some(&self.question(self.selected.iter().copied().collect()))
    }

    /// The chosen symbols an import would write; empty while the selection is being checked and
    /// when they don't fit into the destination.
    fn importable(&self) -> Vec<Choice> {
        if !self.checked() || self.overflow.is_some() {
            return Vec::new();
        }
        let new = self.selected.iter().copied().filter(|position| self.statuses.get(position) == Some(&Status::New)).collect();
        self.question(new).choices
    }

    /// Point the checks at `target`, whose symbol IDs the catalog knows up to the revisions in
    /// `remembered`. A changed destination is read again and its statuses with it.
    fn target(&mut self, target: Option<Target>, remembered: impl FnOnce(&Target) -> BTreeMap<String, u32>) {
        if self.destination.as_ref().map(|destination| &destination.target) == target.as_ref() {
            return;
        }
        let source = |target: Option<&Target>| target.map(|target| target.source.clone());
        if source(self.destination.as_ref().map(|destination| &destination.target)) != source(target.as_ref()) {
            self.results.clear();
            self.saved = None;
        }
        self.destination = target.map(|target| Arc::new(Destination { remembered: remembered(&target), target, loaded: OnceLock::new() }));
        self.statuses.clear();
        self.overflow = None;
        self.known.clear();
        self.check_error = None;
        self.selection.answered = None;
        self.previewing.answered = None;
        self.epoch += 1;
    }

    /// Take what the workers finished, then ask what is open: what the chosen symbols come to
    /// and how the current one converts. Call once per frame.
    fn update(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.opening.as_ref().and_then(finished) {
            self.opening = None;
            match result {
                Finished::Done(Ok(Some(Found::Library(opened)))) => self.show_library(opened),
                Finished::Done(Ok(Some(Found::Folder(folder)))) => self.show_folder(folder),
                Finished::Done(Ok(None)) => {}
                Finished::Done(Err(error)) => self.error = Some(error),
                Finished::Lost => self.error = Some("Opening the KiCad symbol library stopped unexpectedly.".into()),
            }
        }
        let Some(opened) = self.opened.clone() else { return };
        self.take_selection();
        self.take_preview();
        let mut failed = None;
        let question = self.question(self.selected.iter().copied().collect());
        if question.choices.is_empty() || question.target.is_none() {
            self.selection.answered = Some(question);
            self.statuses.clear();
            self.overflow = None;
        } else if let Some(destination) = self.destination.clone() {
            let opened = opened.clone();
            failed = self.selection.ask(ctx, question, move |question| destination.check(&opened, &question.choices)).err();
        }
        if let Some(current) = self.current {
            let destination = self.destination.clone();
            let question = self.question(vec![current]);
            let asked = self.previewing.ask(ctx, question, move |question| {
                let converted = opened.library.convert(current).map(Box::new);
                let status = destination.map(|destination| {
                    destination
                        .check(&opened, &question.choices)
                        .and_then(|checked| checked.statuses.into_iter().next().ok_or("nothing was checked".into()))
                });
                (converted, status)
            });
            failed = failed.or(asked.err());
        }
        if let Some(error) = failed {
            self.error = Some(error);
        }
    }

    /// Adopt a finished check of the selection, unless the selection or the destination changed.
    fn take_selection(&mut self) {
        let Some((question, result)) = self.selection.take() else { return };
        if question != self.question(self.selected.iter().copied().collect()) {
            return;
        }
        match result {
            Finished::Done(Ok(Checked { statuses, overflow })) => {
                // As for the preview: one that failed on the destination is asked again.
                if self.check_error.take().is_some() {
                    self.previewing.answered = None;
                }
                self.overflow = overflow;
                self.statuses = question.positions.iter().copied().zip(statuses).collect();
                for (position, status) in &self.statuses {
                    // A refusal can come from another chosen symbol, and a copy's status from its ID.
                    if !self.copies.contains_key(position) && !matches!(status, Status::Refused(_)) {
                        self.known.insert(*position, status.clone());
                    }
                }
                self.epoch += 1;
            }
            Finished::Done(Err(error)) => self.check_failed(error),
            Finished::Lost => self.check_failed("Checking the chosen symbols stopped unexpectedly.".into()),
        }
        self.selection.answered = Some(question);
    }

    /// Report a check that couldn't tell. Nothing is known of the chosen symbols then, and the
    /// next check reads the destination again instead of repeating this failure.
    fn check_failed(&mut self, error: String) {
        self.check_error = Some(error);
        self.read_destination_again();
        self.epoch += 1;
    }

    /// Forget what is known of the chosen symbols and read the destination again for the next check.
    fn read_destination_again(&mut self) {
        self.statuses.clear();
        self.overflow = None;
        self.selection.answered = None;
        if let Some(destination) = &self.destination {
            let (target, remembered) = (destination.target.clone(), destination.remembered.clone());
            self.destination = Some(Arc::new(Destination { target, remembered, loaded: OnceLock::new() }));
        }
    }

    /// Adopt a finished preview, unless another symbol or destination is shown by now.
    fn take_preview(&mut self) {
        let Some((question, result)) = self.previewing.take() else { return };
        let Some(position) = self.current.filter(|current| question == self.question(vec![*current])) else { return };
        match result {
            Finished::Done((converted, status)) => {
                match status {
                    Some(Ok(status)) => {
                        // The destination can be read again, so a selection that failed on it is asked again.
                        if self.check_error.take().is_some() {
                            self.selection.answered = None;
                        }
                        if !self.copies.contains_key(&position) {
                            self.known.insert(position, status);
                        }
                    }
                    Some(Err(error)) => self.check_failed(error),
                    None => {
                        if let Err(reason) = &converted {
                            self.known.insert(position, Status::Refused(reason.clone()));
                        }
                    }
                }
                self.epoch += 1;
                // The same symbol keeps its zoom and unit when only its status was asked again.
                match self.preview.as_mut().filter(|preview| preview.position == position) {
                    Some(preview) => preview.converted = converted,
                    None => self.preview = Some(Preview { position, converted, unit: 0, in_library: false, camera: Default::default() }),
                }
            }
            Finished::Lost => self.error = Some("Previewing the symbol stopped unexpectedly.".into()),
        }
        self.previewing.answered = Some(question);
    }

    /// Record what an import into `source` did with its `symbols`, an import summary's entries.
    /// Imported symbols are no longer chosen; the others stay chosen, to be tried again.
    fn finish_import(&mut self, source: String, symbols: &[Value]) {
        let Some(opened) = self.opened.clone() else { return };
        let positions: BTreeMap<&str, usize> = (0..opened.library.symbols().len())
            .filter(|&position| opened.problem(position).is_none())
            .map(|position| (opened.library.symbols()[position].name.as_str(), position))
            .collect();
        self.saved = None;
        for entry in symbols {
            let Some(&position) = entry["name"].as_str().and_then(|name| positions.get(name)) else { continue };
            let status = Status::read(entry);
            if status == Status::Imported {
                self.selected.remove(&position);
                self.copies.remove(&position);
                if self.saved.is_none() {
                    self.saved = entry["id"].as_str().map(|id| (source.clone(), id.to_owned()));
                }
            }
            self.results.insert(position, status);
        }
        // The folder changed even when the catalog couldn't take the change in.
        self.known.clear();
        self.previewing.answered = None;
        self.read_destination_again();
        self.epoch += 1;
    }

    /// The chosen symbols counted by what importing them does, for one line under the table.
    fn summary(&self) -> String {
        if self.selected.is_empty() {
            let imported = self.results.values().filter(|status| **status == Status::Imported).count();
            return if imported > 0 { format!("{imported} imported") } else { "No symbols selected".into() };
        }
        let selected = format!("{} selected (max {MAX_CHOICES})", self.selected.len());
        if self.destination.is_none() {
            return selected;
        }
        if !self.checked() {
            return format!("{selected} · checking…");
        }
        let statuses: Vec<Status> = self.selected.iter().filter_map(|&position| self.status(position)).collect();
        let count = |wanted: fn(&Status) -> bool| statuses.iter().filter(|status| wanted(status)).count();
        let parts = [
            (count(|status| *status == Status::New), "new"),
            (count(|status| *status == Status::Available), "already in the library"),
            (count(|status| *status == Status::Differs), "different, skipped"),
            (count(|status| matches!(status, Status::Refused(_))), "can't be imported"),
            (count(|status| matches!(status, Status::NotWritten(_))), "not written"),
            (count(|status| matches!(status, Status::Unconfirmed(_))), "unconfirmed"),
            (count(|status| *status == Status::NotAttempted), "not attempted"),
        ];
        let parts: Vec<String> = parts.into_iter().filter(|(count, _)| *count > 0).map(|(count, what)| format!("{count} {what}")).collect();
        if parts.is_empty() { selected } else { format!("{selected} · {}", parts.join(", ")) }
    }
}

impl Import {
    /// What it is doing, `begun` symbols in.
    fn progress(&self, begun: usize) -> String {
        match (self.verifying, begun) {
            (true, _) => "Verifying the unconfirmed symbol…".into(),
            (_, 0) => "Preparing the import…".into(),
            (_, begun) => format!("Importing symbol {begun} of {}…", self.count.max(begun)),
        }
    }
}

/// The highest symbol revisions the catalog has seen in `target`'s library, by ID.
fn remembered(libraries: &pcbcraft_engine::library::sources::Catalog, target: &Target) -> BTreeMap<String, u32> {
    libraries.highest_revisions(&target.library, Kind::Symbol)
}

#[cfg(test)]
mod tests;
