//! Guest-side fixture for the opt-in QEMU power-cut harness. Not used by ordinary tests.

use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use pcbcraft_engine::{
    Session,
    persistence::{Documents, decode_packed, encode_documents, encode_packed_documents},
};
use serde_json::json;

const ENTRY: &str = "power-cut";
const MARKER: &str = "/run/pcbcraft-power-cut-ready";
const ROOT: &str = "/var/tmp/pcbcraft-power-cut-fixture";

struct Gate {
    store: PathBuf,
    phase: String,
}

thread_local! {
    static SNAPSHOT_GATE: RefCell<Option<Gate>> = const { RefCell::new(None) };
}

/// Block the writer after telling the host which boundary it reached. The marker is in tmpfs
/// so producing it does not flush the destination filesystem. Fail if the host does not cut.
fn reached(phase: &str, target: &str) -> Result<(), String> {
    if phase == target {
        fs::write(MARKER, phase).map_err(|error| error.to_string())?;
        thread::sleep(Duration::from_secs(120));
        return Err("Host did not cut the VM at the selected checkpoint.".into());
    }
    Ok(())
}

/// Expose a rebase's rename boundaries only in this Linux test binary. Other tests neither
/// arm this thread-local gate nor touch the marker.
pub(crate) fn snapshot_checkpoint(dir: &Path, path: &Path, side: &str) -> Result<(), String> {
    SNAPSHOT_GATE.with_borrow(|gate| match gate {
        Some(gate) if gate.store == dir => {
            let extension = path.extension().and_then(|ext| ext.to_str()).ok_or("Missing recovery extension")?;
            reached(&format!("{side}-{extension}"), &gate.phase)
        }
        _ => Ok(()),
    })
}

/// Prepare distinct command-generated states once per overlay. Oracles are stored outside
/// both targets and flushed by the host before the interrupted write starts.
fn seed(root: &Path) -> Result<(), String> {
    fs::create_dir(root).map_err(|error| error.to_string())?;
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Synthetic saved project"})).map_err(|error| error.to_string())?;
    let old = encode_documents(session.snapshot().ok_or("Missing initial project snapshot")?)?;
    session.apply("project.rename", &json!({"name":"Synthetic newer project"})).map_err(|error| error.to_string())?;
    session
        .apply("sheet.create", &json!({"name":"Added during replacement","expected_revision":session.revision()}))
        .map_err(|error| error.to_string())?;
    let new = encode_documents(session.snapshot().ok_or("Missing updated project snapshot")?)?;
    assert_ne!(old, new);
    for (name, docs) in [("old.pc", &old), ("new.pc", &new)] {
        let bytes = encode_packed_documents(docs.clone())?;
        fs::write(root.join(name), bytes).map_err(|error| error.to_string())?;
    }
    crate::save(&root.join("project"), None, &old, &mut |_| Ok(()))?;
    drop(crate::recovery::EditJournal::create(&root.join("recovery"), ENTRY, old)?);
    Ok(())
}

/// Load a pre-flushed oracle with the regular archive codec.
fn oracle(root: &Path, name: &str) -> Result<Documents, String> {
    let bytes = fs::read(root.join(name)).map_err(|error| error.to_string())?;
    Ok(decode_packed(&bytes)?.documents)
}

/// Start a publication and wait for the host's power cut inside its selected checkpoint.
fn interrupt(root: &Path, mode: &str, phase: &str, old: &Documents, new: Documents) -> Result<(), String> {
    match mode {
        "folder" => crate::save(&root.join("project"), Some(old), &new, &mut |current| reached(current, phase)),
        "snapshot" => {
            let store = root.join("recovery");
            let mut journal = crate::recovery::EditJournal::create(&store, ENTRY, old.clone())?;
            // Reuse the ordinary rebase, with a same-thread gate scoped to this store.
            SNAPSHOT_GATE.with_borrow_mut(|slot| *slot = Some(Gate { store, phase: phase.to_owned() }));
            let result = journal.snapshot(new).map(drop);
            SNAPSHOT_GATE.with_borrow_mut(|slot| *slot = None);
            result
        }
        _ => Err("Unknown power-cut fixture mode.".into()),
    }
}

/// Recover and validate through the normal readers. Committed folder checkpoints must reopen the
/// new project; earlier folder checkpoints and snapshot checkpoints must hold a whole old or
/// whole new project. The independent target must still be at the old state.
fn verify(root: &Path, mode: &str, phase: &str, old: Documents, new: Documents) -> Result<(), String> {
    let folder = encode_documents(crate::open(&root.join("project"))?)?;
    let (_lock, entry) = crate::recovery::offer::recover(&root.join("recovery"), ENTRY)?;
    let recovered = encode_documents(entry.project)?;
    let (affected, independent) = if mode == "folder" { (folder, recovered) } else { (recovered, folder) };
    match (mode, phase) {
        ("folder", "journal" | "completed") => assert_eq!(affected, new, "committed folder update was lost"),
        ("folder", "staged") | ("snapshot", "before-pc" | "after-pc" | "before-journal" | "after-journal") => {
            assert!(affected == old || affected == new, "affected target contains neither complete state");
        }
        _ => return Err(format!("Unknown power-cut fixture phase {phase:?} for mode {mode:?}.")),
    }
    assert_eq!(independent, old, "independent target changed");
    Ok(())
}

/// The QEMU host driver invokes this ignored test in a disposable Linux guest. Build the
/// storage test binary on a compatible system, install it in the guest, and follow the
/// opt-in instructions in `docs/formats/native-project-storage.md`. No real VM cut has been run.
#[test]
#[ignore = "requires the disposable QEMU guest and host power-cut driver"]
fn power_cut_fixture() -> Result<(), String> {
    assert_eq!(std::env::var("PCBCRAFT_POWER_CUT_GUEST").as_deref(), Ok("disposable-qemu-guest"));
    let root = Path::new(ROOT);
    let action = std::env::var("PCBCRAFT_POWER_CUT_ACTION").map_err(|error| error.to_string())?;
    if action == "seed" {
        return seed(root);
    }
    let mode = std::env::var("PCBCRAFT_POWER_CUT_MODE").map_err(|error| error.to_string())?;
    assert!(matches!(mode.as_str(), "folder" | "snapshot"));
    let phase = std::env::var("PCBCRAFT_POWER_CUT_PHASE").map_err(|error| error.to_string())?;
    let old = oracle(root, "old.pc")?;
    let new = oracle(root, "new.pc")?;
    match action.as_str() {
        "cut" => {
            let result = interrupt(root, &mode, &phase, &old, new);
            Err(format!("host did not stop the guest: {result:?}"))
        }
        "verify" => verify(root, &mode, &phase, old, new),
        _ => Err(format!("Unknown power-cut fixture action: {action}")),
    }
}
