//! Browser recovery of unsaved work. While the open project has unsaved changes, each tab keeps
//! one recovery entry in the browser's local storage: a snapshot and the edits made since it,
//! in the desktop recovery format ([`pcbcraft_engine::recovery_journal`]). Browser storage
//! cannot append, so an entry is kept under several keys that hold the same bytes as the
//! desktop files:
//!
//! - `pcbcraft.recovery/<id>.time`: when the entry last changed, in Unix seconds;
//! - `pcbcraft.recovery/<id>.pc`: the snapshot, exactly as in a desktop `<id>.pc` file;
//! - `pcbcraft.recovery/<id>.journal`: the journal's version line and header frame;
//! - `pcbcraft.recovery/<id>.journal.<n>`: record frame `n`, from 0. Read in order after the
//!   header, they are the desktop `<id>.journal` file.
//!
//! The entry exists only while the project differs from its last real save, so a download,
//! which never confirms that the project was kept, leaves it in place. Replacing or closing
//! the project after the person chose not to save it removes the entry.
//!
//! A new snapshot is written before the journal that continues it, and the old records are
//! removed before the new journal header is written, so a tab that dies between two writes
//! leaves the last complete state: either the old snapshot and its journal, or the new snapshot
//! whose generation the old header does not name. A failed write keeps the last complete entry,
//! stops recording for this tab and leaves one notice; editing goes on.
//!
//! Each tab holds a Web Lock named for its own token, and a tab that recovers an entry holds a
//! lock named for that entry, so other tabs never offer, recover or remove an entry that is
//! still in use. A browser without the Web Locks API cannot tell, so all entries but the tab's
//! own are offered there.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use base64::Engine as _;
use pcbcraft_engine::{
    Project, Session,
    edits::{CommittedEdit, EditObserver},
    persistence::{Documents, decode_documents, encode_deflated_packed_documents, encode_documents},
    recovery_journal::{self as journal, Header, Stop},
};

/// Prefix of every key this module writes to browser storage.
pub(crate) const PREFIX: &str = "pcbcraft.recovery/";
/// Start of the status-bar notice once recording stops.
pub(crate) const OFF: &str = "Unsaved work isn’t being kept for recovery";
/// Shown when a tab cannot reach browser storage at all.
pub(crate) const UNAVAILABLE: &str = "Browser storage is unavailable, so unsaved work can't be recovered in this tab.";
/// Shown when an entry is in use by another tab, already taken or gone.
const BUSY: &str = "The recovery entry is busy or no longer available. List entries again.";
/// A record may hold at least this many bytes even when the snapshot is smaller.
const RECORD_FLOOR_BYTES: usize = 64 * 1024;
/// The journal is replaced by a new snapshot once it holds more than twice the snapshot's
/// bytes, or this many if that is larger.
const REBASE_FLOOR_BYTES: usize = 256 * 1024;
/// Entries no tab holds are removed after this long without a change.
const RETENTION_SECONDS: u64 = 14 * 24 * 60 * 60;
/// At most this many entries no tab holds are kept, newest first.
const RETENTION_ENTRIES: usize = 8;
/// Entry ids are a project UUID, a tab token and a time stamp.
const MAX_ID_LEN: usize = 80;

/// The browser's key-value storage, or a stand-in for tests. Values are bytes; failures are
/// messages for the person.
pub(crate) trait Store: Send + Sync + std::fmt::Debug {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String>;
    fn set(&self, key: &str, bytes: &[u8]) -> Result<(), String>;
    fn remove(&self, key: &str);
    /// Every key that starts with [`PREFIX`].
    fn keys(&self) -> Result<Vec<String>, String>;
}

pub(crate) type Shared = Arc<dyn Store>;

