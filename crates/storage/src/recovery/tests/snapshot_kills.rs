//! Real process interruption while replacing a recovery snapshot and its journal.

use super::*;
use std::{cell::Cell, time::Duration};

#[path = "../../../../../tests/support/save_kill.rs"]
mod save_kill;

const TEST: &str = "recovery::tests::snapshot_kills::killed_snapshot_publications_reopen_without_touching_saved_archive";
const PHASES: [&str; 4] = ["before snapshot rename", "after snapshot rename", "before journal rename", "after journal rename"];
const SAVED: &str = "saved.pc";
const ENTRY: &str = "entry";

thread_local! {
    // Armed in the child test thread only, after creating the baseline recovery entry.
    static CUT: Cell<Option<save_kill::Cut>> = const { Cell::new(None) };
}

/// Stop immediately before or after either rename. Compiled into the storage tests only.
pub(in crate::recovery) fn checkpoint(path: &Path, replaced: bool) {
    if let Some(cut) = CUT.get() {
        let first = if path.extension().is_some_and(|ext| ext == "pc") { 0 } else { 2 };
        let index = first + usize::from(replaced);
        cut.reached(index, PHASES[index]);
    }
}

/// Advance the saved fixture by a deterministic command, preserving the document identities.
fn rename(session: &mut Session, name: &str) -> Arc<Project> {
    session.apply("project.rename", &json!({"name": name})).unwrap();
    session.snapshot().unwrap()
}

/// Prepare one recoverable edit and start publishing a distinct snapshot while the entry's
/// writer lock is still held. A normal return is a failure, even if the files happen to open.
fn child_snapshot(work: &Path, cut: save_kill::Cut) -> ! {
    let mut session = Session::default();
    session.open_snapshot(crate::open(&work.join(SAVED)).unwrap());
    let base = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut writer = EditJournal::create(&work.join("recovery"), ENTRY, base).unwrap();
    let prior = rename(&mut session, "Journaled edit");
    let edit = CommittedEdit {
        command: "project.rename".to_owned(),
        params: json!({"name":"Journaled edit"}),
        revision: session.revision(),
        project: prior.clone(),
    };
    writer.append(&edit, encode_documents(prior).unwrap()).unwrap();
    let new = encode_documents(rename(&mut session, "Replacement snapshot")).unwrap();
    CUT.set(Some(cut));
    let result = writer.snapshot(new);
    CUT.set(None);
    panic!("child snapshot did not stop at checkpoint {}: {result:?}", cut.index);
}

/// A killed writer releases its lock. Startup must read exactly the journaled edit before the
/// snapshot rename, or the replacement after it even if the journal still names the dead base.
/// In every case the separately saved archive stays byte-identical and independently opens.
#[test]
fn killed_snapshot_publications_reopen_without_touching_saved_archive() {
    if let Some((work, cut)) = save_kill::child() {
        child_snapshot(&work, cut);
    }
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Original saved project"})).unwrap();
    let baseline = encode_documents(session.snapshot().unwrap()).unwrap();
    let bytes = encode_packed_documents(baseline.clone()).unwrap();
    let old = encode_documents(rename(&mut session, "Journaled edit")).unwrap();
    let new = encode_documents(rename(&mut session, "Replacement snapshot")).unwrap();
    assert!(baseline != old && old != new && new != baseline);

    let check = |index: usize, phase: &str, delay: Option<Duration>| {
        let work = tempfile::tempdir().unwrap();
        let saved = work.path().join(SAVED);
        fs::write(&saved, &bytes).unwrap();
        let spawning = crate::spawning();
        save_kill::kill_at(TEST, work.path(), index, phase, delay);
        drop(spawning);
        let store = work.path().join("recovery");
        let (claim, recovered) = offer::recover(&store, ENTRY).unwrap_or_else(|err| panic!("{phase}, {delay:?}: {err}"));
        if recovered.documents == old && index == 0 {
            assert_eq!(recovered.commands, ["project.rename"]);
            assert_eq!(recovered.stop, None);
        } else {
            assert!(index > 0 || delay.is_some(), "{phase}, {delay:?}: replaced before the rename");
            assert_eq!(recovered.documents, new, "{phase}, {delay:?}");
            assert!(recovered.commands.is_empty());
            let can_have_old_journal = index < 3;
            let can_have_new_journal = index + usize::from(delay.is_some()) >= 3;
            assert!(
                (can_have_old_journal && recovered.stop == Some(Stop::OtherSnapshot)) || (can_have_new_journal && recovered.stop.is_none()),
                "{phase}, {delay:?}: {:?}",
                recovered.stop
            );
        }
        drop(claim);
        let (_claim, reopened) = offer::recover(&store, ENTRY).unwrap();
        assert_eq!(reopened.documents, recovered.documents, "{phase}, {delay:?}: recovery changed on second open");
        assert_eq!(fs::read(&saved).unwrap(), bytes);
        assert_eq!(encode_documents(crate::open(&saved).unwrap()).unwrap(), baseline);
    };
    let mut seed = 0x51a7_0303;
    for (index, phase) in PHASES.into_iter().enumerate() {
        check(index, phase, None);
        if index + 1 < PHASES.len() {
            check(index, phase, Some(save_kill::sample_delay(&mut seed)));
        }
    }
}
