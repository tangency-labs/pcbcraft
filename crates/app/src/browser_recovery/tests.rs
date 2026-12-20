use super::*;
use pcbcraft_engine::{DRAW_WIRE, MOVE_SYMBOL, PLACE_SYMBOL, ROTATE_SYMBOL, schematic::GRID_NM};
use serde_json::{Value, json};

/// Browser storage in memory, with an optional limit on the characters it holds, as local
/// storage has.
#[derive(Clone, Debug, Default)]
struct Memory(Arc<Mutex<State>>);

/// The stored values, the most characters the store holds when it is limited, and whether it
/// refuses to remove keys.
type State = (BTreeMap<String, String>, Option<usize>, bool);

impl Memory {
    fn used(values: &BTreeMap<String, String>) -> usize {
        values.iter().map(|(key, value)| key.len() + value.len()).sum()
    }

    /// Refuse writes beyond the characters stored now plus `room`.
    fn fill_up(&self, room: usize) {
        let mut state = self.0.lock().unwrap();
        state.1 = Some(Self::used(&state.0) + room);
    }

    fn keys(&self) -> Vec<String> {
        self.0.lock().unwrap().0.keys().cloned().collect()
    }

    fn snapshot(&self) -> BTreeMap<String, String> {
        self.0.lock().unwrap().0.clone()
    }

    fn put(&self, key: &str, value: String) {
        self.0.lock().unwrap().0.insert(key.to_owned(), value);
    }

    /// Refuse, or again allow, removing keys, as storage that became unavailable does.
    fn refuse_removal(&self, refuse: bool) {
        self.0.lock().unwrap().2 = refuse;
    }
}

impl TextStore for Memory {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().0.get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        let mut state = self.0.lock().unwrap();
        let replaced = state.0.get(key).map_or(0, |old| key.len() + old.len());
        if state.1.is_some_and(|quota| Self::used(&state.0) - replaced + key.len() + value.len() > quota) {
            return Err("browser storage is full".into());
        }
        state.0.insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn remove(&self, key: &str) -> Result<(), String> {
        let mut state = self.0.lock().unwrap();
        if state.2 {
            return Err("browser storage is unavailable".into());
        }
        state.0.remove(key);
        Ok(())
    }

    fn keys(&self, prefix: &str) -> Result<Vec<String>, String> {
        Ok(self.0.lock().unwrap().0.keys().filter(|key| key.starts_with(prefix)).cloned().collect())
    }
}

fn shared(memory: &Memory) -> Shared {
    Arc::new(Base64Values(memory.clone()))
}

/// The recorder of another tab, which this test process plays.
fn other_tab(store: Shared, tab: &str) -> Recorder {
    Recorder::with_lock(store, TabLock::Held(tab.to_owned()))
}

const NOBODY: &dyn Fn(&str) -> bool = &|_| false;
/// This tab took the lock of every entry retention removes.
const ALL: &dyn Fn(&str) -> bool = &|_| true;

fn at(x: i64, y: i64) -> Value {
    json!({"x_nm": x * GRID_NM, "y_nm": y * GRID_NM})
}

fn last_symbol(session: &Session) -> String {
    session.project().unwrap().symbols().last().unwrap().id()
}

/// Ten edits of different kinds through the shared commands, ticking the recorder as frames
/// do: placements, a wire between pins, a move, a rotation, a rename, a board, an undo and a
/// free wire. Two edits share one frame, so one record covers both.
fn ten_edits(session: &mut Session, recorder: &mut Recorder) {
    let revision = |session: &Session| json!(session.revision());
    let mut tick = |session: &mut Session| recorder.tick(session, true);
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision(session)})).unwrap();
    tick(session);
    let first = last_symbol(session);
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":20 * GRID_NM,"y_nm":0,"expected_revision":revision(session)})).unwrap();
    tick(session);
    let second = last_symbol(session);
    let wire = json!({"from":{"symbol":first,"terminal":"2"},"to":{"symbol":second,"terminal":"1"},"bends":[],"expected_revision":revision(session)});
    session.apply(DRAW_WIRE, &wire).unwrap();
    tick(session);
    session.apply(MOVE_SYMBOL, &json!({"symbol":second,"x_nm":20 * GRID_NM,"y_nm":10 * GRID_NM,"expected_revision":revision(session)})).unwrap();
    session.apply(ROTATE_SYMBOL, &json!({"symbol":first,"expected_revision":revision(session)})).unwrap();
    tick(session);
    session.apply("project.rename", &json!({"name":"Recovered"})).unwrap();
    tick(session);
    session.apply("pcb.create_board", &json!({"expected_revision":revision(session)})).unwrap();
    tick(session);
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":20 * GRID_NM,"expected_revision":revision(session)})).unwrap();
    tick(session);
    session.apply("edit.undo", &json!({})).unwrap();
    tick(session);
    session.apply(DRAW_WIRE, &json!({"from":at(-10, -10),"to":at(0, -20),"bends":[at(0, -10)],"expected_revision":revision(session)})).unwrap();
    tick(session);
}

fn new_project(name: &str) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":name})).unwrap();
    session
}

fn documents(session: &Session) -> Documents {
    encode_documents(session.snapshot().unwrap()).unwrap()
}

/// The done test: ten unsaved edits, then the tab dies without any cleanup. A new tab is
/// offered the entry, and Recover gives a project equal to the state before the tab died,
/// replayed from the snapshot and journal records.
#[test]
fn ten_unsaved_edits_survive_a_killed_tab() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("Before");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    ten_edits(&mut session, &mut recorder);
    let expected = documents(&session);
    let id = recorder.entry.as_ref().unwrap().id.clone();
    assert!(memory.keys().contains(&record_key(&id, 0)), "edits are recorded in the journal, not only in snapshots");
    // Killed: the recorder and the session go away without removing anything.
    drop((recorder, session));

    let entries = list(&store, None, NOBODY, ALL).unwrap();
    assert_eq!(entries.iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>(), [id.as_str()]);
    let project_id = id_parts(&id).0.unwrap();
    assert_eq!(list(&store, Some(project_id), NOBODY, ALL).unwrap().len(), 1);
    assert!(list(&store, Some("00000000-0000-0000-0000-000000000000"), NOBODY, ALL).unwrap().is_empty());
    let (claim, recovered) = recover(&store, &id, NOBODY).unwrap();
    assert_eq!(recovered.stop, None);
    assert_eq!(encode_documents(recovered.project).unwrap(), expected);
    // A recovered entry stays until it is discarded or its work is kept elsewhere.
    drop(claim);
    assert_eq!(list(&store, None, NOBODY, ALL).unwrap().len(), 1);
}