/// This tab's token: 8 random hexadecimal digits, the same for the life of the page.
pub(crate) fn tab() -> &'static str {
    static TAB: OnceLock<String> = OnceLock::new();
    TAB.get_or_init(|| {
        let mut bytes = [0; 4];
        if pcbcraft_engine::id_entropy::fill(&mut bytes).is_err() {
            bytes = u32::try_from(now_millis() & u64::from(u32::MAX)).unwrap_or_default().to_le_bytes();
        }
        format!("{:08x}", u32::from_le_bytes(bytes))
    })
}

/// The Web Lock a tab holds for as long as it is open.
pub(crate) fn tab_lock(tab: &str) -> String {
    format!("pcbcraft-recovery-{tab}")
}

/// The Web Lock a tab holds while it has claimed entry `id`.
pub(crate) fn entry_lock(id: &str) -> String {
    format!("pcbcraft-recovery-entry-{id}")
}

fn key(id: &str, part: &str) -> String {
    format!("{PREFIX}{id}.{part}")
}

fn record_key(id: &str, index: usize) -> String {
    key(id, &format!("journal.{index}"))
}

#[cfg(target_arch = "wasm32")]
fn now_millis() -> u64 {
    // Whole milliseconds since 1970 fit a `u64`; a clock before 1970 reads as 0.
    js_sys::Date::now().max(0.0) as u64
}

#[cfg(not(target_arch = "wasm32"))]
fn now_millis() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |time| u64::try_from(time.as_millis()).unwrap_or(u64::MAX))
}

/// A fresh entry id for this tab's project `project`: distinct for every entry the tab starts.
fn new_entry_id(project: uuid::Uuid, tab: &str) -> String {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = now_millis();
    let mut last = LAST.load(Ordering::Relaxed);
    let stamp = loop {
        let stamp = last.saturating_add(1).max(now);
        match LAST.compare_exchange_weak(last, stamp, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break stamp,
            Err(seen) => last = seen,
        }
    };
    format!("{project}-{tab}-{stamp:x}")
}

/// Ids are lower-case hexadecimal digits and hyphens, so no id runs into a key's part.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID_LEN && id.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c) || c == '-')
}

/// The project UUID and tab token an id starts with.
fn id_parts(id: &str) -> (Option<&str>, Option<&str>) {
    let project = id.get(..36).filter(|prefix| uuid::Uuid::try_parse(prefix).is_ok());
    let tab = project.and_then(|_| id.get(37..45)).filter(|_| id.as_bytes().get(36) == Some(&b'-'));
    (project, tab)
}

/// Whether another tab holds entry `id`, as its writer or by having claimed it.
fn in_use(id: &str, held: &dyn Fn(&str) -> bool) -> bool {
    let (_, writer) = id_parts(id);
    writer == Some(tab()) || writer.is_some_and(|writer| held(&tab_lock(writer))) || held(&entry_lock(id))
}

