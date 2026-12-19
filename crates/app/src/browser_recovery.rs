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
//! stops recording for this tab and leaves one notice; editing goes on. An entry the tab no
//! longer needs but could not remove is removed again on later frames until that succeeds.
//!
//! Each tab confirms an exclusive Web Lock named for a fresh random token before it writes
//! anything and holds that lock for as long as it is open, and a tab that recovers, discards or
//! removes an expired entry holds a lock named for that entry, so other tabs never offer,
//! recover or remove an entry that is still in use. A browser without the Web Locks API cannot
//! tell which entries are in use, so recovery is off there.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, TryRecvError},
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
/// Why recording is off when the tab cannot reach browser storage at all.
pub(crate) const NO_STORAGE: &str = "browser storage is unavailable";
/// Why recording is off when the browser has no Web Locks to tell which tab uses an entry.
pub(crate) const NO_LOCKS: &str = "this browser can't coordinate recovery between tabs";
/// Shown by the offer when either is missing.
pub(crate) const UNAVAILABLE: &str = "Browser storage or Web Locks are unavailable, so unsaved work can't be recovered in this tab.";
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
/// How many random tokens a tab tries before concluding Web Locks cannot hold a writer lock.
const MAX_TAB_LOCK_ATTEMPTS: usize = 8;

/// A value as read from storage.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Missing,
    Bytes(Vec<u8>),
    /// Storage answered, but the value is not one this module writes.
    Damaged(String),
}

/// The browser's key-value storage, or a stand-in for tests. Values are bytes; failures are
/// messages for the person.
pub(crate) trait Store: Send + Sync + std::fmt::Debug {
    /// Read `key`. `Err` means storage could not be read at all.
    fn read(&self, key: &str) -> Result<Item, String>;
    fn set(&self, key: &str, bytes: &[u8]) -> Result<(), String>;
    /// Remove `key`; a key that is already gone is removed.
    fn remove(&self, key: &str) -> Result<(), String>;
    /// Every key that starts with [`PREFIX`].
    fn keys(&self) -> Result<Vec<String>, String>;

    /// Whether `key` is present in storage (even if its value is damaged).
    fn exists(&self, key: &str) -> Result<bool, String> {
        Ok(!matches!(self.read(key)?, Item::Missing))
    }

    /// Read `key`, with a damaged value as an error.
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        match self.read(key)? {
            Item::Missing => Ok(None),
            Item::Bytes(bytes) => Ok(Some(bytes)),
            Item::Damaged(error) => Err(error),
        }
    }
}

pub(crate) type Shared = Arc<dyn Store>;

/// A fresh random tab token: 16 lowercase hexadecimal digits (64 bits). `attempt` distinguishes
/// retries when OS entropy is unavailable and the clock fallback is used.
fn random_tab_token(attempt: usize) -> String {
    let mut bytes = [0; 8];
    if pcbcraft_engine::id_entropy::fill(&mut bytes).is_err() {
        bytes = now_millis().wrapping_add(u64::try_from(attempt).unwrap_or_default()).to_le_bytes();
    }
    format!("{:016x}", u64::from_le_bytes(bytes))
}

/// Confirm an exclusive writer lock for a fresh random tab token, retrying with a new token if
/// another tab already holds it. Returns the confirmed token, or [`NO_LOCKS`] if no lock can be
/// acquired in [`MAX_TAB_LOCK_ATTEMPTS`] tries.
async fn acquire_tab_lock<F>(mut next_token: impl FnMut(usize) -> String, mut try_hold: impl FnMut(String) -> F) -> Result<String, &'static str>
where
    F: std::future::Future<Output = bool>,
{
    for attempt in 0..MAX_TAB_LOCK_ATTEMPTS {
        let token = next_token(attempt);
        if try_hold(tab_lock(&token)).await {
            return Ok(token);
        }
    }
    Err(NO_LOCKS)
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
    let tab = project
        .and_then(|_| id.get(37..).filter(|_| id.as_bytes().get(36) == Some(&b'-')))
        .and_then(|rest| rest.split_once('-'))
        .map(|(tab, _)| tab)
        .filter(|tab| !tab.is_empty());
    (project, tab)
}