/// The stored keys are the desktop format: the snapshot is a desktop `.pc` and the header and
/// records, read in order, are a desktop `.journal`.
#[test]
fn stored_entry_is_the_desktop_format() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("Format");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    ten_edits(&mut session, &mut recorder);
    let id = recorder.entry.as_ref().unwrap().id.clone();
    let snapshot = store.get(&key(&id, "pc")).unwrap().unwrap();
    assert!(snapshot.starts_with(journal::MAGIC));
    let (header, mut replayed) = journal::decode_snapshot(&snapshot).unwrap();
    let mut journal_file = store.get(&key(&id, "journal")).unwrap().unwrap();
    assert_eq!(journal::read_header(journal_file.as_slice()).unwrap().generation, header.generation);
    for index in 0..recorder.entry.as_ref().unwrap().records {
        journal_file.extend(store.get(&record_key(&id, index)).unwrap().unwrap());
    }
    let (mut sha256, mut commands) = (journal::documents_sha256(&replayed), Vec::new());
    assert_eq!(journal::replay(&mut journal_file.as_slice(), &header.generation, &mut replayed, &mut sha256, &mut commands).unwrap(), None);
    assert_eq!(replayed, documents(&session));
    assert!(commands.len() >= 2 && commands.len() < 10, "frames coalesce edits: {commands:?}");
}

/// Discard removes every key of the entry and nothing else; the session it came from is not
/// touched.
#[test]
fn discard_leaves_no_recovery_copy() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut first = new_project("First");
    let mut second = new_project("Second");
    let mut a = other_tab(store.clone(), "0000aaaa");
    let mut b = other_tab(store.clone(), "0000bbbb");
    a.tick(&mut first, true);
    b.tick(&mut second, true);
    ten_edits(&mut first, &mut a);
    let (a_id, b_id) = (a.entry.as_ref().unwrap().id.clone(), b.entry.as_ref().unwrap().id.clone());
    drop((a, b));
    discard(&store, &a_id, NOBODY).unwrap();
    assert!(memory.keys().iter().all(|key| !key.contains(&a_id)));
    assert!(memory.keys().iter().any(|key| key.contains(&b_id)));
    assert_eq!(list(&store, None, NOBODY, ALL).unwrap().iter().map(|entry| entry.id.clone()).collect::<Vec<_>>(), [b_id]);
    assert_eq!(discard(&store, &a_id, NOBODY).unwrap_err(), BUSY);
}

/// A download leaves the project unsaved, so the entry stays and keeps recording; a real save
/// or a decision not to keep the work removes it.
#[test]
fn only_a_real_save_or_close_removes_the_entry() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("Download");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    ten_edits(&mut session, &mut recorder);
    // A download changes nothing the recorder sees: the project is still unsaved.
    recorder.tick(&mut session, true);
    assert_eq!(list(&store, None, NOBODY, ALL).unwrap().len(), 1);
    // A real save makes the project clean.
    recorder.tick(&mut session, false);
    assert!(memory.keys().is_empty());
    assert_eq!(recorder.stored(), None);
    // Edits after the save start a new entry; closing the project without saving removes it.
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":40 * GRID_NM,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    assert_eq!(list(&store, None, NOBODY, ALL).unwrap().len(), 1);
    let mut replaced = new_project("Other");
    std::mem::swap(&mut session, &mut replaced);
    recorder.tick(&mut session, true);
    let entries = list(&store, None, NOBODY, ALL).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].project_id.as_deref(), Some(session.project().unwrap().id().to_string().as_str()));
}

/// With the store full, editing continues, recording stops with one notice, nothing more is
/// written, and the entry keeps its last complete state.
#[test]
fn full_store_keeps_editing_and_says_recovery_is_off_once() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("Full");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    let kept = documents(&session);
    memory.fill_up(0);
    let before = memory.snapshot();
    let revision = session.revision();
    ten_edits(&mut session, &mut recorder);
    assert!(session.revision() > revision && documents(&session) != kept, "editing went on");
    let notice = recorder.notice().unwrap().to_owned();
    assert_eq!(notice, format!("{OFF}: browser storage is full"));
    recorder.tick(&mut session, true);
    assert_eq!(recorder.notice(), Some(notice.as_str()));
    let (id, after) = (recorder.entry.as_ref().unwrap().id.clone(), memory.snapshot());
    assert_eq!(before.keys().collect::<Vec<_>>(), after.keys().collect::<Vec<_>>());
    drop(recorder);
    let (_, recovered) = recover(&store, &id, NOBODY).unwrap();
    assert_eq!(encode_documents(recovered.project).unwrap(), kept);
}

/// A store with no room for a first snapshot leaves no partial entry behind.
#[test]
fn store_without_room_for_a_snapshot_leaves_nothing() {
    let memory = Memory::default();
    memory.fill_up(0);
    let mut session = new_project("Empty");
    let mut recorder = other_tab(shared(&memory), "0000beef");
    recorder.tick(&mut session, true);
    ten_edits(&mut session, &mut recorder);
    assert!(recorder.notice().unwrap().starts_with(OFF));
    assert!(memory.keys().is_empty());
}

/// A torn last record recovers the state before it.
#[test]
fn torn_record_recovers_the_last_complete_state() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("Torn");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    let complete = documents(&session);
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":20 * GRID_NM,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    let id = recorder.entry.as_ref().unwrap().id.clone();
    let last = record_key(&id, 1);
    let mut frame = store.get(&last).unwrap().unwrap();
    frame.truncate(frame.len() - 5);
    store.set(&last, &frame).unwrap();
    let (_, recovered) = recover(&store, &id, NOBODY).unwrap();
    assert!(matches!(recovered.stop, Some(Stop::Unreadable { index: 1, .. })));
    assert_eq!(encode_documents(recovered.project).unwrap(), complete);
}

/// A new snapshot replaces the journal; edits after it still recover, and a tab that died
/// between the snapshot and the new journal header recovers the new snapshot.
#[test]
fn rebased_entry_recovers() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("Rebase");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    ten_edits(&mut session, &mut recorder);
    let id = recorder.entry.as_ref().unwrap().id.clone();
    let old_journal = store.get(&key(&id, "journal")).unwrap().unwrap();
    recorder.entry.as_mut().unwrap().rebase(store.as_ref()).unwrap();
    assert!(!memory.keys().contains(&record_key(&id, 0)));
    let snapshot_state = documents(&session);
    // Died after the new snapshot, before its journal header: the old header names another one.
    store.set(&key(&id, "journal"), &old_journal).unwrap();
    let (claim, recovered) = recover(&store, &id, NOBODY).unwrap();
    assert_eq!(recovered.stop, Some(Stop::OtherSnapshot));
    assert_eq!(encode_documents(recovered.project).unwrap(), snapshot_state);
    drop(claim);
    recorder.entry.as_mut().unwrap().rebase(store.as_ref()).unwrap();
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":40 * GRID_NM,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    let (_, recovered) = recover(&store, &id, NOBODY).unwrap();
    assert_eq!((recovered.stop, encode_documents(recovered.project).unwrap()), (None, documents(&session)));
}