fn random_generation() -> String {
    let mut bytes = [0; 12];
    if pcbcraft_engine::id_entropy::fill(&mut bytes).is_err() {
        bytes[..8].copy_from_slice(&now_millis().to_le_bytes());
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What is stored for one entry id.
#[derive(Debug, Default)]
struct Stored {
    snapshot: bool,
    time: Option<u64>,
}

/// Every entry id in the store with what it has.
fn scan(store: &dyn Store) -> Result<BTreeMap<String, Stored>, String> {
    let mut entries = BTreeMap::<String, Stored>::new();
    for name in store.keys()? {
        let Some((id, part)) = name.strip_prefix(PREFIX).and_then(|name| name.split_once('.')) else { continue };
        if !valid_id(id) {
            continue;
        }
        let entry = entries.entry(id.to_owned()).or_default();
        match part {
            "pc" => entry.snapshot = true,
            "time" => entry.time = store.get(&name)?.and_then(|bytes| String::from_utf8(bytes).ok()?.parse().ok()),
            _ => {}
        }
    }
    Ok(entries)
}

/// Remove every key of entry `id`.
fn remove_entry(store: &dyn Store, id: &str) -> Result<(), String> {
    let start = key(id, "");
    for name in store.keys()?.iter().filter(|name| name.starts_with(&start)) {
        store.remove(name);
    }
    Ok(())
}

/// Remove entries no tab holds that are older than the retention age, have no snapshot, or are
/// beyond the newest [`RETENTION_ENTRIES`].
fn prune(store: &dyn Store, held: &dyn Fn(&str) -> bool) -> Result<(), String> {
    let now = now_millis() / 1000;
    let mut kept = Vec::new();
    for (id, stored) in scan(store)? {
        if in_use(&id, held) {
            continue;
        }
        match stored.time {
            Some(time) if stored.snapshot && now.saturating_sub(time) <= RETENTION_SECONDS => kept.push((time, id)),
            _ => remove_entry(store, &id)?,
        }
    }
    kept.sort_unstable_by(|a, b| b.cmp(a));
    for (_, id) in kept.iter().skip(RETENTION_ENTRIES) {
        remove_entry(store, id)?;
    }
    Ok(())
}

/// The newest edit not yet recorded. Only the newest is kept: a record holds the documents an
/// edit produced, so it covers every edit since the last one recorded.
#[derive(Debug, Default)]
struct Pending(Mutex<Option<CommittedEdit>>);

impl Pending {
    fn take(&self) -> Option<CommittedEdit> {
        self.0.lock().ok().and_then(|mut pending| pending.take())
    }
}

impl EditObserver for Pending {
    /// A new root is seen by the recorder as a project it did not record, which it snapshots.
    fn opened(&self, _project: Arc<Project>) {}

    fn committed(&self, edit: CommittedEdit) {
        if let Ok(mut pending) = self.0.lock() {
            *pending = Some(edit);
        }
    }
}

/// The entry this tab writes and the state it ends with.
#[derive(Debug)]
struct Live {
    id: String,
    project_id: uuid::Uuid,
    root: u64,
    recorded: Arc<Project>,
    documents: Documents,
    sha256: String,
    snapshot_bytes: usize,
    journal_bytes: usize,
    records: usize,
}

impl Live {
    /// Write the first snapshot of a new entry. A failure removes what was written.
    fn start(store: &dyn Store, tab: &str, project: Arc<Project>, root: u64) -> Result<Self, String> {
        let documents = encode_documents(Arc::clone(&project))?;
        let mut live = Self {
            id: new_entry_id(project.id(), tab),
            project_id: project.id(),
            root,
            recorded: project,
            sha256: journal::documents_sha256(&documents),
            documents,
            snapshot_bytes: 0,
            journal_bytes: 0,
            records: 0,
        };
        // The time comes first, so retention never takes a half-written entry for a stale one.
        let started = touch(store, &live.id).and_then(|()| live.rebase(store));
        if let Err(error) = started {
            // Nothing of a first snapshot that failed is worth keeping.
            if let Err(cleanup) = remove_entry(store, &live.id) {
                log::warn!("recovery: could not remove a failed entry: {cleanup}");
            }
            return Err(error);
        }
        Ok(live)
    }

    /// Replace the snapshot with the recorded documents and start an empty journal for it.
    fn rebase(&mut self, store: &dyn Store) -> Result<(), String> {
        let packed = encode_deflated_packed_documents(self.documents.clone())?;
        let header = Header { generation: random_generation(), base_sha256: self.sha256.clone() };
        let snapshot = journal::encode_snapshot(&header, &packed)?;
        // Check the snapshot loads as this state before it replaces the last usable one.
        let (loaded, documents) = journal::decode_snapshot(&snapshot)?;
        if loaded.generation != header.generation || documents != self.documents {
            return Err("the recovery snapshot does not match the project".to_owned());
        }
        store.set(&key(&self.id, "pc"), &snapshot)?;
        for index in 0..self.records {
            store.remove(&record_key(&self.id, index));
        }
        self.records = 0;
        let start = journal::journal_start(&header)?;
        store.set(&key(&self.id, "journal"), &start)?;
        self.snapshot_bytes = snapshot.len();
        self.journal_bytes = start.len();
        Ok(())
    }

    /// Record `project`, the result of `edit` when there is one, as a journal record, or as a
    /// new snapshot when the journal has grown past its limit or the edit is too large.
    fn record(&mut self, store: &dyn Store, project: Arc<Project>, edit: Option<&CommittedEdit>) -> Result<(), String> {
        let after = encode_documents(Arc::clone(&project))?;
        let after_sha256 = journal::documents_sha256(&after);
        let rebase_at = self.snapshot_bytes.saturating_mul(2).max(REBASE_FLOOR_BYTES);
        let limit = self.snapshot_bytes.max(RECORD_FLOOR_BYTES);
        let payload = match edit {
            Some(edit) if self.journal_bytes <= rebase_at => {
                journal::encode_record(edit, &self.documents, &self.sha256, &after, &after_sha256, limit)?
            }
            _ => None,
        };
        let (before, before_sha256) = (std::mem::replace(&mut self.documents, after), std::mem::replace(&mut self.sha256, after_sha256));
        let written = match payload {
            Some(payload) => journal::frame(&payload).and_then(|frame| {
                store.set(&record_key(&self.id, self.records), &frame)?;
                self.records += 1;
                self.journal_bytes = self.journal_bytes.saturating_add(frame.len());
                Ok(())
            }),
            None => self.rebase(store),
        };
        if let Err(error) = written.and_then(|()| touch(store, &self.id)) {
            // Stored is the state before this one, or this one if only the time failed; either is
            // complete. Recording stops, so what this tab remembers no longer matters.
            self.documents = before;
            self.sha256 = before_sha256;
            return Err(error);
        }
        self.recorded = project;
        Ok(())
    }
}

fn touch(store: &dyn Store, id: &str) -> Result<(), String> {
    store.set(&key(id, "time"), (now_millis() / 1000).to_string().as_bytes())
}

/// This tab's recorder. It keeps an entry only while the project has unsaved changes.
#[derive(Debug)]
pub(crate) struct Recorder {
    store: Option<Shared>,
    tab: String,
    pending: Arc<Pending>,
    attached: bool,
    entry: Option<Live>,
    notice: Option<String>,
    /// Browser storage could not be opened, which is said once there is work to keep.
    unavailable: bool,
}

impl Default for Recorder {
    fn default() -> Self {
        Self { store: None, tab: tab().to_owned(), pending: Arc::default(), attached: false, entry: None, notice: None, unavailable: false }
    }
}

impl Recorder {
    /// Record into `store`, or only report that recovery is off when there is none.
    pub(crate) fn new(store: Option<Shared>) -> Self {
        Self { unavailable: store.is_none(), store, ..Self::default() }
    }

    /// The notice for the status bar once recording stopped, shown until the tab closes.
    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The project and history root the stored entry holds, once it holds one.
    pub(crate) fn stored(&self) -> Option<(uuid::Uuid, u64)> {
        self.entry.as_ref().map(|live| (live.project_id, live.root))
    }

    /// Follow the session once per frame. `dirty` says whether the project differs from its last
    /// real save; a download does not change it.
    pub(crate) fn tick(&mut self, session: &mut Session, dirty: bool) {
        let Some(store) = self.store.clone() else {
            if self.unavailable && dirty && self.notice.is_none() && session.project().is_some() {
                self.notice = Some(format!("{OFF}: browser storage is unavailable"));
            }
            return;
        };
        if !self.attached {
            self.attached = true;
            session.observe_edits(Some(self.pending.clone()));
        }
        let edit = self.pending.take();
        let current = session.snapshot().filter(|_| dirty);
        let target = current.as_ref().map(|project| (project.id(), session.history_root_revision()));
        if let Some(live) = self.entry.take_if(|live| target != Some((live.project_id, live.root)))
            && let Err(error) = remove_entry(store.as_ref(), &live.id)
        {
            log::warn!("recovery: could not remove the entry of a saved or closed project: {error}");
        }
        let Some(project) = current.filter(|_| self.notice.is_none()) else { return };
        let result = match &mut self.entry {
            Some(live) if Arc::ptr_eq(&live.recorded, &project) => Ok(()),
            Some(live) => live.record(store.as_ref(), Arc::clone(&project), edit.as_ref().filter(|edit| Arc::ptr_eq(&edit.project, &project))),
            None => Live::start(store.as_ref(), &self.tab, project, session.history_root_revision()).map(|live| self.entry = Some(live)),
        };
        if let Err(error) = result {
            log::warn!("recovery: {error}");
            self.notice = Some(format!("{OFF}: {error}"));
        }
    }
}

/// A candidate for the recovery offer, as on the desktop.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) id: String,
    /// The UUID of the project the entry holds.
    pub(crate) project_id: Option<String>,
    /// When the entry last changed.
    pub(crate) modified_unix_seconds: Option<u64>,
}

/// What [`recover`] found for an entry.
#[derive(Debug)]
pub(crate) struct Recovered {
    pub(crate) project: Arc<Project>,
    /// Why replay ended early, if it did.
    pub(crate) stop: Option<Stop>,
}

/// This tab's hold on an entry for a decision. Dropping it keeps the entry for a later start.
#[derive(Debug)]
pub(crate) struct Claim {
    store: Shared,
    id: String,
}

impl Claim {
    /// Remove the claimed entry after an explicit discard, or once this tab's own entry holds
    /// the recovered work.
    pub(crate) fn discard(mut self) -> Result<(), String> {
        let removed = remove_entry(self.store.as_ref(), &self.id);
        release(&std::mem::take(&mut self.id));
        removed
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        release(&self.id);
    }
}

#[cfg(target_arch = "wasm32")]
fn release(id: &str) {
    if !id.is_empty() {
        web::release(&entry_lock(id));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn release(_id: &str) {}

/// List entries no other tab holds, for all projects or one project UUID, newest first. Entries
/// past retention are removed first.
pub(crate) fn list(store: &Shared, project_id: Option<&str>, held: &dyn Fn(&str) -> bool) -> Result<Vec<Entry>, String> {
    prune(store.as_ref(), held)?;
    let mut entries: Vec<Entry> = scan(store.as_ref())?
        .into_iter()
        .filter(|(id, stored)| stored.snapshot && !in_use(id, held))
        .map(|(id, stored)| Entry { project_id: id_parts(&id).0.map(str::to_owned), modified_unix_seconds: stored.time, id })
        .filter(|entry| project_id.is_none_or(|filter| entry.project_id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(filter))))
        .collect();
    entries.sort_by(|a, b| b.modified_unix_seconds.cmp(&a.modified_unix_seconds).then_with(|| a.id.cmp(&b.id)));
    Ok(entries)
}

/// Take entry `id` for a decision, unless another tab holds it. The caller has already taken
/// its Web Lock, so `held` does not report it.
fn claim(store: &Shared, id: &str, held: &dyn Fn(&str) -> bool) -> Result<Claim, String> {
    let claim = Claim { store: Arc::clone(store), id: id.to_owned() };
    if !valid_id(id) {
        return Err("Invalid recovery entry ID.".into());
    }
    if in_use(id, held) || store.get(&key(id, "pc"))?.is_none() {
        return Err(BUSY.into());
    }
    Ok(claim)
}

/// Read entry `id`: its snapshot, then each journal record that continues it. A torn or
/// inconsistent record ends replay with the state before it; an unreadable snapshot or an
/// unsupported journal is an error that keeps the entry.
pub(crate) fn recover(store: &Shared, id: &str, held: &dyn Fn(&str) -> bool) -> Result<(Claim, Recovered), String> {
    let claim = claim(store, id, held)?;
    let snapshot = store.get(&key(id, "pc"))?.ok_or(BUSY)?;
    let (header, mut documents) = journal::decode_snapshot(&snapshot)?;
    let mut sha256 = journal::documents_sha256(&documents);
    let mut commands = Vec::new();
    let stop = match store.get(&key(id, "journal"))? {
        None => None,
        Some(mut bytes) => {
            for index in 0.. {
                let Some(frame) = store.get(&record_key(id, index))? else { break };
                bytes.extend(frame);
            }
            journal::replay(&mut bytes.as_slice(), &header.generation, &mut documents, &mut sha256, &mut commands)?
        }
    };
    let project = decode_documents(&documents)?;
    Ok((claim, Recovered { project, stop }))
}

/// Remove entry `id` without reading it, unless another tab holds it.
pub(crate) fn discard(store: &Shared, id: &str, held: &dyn Fn(&str) -> bool) -> Result<(), String> {
    claim(store, id, held)?.discard()
}

/// Local storage holds strings, so values are Base64.
#[derive(Debug)]
pub(crate) struct Base64Values<S>(pub(crate) S);

/// String storage under [`Base64Values`].
pub(crate) trait TextStore: Send + Sync + std::fmt::Debug {
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    fn remove(&self, key: &str);
    fn keys(&self, prefix: &str) -> Result<Vec<String>, String>;
}

impl<S: TextStore> Store for Base64Values<S> {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        let engine = base64::engine::general_purpose::STANDARD;
        self.0.get(key)?.map(|text| engine.decode(text).map_err(|error| format!("{key}: {error}"))).transpose()
    }

    fn set(&self, key: &str, bytes: &[u8]) -> Result<(), String> {
        self.0.set(key, &base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    fn remove(&self, key: &str) {
        self.0.remove(key);
    }

    fn keys(&self) -> Result<Vec<String>, String> {
        self.0.keys(PREFIX)
    }
}

/// Local storage and Web Locks.
#[cfg(target_arch = "wasm32")]
pub(crate) mod web {
    use std::{cell::RefCell, collections::HashSet, sync::Arc};

    use wasm_bindgen::prelude::*;
    use wasm_bindgen_futures::JsFuture;

    use super::{Base64Values, Shared, TextStore};

    #[wasm_bindgen(inline_js = "
function storage() {
    try { return window.localStorage || null; } catch (error) { return null; }
}

function opened() {
    const store = storage();
    if (!store) throw 'browser storage is unavailable';
    return store;
}

export function recoveryAvailable() {
    return storage() !== null;
}

export function recoveryGet(key) {
    return opened().getItem(key);
}

export function recoverySet(key, value) {
    const store = opened();
    try {
        store.setItem(key, value);
    } catch (error) {
        if (error && (error.name === 'QuotaExceededError' || error.name === 'NS_ERROR_DOM_QUOTA_REACHED')) throw 'browser storage is full';
        throw String((error && error.message) || error);
    }
}

export function recoveryRemove(key) {
    try { const store = storage(); if (store) store.removeItem(key); } catch (error) {}
}

export function recoveryKeys(prefix) {
    const store = opened();
    const keys = [];
    for (let index = 0; index < store.length; index++) {
        const key = store.key(index);
        if (key && key.startsWith(prefix)) keys.push(key);
    }
    return keys.join('\\n');
}

const released = new Map();

export function recoveryHold(name) {
    if (!navigator.locks) return Promise.resolve(true);
    return new Promise((resolve) => {
        navigator.locks.request(name, {ifAvailable: true}, (lock) => {
            if (!lock) { resolve(false); return null; }
            resolve(true);
            return new Promise((release) => released.set(name, release));
        }).catch(() => resolve(false));
    });
}

export function recoveryRelease(name) {
    const release = released.get(name);
    if (release) { released.delete(name); release(); }
}

export function recoveryHeld() {
    if (!navigator.locks || !navigator.locks.query) return Promise.resolve('');
    return navigator.locks.query()
        .then((state) => (state.held || []).map((lock) => lock.name).join('\\n'))
        .catch(() => '');
}
")]
    extern "C" {
        #[wasm_bindgen(js_name = recoveryAvailable)]
        fn available_js() -> bool;
        #[wasm_bindgen(catch, js_name = recoveryGet)]
        fn get_js(key: &str) -> Result<Option<String>, JsValue>;
        #[wasm_bindgen(catch, js_name = recoverySet)]
        fn set_js(key: &str, value: &str) -> Result<(), JsValue>;
        #[wasm_bindgen(js_name = recoveryRemove)]
        fn remove_js(key: &str);
        #[wasm_bindgen(catch, js_name = recoveryKeys)]
        fn keys_js(prefix: &str) -> Result<String, JsValue>;
        #[wasm_bindgen(js_name = recoveryHold)]
        fn hold_js(name: &str) -> js_sys::Promise;
        #[wasm_bindgen(js_name = recoveryRelease)]
        fn release_js(name: &str);
        #[wasm_bindgen(js_name = recoveryHeld)]
        fn held_js() -> js_sys::Promise;
    }

    thread_local! {
        /// Lock names any tab held at the last refresh.
        static HELD: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
        /// Lock names this tab holds.
        static OWN: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    }

    fn message(error: &JsValue) -> String {
        error
            .as_string()
            .or_else(|| error.dyn_ref::<js_sys::Error>().map(|error| String::from(error.message())))
            .filter(|message| !message.trim().is_empty())
            .unwrap_or_else(|| "browser storage refused the request".to_owned())
    }

    #[derive(Debug)]
    pub(crate) struct LocalStorage;

    impl TextStore for LocalStorage {
        fn get(&self, key: &str) -> Result<Option<String>, String> {
            get_js(key).map_err(|error| message(&error))
        }

        fn set(&self, key: &str, value: &str) -> Result<(), String> {
            set_js(key, value).map_err(|error| message(&error))
        }

        fn remove(&self, key: &str) {
            remove_js(key);
        }

        fn keys(&self, prefix: &str) -> Result<Vec<String>, String> {
            let keys = keys_js(prefix).map_err(|error| message(&error))?;
            Ok(keys.split('\n').filter(|key| !key.is_empty()).map(str::to_owned).collect())
        }
    }

    /// The tab's local storage, unless the browser does not offer it here.
    pub(crate) fn store() -> Option<Shared> {
        available_js().then(|| Arc::new(Base64Values(LocalStorage)) as Shared)
    }

    /// Hold this tab's own lock until the page goes away.
    pub(crate) fn hold_tab() {
        let name = super::tab_lock(super::tab());
        OWN.with_borrow_mut(|own| own.insert(name.clone()));
        // The promise settles once the lock is granted; nothing waits for it.
        drop(hold_js(&name));
    }

    /// Whether another tab held lock `name` at the last refresh.
    pub(crate) fn held(name: &str) -> bool {
        !OWN.with_borrow(|own| own.contains(name)) && HELD.with_borrow(|held| held.contains(name))
    }

    pub(crate) fn release(name: &str) {
        if OWN.with_borrow_mut(|own| own.remove(name)) {
            release_js(name);
        }
    }

    /// Claim entry `claim` when given, then read which locks are held now. A claim another tab
    /// holds is refused.
    pub(crate) async fn prepare(claim: Option<&str>) -> Result<(), String> {
        if let Some(id) = claim {
            let name = super::entry_lock(id);
            let granted = JsFuture::from(hold_js(&name)).await.ok().and_then(|granted| granted.as_bool()).unwrap_or(false);
            if !granted {
                return Err(super::BUSY.into());
            }
            OWN.with_borrow_mut(|own| own.insert(name));
        }
        let names = JsFuture::from(held_js()).await.ok().and_then(|names| names.as_string()).unwrap_or_default();
        HELD.with_borrow_mut(|held| *held = names.split('\n').filter(|name| !name.is_empty()).map(str::to_owned).collect());
        Ok(())
    }
}

#[cfg(test)]
mod tests;