/// Whether a tab holds entry `id`, as its writer or by having claimed it.
fn in_use(id: &str, held: &dyn Fn(&str) -> bool) -> bool {
    let (_, writer) = id_parts(id);
    writer.is_some_and(|writer| held(&tab_lock(writer))) || held(&entry_lock(id))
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

/// Read one entry's snapshot presence and timestamp by exact key, rather than trusting
/// indexed key enumeration (which concurrent key additions or removals in another tab can shift).
fn read_stored(store: &dyn Store, id: &str) -> Result<Stored, String> {
    let snapshot = store.exists(&key(id, "pc"))?;
    // A damaged time is the entry's own problem: it reads as no time, which retention removes.
    let time = match store.read(&key(id, "time"))? {
        Item::Bytes(bytes) => String::from_utf8(bytes).ok().and_then(|text| text.parse().ok()),
        Item::Missing | Item::Damaged(_) => None,
    };
    Ok(Stored { snapshot, time })
}

/// Every entry id discovered in the store, with its snapshot presence and timestamp read
/// directly by exact key so an indexed `localStorage` walk shifted by another tab cannot make
/// a present `.pc` or `.time` key look missing.
fn scan(store: &dyn Store) -> Result<BTreeMap<String, Stored>, String> {
    let mut ids = BTreeSet::new();
    for name in store.keys()? {
        let Some((id, _)) = name.strip_prefix(PREFIX).and_then(|name| name.split_once('.')) else { continue };
        if valid_id(id) {
            ids.insert(id.to_owned());
        }
    }
    let mut entries = BTreeMap::new();
    for id in ids {
        let stored = read_stored(store, &id)?;
        entries.insert(id, stored);
    }
    Ok(entries)
}

/// Remove every key of entry `id`.
///
/// The entry's known keys (contiguous `journal.<n>` records from highest to lowest, then
/// `journal`, `pc`, and `time`) are discovered and removed directly by key name rather than
/// relying on a single live `localStorage.key(index)` walk, which concurrent key additions or
/// removals in another tab can shift. Any other keys under `<id>.` found by `store.keys()` are
/// also removed first. Stopping on the first removal error keeps any surviving `journal.<n>`
/// prefix contiguous and leaves `.pc` and `.time` in place for retry whenever failure occurs
/// before or on `.pc` removal; a failure removing only the final `.time` key occurs after `.pc`
/// is gone and leaves an orphaned `.time` key for retention to remove later.
fn remove_entry(store: &dyn Store, id: &str) -> Result<(), String> {
    let start = key(id, "");
    let mut contiguous = 0;
    while store.exists(&record_key(id, contiguous))? {
        contiguous += 1;
    }
    let pc = key(id, "pc");
    let time = key(id, "time");
    let journal = key(id, "journal");
    let journal_prefix = key(id, "journal.");
    let mut extras: Vec<String> = store
        .keys()?
        .into_iter()
        .filter(|name| {
            let contiguous_record = name
                .strip_prefix(&journal_prefix)
                .and_then(|n| n.parse::<usize>().ok())
                .is_some_and(|n| n < contiguous && record_key(id, n) == *name);
            name.starts_with(&start) && *name != pc && *name != time && *name != journal && !contiguous_record
        })
        .collect();
    extras.sort_unstable();
    for name in extras.iter().rev() {
        store.remove(name)?;
    }
    for index in (0..contiguous).rev() {
        store.remove(&record_key(id, index))?;
    }
    store.remove(&journal)?;
    store.remove(&pc)?;
    store.remove(&time)?;
    Ok(())
}

/// The entries retention removes now: entries no tab holds that are older than the retention
/// age, have no snapshot, or are beyond the newest [`RETENTION_ENTRIES`].
pub(crate) fn retention_candidates(store: &dyn Store, held: &dyn Fn(&str) -> bool) -> Result<Vec<String>, String> {
    let now = now_millis() / 1000;
    let mut expired = Vec::new();
    let mut kept = Vec::new();
    for (id, stored) in scan(store)? {
        if in_use(&id, held) {
            continue;
        }
        match stored.time {
            Some(time) if stored.snapshot && now.saturating_sub(time) <= RETENTION_SECONDS => kept.push((time, id)),
            _ => expired.push(id),
        }
    }
    kept.sort_unstable_by(|a, b| b.cmp(a));
    expired.extend(kept.into_iter().skip(RETENTION_ENTRIES).map(|(_, id)| id));
    Ok(expired)
}

/// Remove the retention candidates whose entry lock this tab took for removal (`locked`). The
/// candidates are found again now, under those locks, so an entry another tab claimed or wrote
/// since they were first read is kept: a claim holds the entry lock, which this tab then could
/// not take.
fn prune(store: &dyn Store, held: &dyn Fn(&str) -> bool, locked: &dyn Fn(&str) -> bool) -> Result<(), String> {
    for id in retention_candidates(store, held)? {
        if locked(&id) {
            remove_entry(store, &id)?;
        }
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
    /// Write the first snapshot of a new entry. A failure removes what was written, or leaves
    /// the id in `leftover` when that removal fails too.
    fn start(store: &dyn Store, tab: &str, project: Arc<Project>, root: u64, leftover: &mut Vec<String>) -> Result<Self, String> {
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
            if remove_entry(store, &live.id).is_err() {
                log::warn!("recovery: failed to remove initial entry; queued for retry");
                leftover.push(live.id);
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
        // A record left behind would follow the new header, so a failed removal stops here: the
        // old header names the old generation, and recovery reads the new snapshot alone. Removing
        // from highest to lowest keeps any surviving record prefix contiguous for direct cleanup.
        while self.records > 0 {
            let index = self.records - 1;
            store.remove(&record_key(&self.id, index))?;
            self.records = index;
        }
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

/// State of this tab's writer Web Lock. The recorder writes nothing until the lock is confirmed.
#[derive(Debug)]
pub(crate) enum TabLock {
    /// Waiting for the browser to confirm an exclusive lock for a fresh random token.
    Pending(Receiver<Result<String, &'static str>>),
    /// This tab holds `tab_lock(token)` for the rest of the page's life.
    Held(String),
    /// No writer lock is held; recording stays off and reports the reason when given.
    Failed(Option<&'static str>),
}

/// A recovered source entry this tab still holds because its own entry has not replaced it yet.
#[derive(Debug)]
struct Adopted {
    project_id: uuid::Uuid,
    root: u64,
    claim: Claim,
}

/// Remove a claimed source entry that is no longer needed; keep the claim (and its entry lock)
/// in `retiring` if storage refuses removal so later frames try again until it succeeds.
fn retire_claim(claim: Claim, retiring: &mut Vec<Claim>, what: &str) -> Result<(), String> {
    match claim.remove() {
        Ok(()) => Ok(()),
        Err(error) => {
            log::warn!("recovery: failed to remove {what}; queued for retry");
            retiring.push(claim);
            Err(error)
        }
    }
}

/// This tab's recorder. It keeps an entry only while the project has unsaved changes and this
/// tab's writer Web Lock is confirmed held.
#[derive(Debug)]
pub(crate) struct Recorder {
    store: Option<Shared>,
    lock: TabLock,
    pending: Arc<Pending>,
    attached: bool,
    entry: Option<Live>,
    /// The recovered source entry this tab adopted before its own entry could replace it.
    /// Kept while the recovered project remains open (so an interruption preserves it), and
    /// removed once this tab's own entry holds the project or the project is closed, replaced
    /// or saved.
    adopted: Option<Adopted>,
    /// Entries of this tab it no longer keeps but could not remove; removal is tried again on
    /// every frame, also once recording has stopped, until it succeeds.
    leftover: Vec<String>,
    /// Claimed source entries this tab no longer keeps but could not remove yet; each claim
    /// stays held (keeping its entry lock) until removal succeeds on a later frame.
    retiring: Vec<Claim>,
    notice: Option<String>,
}

impl Default for Recorder {
    fn default() -> Self {
        Self {
            store: None,
            lock: TabLock::Failed(None),
            pending: Arc::default(),
            attached: false,
            entry: None,
            adopted: None,
            leftover: Vec::new(),
            retiring: Vec::new(),
            notice: None,
        }
    }
}

impl Recorder {
    /// Record into `store` once `lock` confirms this tab holds its exclusive writer lock.
    pub(crate) fn with_lock(store: Shared, lock: TabLock) -> Self {
        Self { store: Some(store), lock, ..Self::default() }
    }

    /// Record nothing, and report `reason` once there is unsaved work.
    pub(crate) fn unavailable(reason: &'static str) -> Self {
        Self { lock: TabLock::Failed(Some(reason)), ..Self::default() }
    }

    /// The notice for the status bar once recording stopped, shown until the tab closes.
    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The project and history root the stored entry holds, once it holds one.
    #[cfg(test)]
    pub(crate) fn stored(&self) -> Option<(uuid::Uuid, u64)> {
        self.entry.as_ref().map(|live| (live.project_id, live.root))
    }

    /// Take ownership of the source entry `claim` for a recovered project opened at
    /// `(project_id, root)`. The source stays in storage while the project remains open without
    /// a replacement entry (so a tab close or crash preserves it), and is removed once this
    /// tab's own entry holds the project or the project is closed, replaced or saved.
    pub(crate) fn adopt(&mut self, project_id: uuid::Uuid, root: u64, claim: Claim) {
        if let Some(previous) = self.adopted.replace(Adopted { project_id, root, claim }) {
            let _ = retire_claim(previous.claim, &mut self.retiring, "the previous recovered entry");
        }
    }

    /// Remove the recovery entries held for the open project when the person closes it without
    /// saving. Runs synchronously before the project unloads; if storage refuses removal, the
    /// entries stay in `leftover` or `retiring` (keeping any adopted entry lock) so later frames
    /// retry, and the first error is returned to show in the status bar.
    pub(crate) fn discard_open(&mut self) -> Result<(), String> {
        let _ = self.pending.take();
        let mut failed = None;
        if let Some(adopted) = self.adopted.take()
            && let Err(error) = retire_claim(adopted.claim, &mut self.retiring, "the recovered entry of a closed project")
        {
            failed.get_or_insert(error);
        }
        if let Some(live) = self.entry.take() {
            match &self.store {
                Some(store) => {
                    if let Err(error) = remove_entry(store.as_ref(), &live.id) {
                        log::warn!("recovery: failed to remove closed entry; queued for retry");
                        self.leftover.push(live.id);
                        failed.get_or_insert(error);
                    }
                }
                None => {
                    self.leftover.push(live.id);
                    failed.get_or_insert_with(|| NO_STORAGE.to_owned());
                }
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// Whether a removed entry or retired claim is still waiting for storage to allow deletion.
    pub(crate) fn has_pending_cleanup(&self) -> bool {
        !self.leftover.is_empty() || !self.retiring.is_empty()
    }

    /// Advance a pending writer lock once the browser settles it.
    fn poll_lock(&mut self) {
        let TabLock::Pending(reply) = &self.lock else { return };
        match reply.try_recv() {
            Ok(Ok(token)) => self.lock = TabLock::Held(token),
            Ok(Err(reason)) => self.lock = TabLock::Failed(Some(reason)),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.lock = TabLock::Failed(Some(NO_LOCKS)),
        }
    }

    /// Follow the session once per frame. `dirty` says whether the project differs from its last
    /// real save; a download does not change it. Returns an error message if a departing or
    /// replaced project's recovery copy could not be removed right away (it stays queued for retry).
    pub(crate) fn tick(&mut self, session: &mut Session, dirty: bool) -> Option<String> {
        self.poll_lock();
        if let Some(store) = &self.store {
            self.leftover.retain(|id| remove_entry(store.as_ref(), id).is_err());
        }
        self.retiring.retain(|claim| claim.remove().is_err());
        let current = session.snapshot().filter(|_| dirty);
        let target = current.as_ref().map(|project| (project.id(), session.history_root_revision()));
        let mut cleanup_error = None;
        if let Some(adopted) = self.adopted.take_if(|adopted| target != Some((adopted.project_id, adopted.root)))
            && let Err(error) = retire_claim(adopted.claim, &mut self.retiring, "the recovered entry of a saved or closed project")
        {
            cleanup_error.get_or_insert(error);
        }
        let (Some(store), TabLock::Held(tab)) = (self.store.clone(), &self.lock) else {
            if let TabLock::Failed(Some(reason)) = self.lock
                && dirty
                && self.notice.is_none()
                && session.project().is_some()
            {
                self.notice = Some(format!("{OFF}: {reason}"));
            }
            return cleanup_error;
        };
        let tab = tab.clone();
        if !self.attached {
            self.attached = true;
            session.observe_edits(Some(self.pending.clone()));
        }
        let edit = self.pending.take();
        if let Some(live) = self.entry.take_if(|live| target != Some((live.project_id, live.root)))
            && let Err(error) = remove_entry(store.as_ref(), &live.id)
        {
            log::warn!("recovery: failed to remove departed entry; queued for retry");
            self.leftover.push(live.id);
            cleanup_error.get_or_insert(error);
        }
        if let Some(project) = current.filter(|_| self.notice.is_none()) {
            let root = session.history_root_revision();
            let result = match &mut self.entry {
                Some(live) if Arc::ptr_eq(&live.recorded, &project) => Ok(()),
                Some(live) => live.record(store.as_ref(), Arc::clone(&project), edit.as_ref().filter(|edit| Arc::ptr_eq(&edit.project, &project))),
                None => Live::start(store.as_ref(), &tab, project, root, &mut self.leftover).map(|live| self.entry = Some(live)),
            };
            if let Err(error) = result {
                log::warn!("recovery: recording stopped after write or encode failure");
                self.notice = Some(format!("{OFF}: {error}"));
            }
        }
        let replaced = self.entry.as_ref().map(|live| (live.project_id, live.root));
        if let Some(adopted) = self.adopted.take_if(|adopted| replaced == Some((adopted.project_id, adopted.root)))
            && let Err(error) = retire_claim(adopted.claim, &mut self.retiring, "the recovered entry")
        {
            cleanup_error.get_or_insert(error);
        }
        cleanup_error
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
    /// Remove the claimed entry after an explicit discard and give up the claim, whether or not
    /// every key could be removed.
    pub(crate) fn discard(mut self) -> Result<(), String> {
        let removed = self.remove();
        release(&std::mem::take(&mut self.id));
        removed
    }

    /// Remove the claimed entry and keep the claim, so a failed removal can be tried again.
    pub(crate) fn remove(&self) -> Result<(), String> {
        remove_entry(self.store.as_ref(), &self.id)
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
/// past retention whose entry lock this tab took (`locked`, see [`prune`]) are removed first.
pub(crate) fn list(
    store: &Shared,
    project_id: Option<&str>,
    held: &dyn Fn(&str) -> bool,
    locked: &dyn Fn(&str) -> bool,
) -> Result<Vec<Entry>, String> {
    prune(store.as_ref(), held, locked)?;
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
/// its Web Lock, so `held` does not report it. A damaged snapshot key is still claimable so
/// [`discard`] can remove it; [`recover`] validates and decodes the snapshot strictly.
fn claim(store: &Shared, id: &str, held: &dyn Fn(&str) -> bool) -> Result<Claim, String> {
    let claim = Claim { store: Arc::clone(store), id: id.to_owned() };
    if !valid_id(id) {
        return Err("Invalid recovery entry ID.".into());
    }
    if in_use(id, held) || !store.exists(&key(id, "pc"))? {
        return Err(BUSY.into());
    }
    Ok(claim)
}

/// Read entry `id`: its snapshot, then each journal record that continues it. A torn, damaged
/// or inconsistent record ends replay with the state before it; an unreadable snapshot or an
/// unsupported journal is an error that keeps the entry.
pub(crate) fn recover(store: &Shared, id: &str, held: &dyn Fn(&str) -> bool) -> Result<(Claim, Recovered), String> {
    let claim = claim(store, id, held)?;
    let snapshot = store.get(&key(id, "pc"))?.ok_or(BUSY)?;
    let (header, mut documents) = journal::decode_snapshot(&snapshot)?;
    let mut sha256 = journal::documents_sha256(&documents);
    let mut commands = Vec::new();
    let stop = match store.read(&key(id, "journal"))? {
        Item::Missing => None,
        Item::Damaged(reason) => Some(Stop::Header(reason)),
        Item::Bytes(mut bytes) => {
            let mut damaged = None;
            for index in 0.. {
                match store.read(&record_key(id, index))? {
                    Item::Missing => break,
                    Item::Bytes(frame) if frame.is_empty() => {
                        damaged = Some(Stop::Unreadable { index, reason: "record is empty".to_owned() });
                        break;
                    }
                    Item::Bytes(frame) => bytes.extend(frame),
                    Item::Damaged(reason) => {
                        damaged = Some(Stop::Unreadable { index, reason });
                        break;
                    }
                }
            }
            // Replay that reads every record before a damaged or empty one ends there.
            journal::replay(&mut bytes.as_slice(), &header.generation, &mut documents, &mut sha256, &mut commands)?.or(damaged)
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
    fn exists(&self, key: &str) -> Result<bool, String> {
        Ok(self.get(key)?.is_some())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    /// Remove `key`; a key that is already gone is removed.
    fn remove(&self, key: &str) -> Result<(), String>;
    fn keys(&self, prefix: &str) -> Result<Vec<String>, String>;
}

impl<S: TextStore> Store for Base64Values<S> {
    fn read(&self, key: &str) -> Result<Item, String> {
        let engine = base64::engine::general_purpose::STANDARD;
        Ok(match self.0.get(key)? {
            None => Item::Missing,
            Some(text) => engine.decode(text).map_or_else(|error| Item::Damaged(format!("{key}: {error}")), Item::Bytes),
        })
    }

    fn set(&self, key: &str, bytes: &[u8]) -> Result<(), String> {
        self.0.set(key, &base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    fn remove(&self, key: &str) -> Result<(), String> {
        self.0.remove(key)
    }

    fn keys(&self) -> Result<Vec<String>, String> {
        self.0.keys(PREFIX)
    }

    fn exists(&self, key: &str) -> Result<bool, String> {
        self.0.exists(key)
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

export function recoveryLocks() {
    const locks = navigator.locks;
    return !!locks && typeof locks.request === 'function' && typeof locks.query === 'function';
}

export function recoveryGet(key) {
    return opened().getItem(key);
}

export function recoveryHas(key) {
    return opened().getItem(key) !== null;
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
    const store = opened();
    try {
        store.removeItem(key);
    } catch (error) {
        throw String((error && error.message) || error);
    }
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
    if (!navigator.locks) return Promise.resolve(false);
    return new Promise((resolve) => {
        try {
            navigator.locks.request(name, {ifAvailable: true}, (lock) => {
                if (!lock) { resolve(false); return null; }
                const held = new Promise((release) => released.set(name, release));
                resolve(true);
                return held;
            }).catch(() => resolve(false));
        } catch (_) {
            resolve(false);
        }
    });
}

export function recoveryRelease(name) {
    const release = released.get(name);
    if (release) { released.delete(name); release(); }
}

export function recoveryHeld() {
    if (!navigator.locks || !navigator.locks.query) return Promise.reject('this browser can\\'t coordinate recovery between tabs');
    try {
        return navigator.locks.query()
            .then((state) => (state.held || []).map((lock) => lock.name).join('\\n'))
            .catch((error) => { throw String((error && error.message) || error); });
    } catch (error) {
        return Promise.reject(String((error && error.message) || error));
    }
}
")]
    extern "C" {
        #[wasm_bindgen(js_name = recoveryAvailable)]
        fn available_js() -> bool;
        #[wasm_bindgen(js_name = recoveryLocks)]
        fn locks_js() -> bool;
        #[wasm_bindgen(catch, js_name = recoveryGet)]
        fn get_js(key: &str) -> Result<Option<String>, JsValue>;
        #[wasm_bindgen(catch, js_name = recoveryHas)]
        fn has_js(key: &str) -> Result<bool, JsValue>;
        #[wasm_bindgen(catch, js_name = recoverySet)]
        fn set_js(key: &str, value: &str) -> Result<(), JsValue>;
        #[wasm_bindgen(catch, js_name = recoveryRemove)]
        fn remove_js(key: &str) -> Result<(), JsValue>;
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
        /// Entry lock names this tab holds (claimed, retiring, or being pruned).
        static OWN: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
        /// Entry lock names acquired specifically for the currently running offer operation so
        /// `held` does not treat that operation's own lock as held by another caller, while
        /// still reporting adopted or retiring claims held by this tab as in use.
        static ACTIVE: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
        /// This tab's confirmed writer lock name, set only once the browser grants it.
        static TAB_LOCK: RefCell<Option<String>> = const { RefCell::new(None) };
        /// Entries whose lock this tab took to remove them for retention.
        static PRUNING: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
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

        fn exists(&self, key: &str) -> Result<bool, String> {
            has_js(key).map_err(|error| message(&error))
        }

        fn set(&self, key: &str, value: &str) -> Result<(), String> {
            set_js(key, value).map_err(|error| message(&error))
        }

        fn remove(&self, key: &str) -> Result<(), String> {
            remove_js(key).map_err(|error| message(&error))
        }

        fn keys(&self, prefix: &str) -> Result<Vec<String>, String> {
            let keys = keys_js(prefix).map_err(|error| message(&error))?;
            Ok(keys.split('\n').filter(|key| !key.is_empty()).map(str::to_owned).collect())
        }
    }

    /// The tab's local storage, unless the browser does not offer it here or has no Web Locks to
    /// tell which tab uses an entry; the error says which.
    pub(crate) fn store() -> Result<Shared, &'static str> {
        if !available_js() {
            return Err(super::NO_STORAGE);
        }
        if !locks_js() {
            return Err(super::NO_LOCKS);
        }
        Ok(Arc::new(Base64Values(LocalStorage)) as Shared)
    }

    /// Acquire an exclusive Web Lock for a fresh random tab token (retrying on collision) and
    /// hold it until the page goes away. Recording waits for the returned [`super::TabLock`] to
    /// confirm before writing anything.
    pub(crate) fn hold_tab(ctx: &egui::Context) -> super::TabLock {
        let (send, recv) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let result = super::acquire_tab_lock(super::random_tab_token, |name| async move { hold(&name).await }).await;
            let lock_name = result.as_ref().ok().map(|token| super::tab_lock(token));
            if let Some(name) = &lock_name {
                TAB_LOCK.with_borrow_mut(|slot| *slot = Some(name.clone()));
            }
            if send.send(result).is_err()
                && let Some(name) = lock_name
            {
                TAB_LOCK.with_borrow_mut(|slot| {
                    if slot.as_deref() == Some(name.as_str()) {
                        *slot = None;
                    }
                });
                release_js(&name);
            }
            wake.request_repaint();
        });
        super::TabLock::Pending(recv)
    }

    /// Whether this tab holds `name` as its confirmed writer lock or as an adopted/retiring
    /// entry claim, or another tab held `name` at the last refresh. Only the lock(s) acquired
    /// for the currently running offer operation (`ACTIVE`) are excluded so that operation can
    /// act on its own target entry or retention candidates.
    pub(crate) fn held(name: &str) -> bool {
        if TAB_LOCK.with_borrow(|tab| tab.as_deref() == Some(name)) {
            return true;
        }
        if ACTIVE.with_borrow(|active| active.contains(name)) {
            return false;
        }
        OWN.with_borrow(|own| own.contains(name)) || HELD.with_borrow(|held| held.contains(name))
    }

    pub(crate) fn release(name: &str) {
        ACTIVE.with_borrow_mut(|active| active.remove(name));
        if OWN.with_borrow_mut(|own| own.remove(name)) {
            release_js(name);
        }
    }

    /// Take lock `name` if no one holds it, this tab included.
    async fn hold(name: &str) -> bool {
        JsFuture::from(hold_js(name)).await.ok().and_then(|granted| granted.as_bool()).unwrap_or(false)
    }

    /// Read which locks are held now. A failure is an error, never "nothing is held".
    async fn refresh_held() -> Result<(), String> {
        let names = JsFuture::from(held_js()).await.map_err(|error| message(&error))?.as_string().unwrap_or_default();
        HELD.with_borrow_mut(|held| *held = names.split('\n').filter(|name| !name.is_empty()).map(str::to_owned).collect());
        Ok(())
    }

    /// Claim entry `claim` when given, then read which locks are held now. A claim another tab
    /// holds is refused, and a claim is given up again when the locks cannot be read.
    pub(crate) async fn prepare(claim: Option<&str>) -> Result<(), String> {
        let name = claim.map(super::entry_lock);
        if let Some(name) = &name {
            if !hold(name).await {
                return Err(super::BUSY.into());
            }
            OWN.with_borrow_mut(|own| own.insert(name.clone()));
            ACTIVE.with_borrow_mut(|active| active.insert(name.clone()));
        }
        let refreshed = refresh_held().await;
        if let (Err(_), Some(name)) = (&refreshed, &name) {
            release(name);
        }
        refreshed
    }

    /// Take the entry lock of each entry retention would remove now, then read which locks are
    /// held. An entry another tab claimed in the meantime keeps its lock there, so this tab
    /// does not get it and [`super::list`] does not remove the entry. [`end_operation`] gives
    /// the locks up.
    pub(crate) async fn prepare_retention(store: &Shared) -> Result<(), String> {
        refresh_held().await?;
        for id in super::retention_candidates(store.as_ref(), &held)? {
            let name = super::entry_lock(&id);
            if hold(&name).await {
                OWN.with_borrow_mut(|own| own.insert(name.clone()));
                ACTIVE.with_borrow_mut(|active| active.insert(name));
                PRUNING.with_borrow_mut(|pruning| pruning.insert(id));
            }
        }
        refresh_held().await
    }

    /// Whether this tab holds entry `id`'s lock to remove it for retention.
    pub(crate) fn pruning(id: &str) -> bool {
        PRUNING.with_borrow(|pruning| pruning.contains(id))
    }

    /// End the current offer operation: clear active operation locks and give up entry locks
    /// taken for retention. Claimed entry locks stay in `OWN` until their [`super::Claim`]
    /// drops.
    pub(crate) fn end_operation() {
        ACTIVE.with_borrow_mut(HashSet::clear);
        for id in PRUNING.with_borrow_mut(std::mem::take) {
            release(&super::entry_lock(&id));
        }
    }
}

#[cfg(test)]
mod tests;