/// Entries another open tab writes or has claimed are neither offered, recovered nor removed,
/// and neither is this tab's own entry.
#[test]
fn entries_in_use_are_not_offered() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("Busy");
    let mut writer = other_tab(store.clone(), "0000beef");
    writer.tick(&mut session, true);
    let id = writer.entry.as_ref().unwrap().id.clone();
    let open = tab_lock("0000beef");
    let writing = |name: &str| name == open;
    assert!(list(&store, None, &writing, ALL).unwrap().is_empty());
    assert_eq!(recover(&store, &id, &writing).unwrap_err(), BUSY);
    assert_eq!(discard(&store, &id, &writing).unwrap_err(), BUSY);
    let claimed = entry_lock(&id);
    assert!(list(&store, None, &|name: &str| name == claimed, ALL).unwrap().is_empty());
    let mut own = other_tab(store.clone(), "0000aaaa");
    let mut mine = new_project("Mine");
    own.tick(&mut mine, true);
    let own_lock = tab_lock("0000aaaa");
    assert_eq!(list(&store, None, &|name: &str| name == own_lock, ALL).unwrap().iter().map(|entry| entry.id.clone()).collect::<Vec<_>>(), [id]);
}

/// Listing removes entries no tab holds past the retention age, without a snapshot, or beyond
/// the newest eight.
#[test]
fn listing_applies_retention() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut ids = Vec::new();
    for index in 0..10u64 {
        let mut session = new_project("Retained");
        let mut recorder = other_tab(store.clone(), &format!("{index:08x}"));
        recorder.tick(&mut session, true);
        let id = recorder.entry.as_ref().unwrap().id.clone();
        // Oldest first, a minute apart.
        memory.put(&key(&id, "time"), base64::engine::general_purpose::STANDARD.encode((now_millis() / 1000 - 600 + index * 60).to_string()));
        ids.push(id);
    }
    let stale = "00000000-0000-0000-0000-000000000001-0000cccc-1";
    store.set(&key(stale, "time"), (now_millis() / 1000 - RETENTION_SECONDS - 60).to_string().as_bytes()).unwrap();
    store.set(&key(stale, "pc"), b"old").unwrap();
    let headless = "00000000-0000-0000-0000-000000000002-0000dddd-1";
    store.set(&key(headless, "journal"), b"torn").unwrap();
    let entries = list(&store, None, NOBODY, ALL).unwrap();
    let expected_newest_eight: Vec<String> = ids[2..10].iter().rev().cloned().collect();
    assert_eq!(expected_newest_eight.len(), 8);
    assert_eq!(entries.iter().map(|entry| entry.id.clone()).collect::<Vec<_>>(), expected_newest_eight);
    assert!(memory.keys().iter().all(|key| !key.contains(stale) && !key.contains(headless) && !key.contains(&ids[0]) && !key.contains(&ids[1])));
}

/// Without browser storage, or without Web Locks, editing goes on and the tab says once that
/// recovery is off.
#[test]
fn unavailable_store_says_recovery_is_off_once_there_is_work() {
    let mut unlocked = Recorder::unavailable(NO_LOCKS);
    let mut session = new_project("Unlocked");
    unlocked.tick(&mut session, true);
    assert_eq!(unlocked.notice(), Some(format!("{OFF}: this browser can't coordinate recovery between tabs").as_str()));

    let mut recorder = Recorder::unavailable(NO_STORAGE);
    let mut session = Session::default();
    recorder.tick(&mut session, false);
    assert_eq!(recorder.notice(), None);
    session.apply("project.new", &json!({"name":"Nowhere"})).unwrap();
    recorder.tick(&mut session, true);
    assert_eq!(recorder.notice(), Some(format!("{OFF}: browser storage is unavailable").as_str()));
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    assert_eq!(recorder.stored(), None);
}

/// Retention removes an entry only under its entry lock, after finding it again: an entry
/// another tab claimed after the candidates were first read keeps its keys, and so does one
/// that changed since.
#[test]
fn retention_keeps_an_entry_claimed_after_it_was_read() {
    let memory = Memory::default();
    let store = shared(&memory);
    let stale = "00000000-0000-0000-0000-000000000001-0000cccc-1";
    let gone = "00000000-0000-0000-0000-000000000002-0000dddd-1";
    for id in [stale, gone] {
        store.set(&key(id, "time"), (now_millis() / 1000 - RETENTION_SECONDS - 60).to_string().as_bytes()).unwrap();
        store.set(&key(id, "pc"), b"old").unwrap();
    }
    assert_eq!(retention_candidates(store.as_ref(), NOBODY).unwrap(), [stale, gone]);
    // Lock refusal alone (without `held` filtering `stale` out) keeps `stale` while removing `gone`.
    prune(store.as_ref(), NOBODY, &|id: &str| id == gone).unwrap();
    assert!(memory.keys().iter().any(|key| key.contains(stale)));
    assert!(memory.keys().iter().all(|key| !key.contains(gone)));
    // Restore `gone` and check that a reported held claim also hides `stale` from `list`.
    store.set(&key(gone, "time"), (now_millis() / 1000 - RETENTION_SECONDS - 60).to_string().as_bytes()).unwrap();
    store.set(&key(gone, "pc"), b"old").unwrap();
    let claimed = entry_lock(stale);
    let held = |name: &str| name == claimed;
    assert!(list(&store, None, &held, &|id: &str| id == gone).unwrap().is_empty());
    assert!(memory.keys().iter().any(|key| key.contains(stale)));
    assert!(memory.keys().iter().all(|key| !key.contains(gone)));
    // Locked, but written again before it is found again: no longer past retention, so kept.
    store.set(&key(stale, "time"), (now_millis() / 1000).to_string().as_bytes()).unwrap();
    assert_eq!(list(&store, None, NOBODY, ALL).unwrap().len(), 1);
    assert!(memory.keys().iter().any(|key| key.contains(stale)));
}

/// An entry the recorder no longer keeps but could not remove is removed on a later frame,
/// also after recording stopped, without starting to record again.
#[test]
fn failed_cleanup_is_tried_again_until_it_succeeds() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("Saved");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    assert!(!memory.keys().is_empty());
    // Saved while storage refuses removal.
    memory.refuse_removal(true);
    recorder.tick(&mut session, false);
    recorder.tick(&mut session, false);
    assert_eq!(recorder.stored(), None);
    assert!(!memory.keys().is_empty());
    memory.refuse_removal(false);
    recorder.tick(&mut session, false);
    assert!(memory.keys().is_empty());
    assert_eq!(recorder.notice(), None);

    // A first snapshot without room, whose cleanup is refused too, leaves its time key.
    let memory = Memory::default();
    memory.fill_up(200);
    memory.refuse_removal(true);
    let mut recorder = other_tab(shared(&memory), "0000beef");
    let mut session = new_project("Failed");
    recorder.tick(&mut session, true);
    assert!(recorder.notice().unwrap().starts_with(OFF));
    assert_eq!(memory.keys().len(), 1);
    memory.refuse_removal(false);
    recorder.tick(&mut session, true);
    recorder.tick(&mut session, true);
    assert!(memory.keys().is_empty());
    assert_eq!(recorder.stored(), None);
}

/// A removal storage refuses is an error: a rebase keeps the old journal header, so the new
/// snapshot is recovered alone, and Discard says it failed and leaves the entry offered.
#[test]
fn failed_removal_is_reported() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("Kept");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    ten_edits(&mut session, &mut recorder);
    let id = recorder.entry.as_ref().unwrap().id.clone();
    assert!(recorder.entry.as_ref().unwrap().records > 0);
    let header = store.get(&key(&id, "journal")).unwrap();
    memory.refuse_removal(true);
    assert!(recorder.entry.as_mut().unwrap().rebase(store.as_ref()).is_err());
    assert_eq!(store.get(&key(&id, "journal")).unwrap(), header);
    drop(recorder);
    let (claim, recovered) = recover(&store, &id, NOBODY).unwrap();
    assert_eq!(recovered.stop, Some(Stop::OtherSnapshot));
    assert_eq!(encode_documents(recovered.project).unwrap(), documents(&session));
    drop(claim);
    assert_eq!(discard(&store, &id, NOBODY).unwrap_err(), "browser storage is unavailable");
    memory.refuse_removal(false);
    assert_eq!(list(&store, None, NOBODY, ALL).unwrap().len(), 1);
    discard(&store, &id, NOBODY).unwrap();
    assert!(memory.keys().is_empty());
}

/// A value that is not Base64 is damage to its own entry: a damaged record ends replay before
/// it, and a damaged time does not keep other entries from the offer.
#[test]
fn damaged_values_stay_with_their_entry() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("Damaged");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    let complete = documents(&session);
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":20 * GRID_NM,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    let id = recorder.entry.as_ref().unwrap().id.clone();
    assert!(memory.keys().contains(&record_key(&id, 1)));
    drop(recorder);
    memory.put(&record_key(&id, 1), "not Base64!".into());
    let (claim, recovered) = recover(&store, &id, NOBODY).unwrap();
    assert!(matches!(recovered.stop, Some(Stop::Unreadable { index: 1, .. })));
    assert_eq!(encode_documents(recovered.project).unwrap(), complete);
    drop(claim);

    let mut other = new_project("Other");
    let mut writer = other_tab(store.clone(), "0000aaaa");
    writer.tick(&mut other, true);
    let other_id = writer.entry.as_ref().unwrap().id.clone();
    drop(writer);
    memory.put(&key(&id, "time"), "not Base64!".into());
    let entries = list(&store, None, NOBODY, ALL).unwrap();
    assert_eq!(entries.iter().map(|entry| entry.id.clone()).collect::<Vec<_>>(), [other_id]);
}

/// A recent entry with a damaged (non-Base64) snapshot is offered so the person can remove it:
/// Recover still refuses it and keeps the entry, while confirmed Discard claims and deletes
/// every key of the entry. A missing snapshot key is still refused as busy.
#[test]
fn discard_removes_a_damaged_snapshot_while_recover_refuses_it() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("DamagedSnapshot");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    let id = recorder.entry.as_ref().unwrap().id.clone();
    drop(recorder);

    memory.put(&key(&id, "pc"), "not Base64!".into());
    let entries = list(&store, None, NOBODY, ALL).unwrap();
    assert_eq!(entries.iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>(), [id.as_str()]);

    assert!(recover(&store, &id, NOBODY).is_err());
    assert!(memory.keys().contains(&key(&id, "pc")), "failed recover leaves the entry in place");

    discard(&store, &id, NOBODY).unwrap();
    assert!(memory.keys().is_empty());
    assert!(list(&store, None, NOBODY, ALL).unwrap().is_empty());
    assert_eq!(discard(&store, &id, NOBODY).unwrap_err(), BUSY);
}

/// The recorder writes nothing until its exclusive writer Web Lock is confirmed. Once confirmed,
/// it records using that confirmed token; if lock acquisition fails or disconnects, it never
/// writes and reports recovery off once there is unsaved work.
#[test]
fn recorder_waits_for_confirmed_tab_lock_before_writing() {
    let memory = Memory::default();
    let store = shared(&memory);
    let (send, recv) = std::sync::mpsc::channel();
    let mut recorder = Recorder::with_lock(store.clone(), TabLock::Pending(recv));
    let mut session = new_project("PendingLock");
    recorder.tick(&mut session, true);
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    assert!(memory.keys().is_empty(), "nothing written while writer lock is still pending");
    assert_eq!(recorder.stored(), None);
    assert_eq!(recorder.notice(), None);

    let confirmed = "0123456789abcdef";
    send.send(Ok(confirmed.to_owned())).unwrap();
    recorder.tick(&mut session, true);
    let id = recorder.entry.as_ref().unwrap().id.clone();
    assert_eq!(id_parts(&id).1, Some(confirmed));
    assert_eq!(recorder.stored(), Some((session.project().unwrap().id(), session.history_root_revision())));
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":20 * GRID_NM,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    let expected = documents(&session);
    drop(recorder);
    let (_, recovered) = recover(&store, &id, NOBODY).unwrap();
    assert_eq!(encode_documents(recovered.project).unwrap(), expected);

    // Refused writer lock: never writes, shows NO_LOCKS notice once there is unsaved work.
    let memory_refused = Memory::default();
    let (send_err, recv_err) = std::sync::mpsc::channel();
    let mut refused = Recorder::with_lock(shared(&memory_refused), TabLock::Pending(recv_err));
    send_err.send(Err(NO_LOCKS)).unwrap();
    refused.tick(&mut session, true);
    assert!(memory_refused.keys().is_empty());
    assert_eq!(refused.stored(), None);
    assert_eq!(refused.notice(), Some(format!("{OFF}: {NO_LOCKS}").as_str()));

    // Disconnected lock channel also fails closed without writing.
    let memory_drop = Memory::default();
    let (send_drop, recv_drop) = std::sync::mpsc::channel();
    let mut dropped = Recorder::with_lock(shared(&memory_drop), TabLock::Pending(recv_drop));
    drop(send_drop);
    dropped.tick(&mut session, true);
    assert!(memory_drop.keys().is_empty());
    assert_eq!(dropped.notice(), Some(format!("{OFF}: {NO_LOCKS}").as_str()));
}

fn poll_once<T>(future: impl std::future::Future<Output = T>) -> std::task::Poll<T> {
    let mut future = std::pin::pin!(future);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    future.as_mut().poll(&mut cx)
}

/// Acquiring a tab lock retries with a fresh token when another tab already holds the candidate
/// lock, and stops with [`NO_LOCKS`] after [`MAX_TAB_LOCK_ATTEMPTS`] refusals.
#[test]
fn acquire_tab_lock_retries_colliding_tokens_and_fails_when_all_refused() {
    let mut seen = Vec::new();
    let tokens = ["aaaa0001", "aaaa0002", "aaaa0003"];
    let acquired = poll_once(acquire_tab_lock(
        |attempt| tokens[attempt].to_owned(),
        |name| {
            seen.push(name.clone());
            let granted = name == tab_lock("aaaa0003");
            async move { granted }
        },
    ));
    assert_eq!(acquired, std::task::Poll::Ready(Ok("aaaa0003".to_owned())));
    assert_eq!(seen, [tab_lock("aaaa0001"), tab_lock("aaaa0002"), tab_lock("aaaa0003")]);

    let mut attempts = 0;
    let refused = poll_once(acquire_tab_lock(
        |attempt| format!("{attempt:016x}"),
        |_name| {
            attempts += 1;
            async { false }
        },
    ));
    assert_eq!(refused, std::task::Poll::Ready(Err(NO_LOCKS)));
    assert_eq!(attempts, MAX_TAB_LOCK_ATTEMPTS);
}

/// Entry IDs parse both 8-character legacy tokens and 16-character (64-bit) tokens.
#[test]
fn id_parts_handles_legacy_and_64_bit_tab_tokens() {
    let uuid = "00000000-0000-0000-0000-000000000001";
    assert_eq!(id_parts(&format!("{uuid}-0000beef-1a")), (Some(uuid), Some("0000beef")));
    assert_eq!(id_parts(&format!("{uuid}-0123456789abcdef-1a")), (Some(uuid), Some("0123456789abcdef")));
    assert_eq!(id_parts(&format!("{uuid}--1a")), (Some(uuid), None));
    assert_eq!(id_parts(&format!("{uuid}-no-stamp-hyphen")), (Some(uuid), Some("no")));
    assert_eq!(id_parts("not-a-uuid-0000beef-1a"), (None, None));
}

/// When Recover succeeds but the new tab has no room for a replacement entry, the source entry
/// stays while the project remains open (and on interruption), and is removed if the project
/// is deliberately closed or replaced after Don't Save.
#[test]
fn adopted_source_is_removed_on_dont_save_when_storage_was_too_full_to_replace() {
    let make_source = |memory: &Memory, name: &str| {
        let store = shared(memory);
        let mut session = new_project(name);
        let mut writer = other_tab(store.clone(), "0000beef");
        writer.tick(&mut session, true);
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        writer.tick(&mut session, true);
        let id = writer.entry.as_ref().unwrap().id.clone();
        let saved = documents(&session);
        drop(writer);
        (store, id, saved)
    };

    // Interruption (tab dropped while recovered project is still open) preserves the source.
    let memory = Memory::default();
    let (store, source_id, saved) = make_source(&memory, "TightQuota");
    memory.fill_up(0);
    let (claim, recovered) = recover(&store, &source_id, NOBODY).unwrap();
    let mut session = Session::default();
    session.open_snapshot(recovered.project);
    let mut recorder = other_tab(store.clone(), "0000cafe");
    recorder.adopt(session.project().unwrap().id(), session.history_root_revision(), claim);
    recorder.tick(&mut session, true);
    assert_eq!(recorder.stored(), None);
    assert!(recorder.notice().unwrap().starts_with(OFF));
    assert!(recorder.adopted.is_some());
    assert!(memory.keys().contains(&key(&source_id, "pc")));
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":20 * GRID_NM,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    assert!(recorder.adopted.is_some());
    drop(recorder);
    let (_, after_kill) = recover(&store, &source_id, NOBODY).unwrap();
    assert_eq!(encode_documents(after_kill.project).unwrap(), saved);

    // Deliberate Close Project (Don't Save) removes the held source even though recording stopped.
    let (claim, recovered) = recover(&store, &source_id, NOBODY).unwrap();
    let mut session = Session::default();
    session.open_snapshot(recovered.project);
    let mut recorder = other_tab(store.clone(), "0000face");
    recorder.adopt(session.project().unwrap().id(), session.history_root_revision(), claim);
    recorder.tick(&mut session, true);
    assert!(recorder.notice().unwrap().starts_with(OFF));
    assert!(recorder.adopted.is_some());
    session.close_project();
    recorder.tick(&mut session, false);
    assert!(recorder.adopted.is_none());
    assert!(recorder.retiring.is_empty());
    assert!(memory.keys().is_empty());
    assert!(list(&store, None, NOBODY, ALL).unwrap().is_empty());

    // Deliberate replacement with New Project (Don't Save) also removes the held source.
    let memory = Memory::default();
    let (store, source_id, _) = make_source(&memory, "Replaced");
    memory.fill_up(0);
    let (claim, recovered) = recover(&store, &source_id, NOBODY).unwrap();
    let mut session = Session::default();
    session.open_snapshot(recovered.project);
    let mut recorder = other_tab(store.clone(), "0000d00d");
    recorder.adopt(session.project().unwrap().id(), session.history_root_revision(), claim);
    recorder.tick(&mut session, true);
    assert!(recorder.notice().unwrap().starts_with(OFF));
    assert!(recorder.adopted.is_some());
    session.apply("project.new", &json!({"name":"Fresh"})).unwrap();
    recorder.tick(&mut session, true);
    assert!(recorder.adopted.is_none());
    assert!(recorder.retiring.is_empty());
    assert!(memory.keys().is_empty());
    assert_eq!(recorder.stored(), None);
}

/// Normal recovery removes the source once the tab's own entry holds the recovered project;
/// if storage refuses removal (including on Don't Save before the writer lock settles), the
/// claim stays in `retiring` until a later frame removes it.
#[test]
fn adopted_source_is_removed_on_replacement_and_retries_failed_removal() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut first = new_project("Handoff");
    let mut tab1 = other_tab(store.clone(), "0000beef");
    tab1.tick(&mut first, true);
    let source_id = tab1.entry.as_ref().unwrap().id.clone();
    drop(tab1);

    // With room, storing the replacement entry removes the source immediately.
    let (claim, recovered) = recover(&store, &source_id, NOBODY).unwrap();
    let mut second = Session::default();
    second.open_snapshot(recovered.project);
    let mut tab2 = other_tab(store.clone(), "0000cafe");
    tab2.adopt(second.project().unwrap().id(), second.history_root_revision(), claim);
    tab2.tick(&mut second, true);
    let replacement_id = tab2.entry.as_ref().unwrap().id.clone();
    assert_ne!(replacement_id, source_id);
    assert!(tab2.adopted.is_none());
    assert!(tab2.retiring.is_empty());
    assert!(!memory.keys().contains(&key(&source_id, "pc")));
    assert!(memory.keys().contains(&key(&replacement_id, "pc")));
    drop(tab2);

    // While the writer lock is still pending and storage refuses removal, Don't Save moves the
    // claim into `retiring` and retries on later frames until removal succeeds.
    let (claim, recovered) = recover(&store, &replacement_id, NOBODY).unwrap();
    let mut third = Session::default();
    third.open_snapshot(recovered.project);
    let (_send, recv) = std::sync::mpsc::channel();
    let mut tab3 = Recorder::with_lock(store.clone(), TabLock::Pending(recv));
    tab3.adopt(third.project().unwrap().id(), third.history_root_revision(), claim);
    tab3.tick(&mut third, true);
    assert!(tab3.adopted.is_some());
    assert!(memory.keys().contains(&key(&replacement_id, "pc")));
    memory.refuse_removal(true);
    third.close_project();
    tab3.tick(&mut third, false);
    assert!(tab3.adopted.is_none());
    assert_eq!(tab3.retiring.len(), 1);
    assert!(memory.keys().contains(&key(&replacement_id, "pc")));
    memory.refuse_removal(false);
    tab3.tick(&mut third, false);
    assert!(tab3.retiring.is_empty());
    assert!(memory.keys().is_empty());
}

/// An in-app Don't Save close (`discard_open`) removes both the tab's own entry and any adopted
/// source synchronously before the close completes, so a reload or crash before the next frame
/// does not offer the discarded project again. When storage refuses removal, `discard_open`
/// returns the error and keeps pending cleanup queued for retry on later frames.
#[test]
fn discard_open_removes_before_close_and_reports_pending_cleanup() {
    // Healthy storage, live entry: removed immediately without waiting for another frame.
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("CloseNow");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    ten_edits(&mut session, &mut recorder);
    assert!(!memory.keys().is_empty());
    recorder.discard_open().unwrap();
    assert!(!recorder.has_pending_cleanup());
    assert!(memory.keys().is_empty());
    // Page reloads or dies before any later frame can tick: nothing is offered on next start.
    drop(recorder);
    assert!(list(&store, None, NOBODY, ALL).unwrap().is_empty());

    // Healthy storage, adopted source kept under tight quota: removed immediately on close.
    let memory = Memory::default();
    let store = shared(&memory);
    let mut first = new_project("AdoptedClose");
    let mut writer = other_tab(store.clone(), "0000beef");
    writer.tick(&mut first, true);
    let source_id = writer.entry.as_ref().unwrap().id.clone();
    drop(writer);
    memory.fill_up(0);
    let (claim, recovered) = recover(&store, &source_id, NOBODY).unwrap();
    let mut second = Session::default();
    second.open_snapshot(recovered.project);
    let mut recorder = other_tab(store.clone(), "0000cafe");
    recorder.adopt(second.project().unwrap().id(), second.history_root_revision(), claim);
    recorder.tick(&mut second, true);
    assert!(recorder.adopted.is_some());
    recorder.discard_open().unwrap();
    assert!(!recorder.has_pending_cleanup());
    assert!(memory.keys().is_empty());
    drop(recorder);
    assert!(list(&store, None, NOBODY, ALL).unwrap().is_empty());

    // Refused removal on Don't Save close: error returned, cleanup stays pending and retries.
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("CloseRefused");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    memory.refuse_removal(true);
    assert_eq!(recorder.discard_open().unwrap_err(), "browser storage is unavailable");
    assert!(recorder.has_pending_cleanup());
    assert_eq!(recorder.stored(), None);
    assert!(!memory.keys().is_empty());
    session.close_project();
    assert_eq!(recorder.tick(&mut session, false), None);
    assert!(recorder.has_pending_cleanup());
    memory.refuse_removal(false);
    assert_eq!(recorder.tick(&mut session, false), None);
    assert!(!recorder.has_pending_cleanup());
    assert!(memory.keys().is_empty());

    // Replacement whose cleanup fails reports once from `tick` and retries silently until clear.
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("ReplaceRefused");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    let old_id = recorder.entry.as_ref().unwrap().id.clone();
    memory.refuse_removal(true);
    session.apply("project.new", &json!({"name":"Next"})).unwrap();
    assert_eq!(recorder.tick(&mut session, false).as_deref(), Some("browser storage is unavailable"));
    assert!(recorder.has_pending_cleanup());
    assert!(memory.keys().iter().any(|k| k.contains(&old_id)));
    assert_eq!(recorder.tick(&mut session, false), None);
    memory.refuse_removal(false);
    assert_eq!(recorder.tick(&mut session, false), None);
    assert!(!recorder.has_pending_cleanup());
    assert!(memory.keys().is_empty());
}

/// A stand-in store whose `keys()` walk omits keys of one entry (modeling a live `localStorage`
/// key index shifting while another tab adds or removes keys) and can fail removal of one key.
#[derive(Debug)]
struct ShiftingKeys {
    memory: Memory,
    omit_prefix: String,
    fail_remove: Mutex<Option<String>>,
}

impl TextStore for ShiftingKeys {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.memory.get(key)
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.memory.set(key, value)
    }

    fn remove(&self, key: &str) -> Result<(), String> {
        if self.fail_remove.lock().unwrap().as_deref() == Some(key) {
            return Err(format!("refused removing {key}"));
        }
        self.memory.remove(key)
    }

    fn keys(&self, prefix: &str) -> Result<Vec<String>, String> {
        Ok(TextStore::keys(&self.memory, prefix)?.into_iter().filter(|name| !name.starts_with(&self.omit_prefix)).collect())
    }
}

/// Deleting an entry removes its contiguous `journal.<n>` records, `journal`, `pc` and `time`
/// directly by key name even when `store.keys()` misses all of them due to concurrent key-index
/// shifts by another tab. A failure mid-deletion leaves `.pc` and `.time` in place for retry,
/// and rebase removes old records from highest to lowest so a failed rebase leaves no index gap.
#[test]
fn remove_entry_is_independent_of_mutable_key_walk_and_keeps_snapshot_on_failure() {
    let memory = Memory::default();
    let plain = shared(&memory);
    let mut first = new_project("Target");
    let mut second = new_project("Neighbor");
    let mut a = other_tab(plain.clone(), "0000aaaa");
    let mut b = other_tab(plain.clone(), "0000bbbb");
    a.tick(&mut first, true);
    b.tick(&mut second, true);
    ten_edits(&mut first, &mut a);
    let a_id = a.entry.as_ref().unwrap().id.clone();
    let b_id = b.entry.as_ref().unwrap().id.clone();
    assert!(a.entry.as_ref().unwrap().records >= 2);
    drop((a, b));

    // Even when `keys()` returns NONE of `a_id`'s keys, Discard removes every one of them.
    let shifting = Arc::new(Base64Values(ShiftingKeys {
        memory: memory.clone(),
        omit_prefix: key(&a_id, ""),
        fail_remove: Mutex::new(Some(record_key(&a_id, 0))),
    }));
    let shifting_store: Shared = shifting.clone();

    // Fail removal on `journal.0`: Discard returns an error and leaves `.pc` and `.time` so the
    // entry remains offered in the dialog for a direct retry.
    assert!(discard(&shifting_store, &a_id, NOBODY).unwrap_err().contains("journal.0"));
    assert!(memory.keys().contains(&key(&a_id, "pc")));
    assert!(memory.keys().contains(&key(&a_id, "time")));
    assert!(memory.keys().contains(&record_key(&a_id, 0)));
    assert_eq!(list(&plain, None, NOBODY, ALL).unwrap().len(), 2);

    // Once removal succeeds, Discard deletes every key of `a_id` despite the shifting `keys()`
    // walk, without touching `b_id`.
    *shifting.0.fail_remove.lock().unwrap() = None;
    discard(&shifting_store, &a_id, NOBODY).unwrap();
    assert!(memory.keys().iter().all(|name| !name.contains(&a_id)), "leftover keys: {:?}", memory.keys());
    assert!(memory.keys().iter().any(|name| name.contains(&b_id)));

    // Rebase removes old records from highest to lowest: failing on `journal.0` leaves `journal.0`
    // intact (contiguous prefix) and removes higher records, so a later cleanup still finds it.
    let memory = Memory::default();
    let mut session = new_project("ReverseRebase");
    let mut recorder = other_tab(shared(&memory), "0000cccc");
    recorder.tick(&mut session, true);
    ten_edits(&mut session, &mut recorder);
    let id = recorder.entry.as_ref().unwrap().id.clone();
    let before_records = recorder.entry.as_ref().unwrap().records;
    assert!(before_records >= 2);
    let fail_on_zero =
        Base64Values(ShiftingKeys { memory: memory.clone(), omit_prefix: key(&id, ""), fail_remove: Mutex::new(Some(record_key(&id, 0))) });
    assert!(recorder.entry.as_mut().unwrap().rebase(&fail_on_zero).is_err());
    assert_eq!(recorder.entry.as_ref().unwrap().records, 1);
    assert!(memory.keys().contains(&record_key(&id, 0)));
    assert!(!memory.keys().contains(&record_key(&id, before_records - 1)));
    *fail_on_zero.0.fail_remove.lock().unwrap() = None;
    remove_entry(&fail_on_zero, &id).unwrap();
    assert!(memory.keys().is_empty());
}

/// A stand-in store whose `keys()` enumeration omits specific keys (modeling live `localStorage`
/// index shifts caused by another tab adding or removing unrelated keys during iteration), while
/// exact-key `get` / `exists` still sees them.
#[derive(Debug)]
struct OmittedKeys {
    memory: Memory,
    omitted: Vec<String>,
}

impl TextStore for OmittedKeys {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.memory.get(key)
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.memory.set(key, value)
    }

    fn remove(&self, key: &str) -> Result<(), String> {
        self.memory.remove(key)
    }

    fn keys(&self, prefix: &str) -> Result<Vec<String>, String> {
        Ok(TextStore::keys(&self.memory, prefix)?.into_iter().filter(|name| !self.omitted.contains(name)).collect())
    }
}

/// Retention uses enumeration only to discover entry IDs and reads `.pc` and `.time` by exact
/// key: a recent entry survives even when both scans miss its `.time` or `.pc` during indexed
/// enumeration, while genuinely missing, damaged, or expired timestamps are still removed.
#[test]
fn retention_reads_metadata_by_exact_key_despite_shifted_enumeration() {
    let memory = Memory::default();
    let plain = shared(&memory);

    let mut s1 = new_project("MissedTime");
    let mut r1 = other_tab(plain.clone(), "0000aaaa");
    r1.tick(&mut s1, true);
    let missed_time_id = r1.entry.as_ref().unwrap().id.clone();
    let expected_s1 = documents(&s1);
    drop(r1);

    let mut s2 = new_project("MissedSnapshot");
    let mut r2 = other_tab(plain.clone(), "0000bbbb");
    r2.tick(&mut s2, true);
    let missed_pc_id = r2.entry.as_ref().unwrap().id.clone();
    let expected_s2 = documents(&s2);
    drop(r2);

    // Truly expired, truly missing-time, and truly missing-snapshot entries must still be pruned.
    let expired_id = "00000000-0000-0000-0000-000000000001-0000cccc-1";
    plain.set(&key(expired_id, "time"), (now_millis() / 1000 - RETENTION_SECONDS - 60).to_string().as_bytes()).unwrap();
    plain.set(&key(expired_id, "pc"), b"old").unwrap();

    let missing_time_id = "00000000-0000-0000-0000-000000000002-0000dddd-1";
    plain.set(&key(missing_time_id, "pc"), b"no-time").unwrap();

    let damaged_time_id = "00000000-0000-0000-0000-000000000003-0000eeee-1";
    memory.put(&key(damaged_time_id, "time"), "not Base64!".into());
    plain.set(&key(damaged_time_id, "pc"), b"bad-time").unwrap();

    let headless_id = "00000000-0000-0000-0000-000000000004-0000ffff-1";
    plain.set(&key(headless_id, "time"), (now_millis() / 1000).to_string().as_bytes()).unwrap();
    plain.set(&key(headless_id, "journal"), b"no-pc").unwrap();

    // Enumeration skips `<missed_time_id>.time` and `<missed_pc_id>.pc` on EVERY scan.
    let shifted: Shared =
        Arc::new(Base64Values(OmittedKeys { memory: memory.clone(), omitted: vec![key(&missed_time_id, "time"), key(&missed_pc_id, "pc")] }));

    let mut candidates = retention_candidates(shifted.as_ref(), NOBODY).unwrap();
    candidates.sort();
    assert_eq!(candidates, [expired_id, missing_time_id, damaged_time_id, headless_id]);

    // Listing runs prune (a second shifted scan under lock) and still keeps both recent entries.
    let entries = list(&shifted, None, NOBODY, ALL).unwrap();
    let listed_ids: Vec<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
    assert_eq!(listed_ids.len(), 2);
    assert!(listed_ids.contains(&missed_time_id.as_str()));
    assert!(listed_ids.contains(&missed_pc_id.as_str()));
    assert!(entries.iter().all(|entry| entry.modified_unix_seconds.is_some()));

    // Truly bad entries were removed; both recent entries still recover completely.
    for gone in [expired_id, missing_time_id, damaged_time_id, headless_id] {
        assert!(memory.keys().iter().all(|name| !name.contains(gone)));
    }
    let (_, recovered_s1) = recover(&plain, &missed_time_id, NOBODY).unwrap();
    assert_eq!(encode_documents(recovered_s1.project).unwrap(), expected_s1);
    let (_, recovered_s2) = recover(&plain, &missed_pc_id, NOBODY).unwrap();
    assert_eq!(encode_documents(recovered_s2.project).unwrap(), expected_s2);
}

/// When a replacement entry is written successfully but storage refuses to remove the adopted
/// source entry, `tick` reports the failure through its returned cleanup error and keeps the
/// claim queued in `retiring` until a later frame removes it.
#[test]
fn replacement_cleanup_failure_is_reported_and_retried() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut first = new_project("ReplaceNotice");
    let mut tab1 = other_tab(store.clone(), "0000beef");
    tab1.tick(&mut first, true);
    let source_id = tab1.entry.as_ref().unwrap().id.clone();
    drop(tab1);

    let (claim, recovered) = recover(&store, &source_id, NOBODY).unwrap();
    let mut second = Session::default();
    second.open_snapshot(recovered.project);
    let mut tab2 = other_tab(store.clone(), "0000cafe");
    tab2.adopt(second.project().unwrap().id(), second.history_root_revision(), claim);
    // Allow writes for the replacement entry, but refuse removals for the adopted source.
    memory.refuse_removal(true);
    let error = tab2.tick(&mut second, true);
    assert_eq!(error.as_deref(), Some("browser storage is unavailable"));
    let replacement_id = tab2.entry.as_ref().unwrap().id.clone();
    assert_ne!(replacement_id, source_id);
    assert!(tab2.adopted.is_none());
    assert_eq!(tab2.retiring.len(), 1);
    assert!(tab2.has_pending_cleanup());
    assert!(memory.keys().contains(&key(&source_id, "pc")));
    assert!(memory.keys().contains(&key(&replacement_id, "pc")));

    // Subsequent frames while removal is still refused stay silent and keep retrying.
    assert_eq!(tab2.tick(&mut second, true), None);
    assert!(tab2.has_pending_cleanup());

    // Once storage allows removal, the retired claim clears and the replacement stays intact.
    memory.refuse_removal(false);
    assert_eq!(tab2.tick(&mut second, true), None);
    assert!(!tab2.has_pending_cleanup());
    assert!(tab2.retiring.is_empty());
    assert!(memory.keys().iter().all(|name| !name.contains(&source_id)));
    assert!(memory.keys().contains(&key(&replacement_id, "pc")));
}

/// A present, empty stored journal record (`""`, which Base64-decodes to zero bytes) is treated
/// as `Stop::Unreadable` at its key index rather than a clean end of journal, while a missing
/// key ends cleanly and any earlier stop reported by the shared reader is preserved.
#[test]
fn empty_journal_record_stops_as_unreadable_and_preserves_earlier_stop() {
    let memory = Memory::default();
    let store = shared(&memory);
    let mut session = new_project("EmptyRecord");
    let mut recorder = other_tab(store.clone(), "0000beef");
    recorder.tick(&mut session, true);
    let snapshot_docs = documents(&session);
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    let after_first_edit = documents(&session);
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":20 * GRID_NM,"expected_revision":session.revision()})).unwrap();
    recorder.tick(&mut session, true);
    let id = recorder.entry.as_ref().unwrap().id.clone();
    let original_record_0 = store.get(&record_key(&id, 0)).unwrap().unwrap();
    drop(recorder);

    // Present empty value at journal.1 -> restores after_first_edit with Stop::Unreadable at index 1.
    memory.put(&record_key(&id, 1), String::new());
    let (claim, recovered) = recover(&store, &id, NOBODY).unwrap();
    assert!(matches!(recovered.stop, Some(Stop::Unreadable { index: 1, .. })));
    assert_eq!(encode_documents(recovered.project).unwrap(), after_first_edit);
    drop(claim);

    // If journal.0 is ALSO torn, the earlier stop from journal::replay (index 0) is preserved.
    let mut torn = original_record_0.clone();
    torn.truncate(torn.len() - 5);
    store.set(&record_key(&id, 0), &torn).unwrap();
    let (claim, recovered) = recover(&store, &id, NOBODY).unwrap();
    assert!(matches!(recovered.stop, Some(Stop::Unreadable { index: 0, .. })));
    assert_eq!(encode_documents(recovered.project).unwrap(), snapshot_docs);
    drop(claim);

    // Missing journal.1 with valid journal.0 -> clean end of journal (stop is None).
    store.set(&record_key(&id, 0), &original_record_0).unwrap();
    store.remove(&record_key(&id, 1)).unwrap();
    let (claim, recovered) = recover(&store, &id, NOBODY).unwrap();
    assert_eq!(recovered.stop, None);
    assert_eq!(encode_documents(recovered.project).unwrap(), after_first_edit);
    drop(claim);

    // Present empty value at journal.0 -> restores snapshot with Stop::Unreadable at index 0.
    memory.put(&record_key(&id, 0), String::new());
    let (_, recovered) = recover(&store, &id, NOBODY).unwrap();
    assert!(matches!(recovered.stop, Some(Stop::Unreadable { index: 0, .. })));
    assert_eq!(encode_documents(recovered.project).unwrap(), snapshot_docs);
}
