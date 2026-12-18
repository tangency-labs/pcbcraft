//! A test-only durability model for replacing an existing project folder.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use pcbcraft_engine::{Session, persistence::encode_documents};
use serde_json::json;

/// Report each operation to [`observe`] in order, only after it succeeds. Use live paths
/// including the traced root prefix for both ends of a rename and all other traced entries.
/// Creates need an unused name in an existing directory. Pass the entire file buffer in one
/// [`Self::Write`] before its [`Self::SyncFile`]; the model does not assemble partial writes.
pub(super) enum Op<'a> {
    /// Created a new directory at this path.
    Directory(&'a Path),
    /// Created a new empty regular file at this path.
    File(&'a Path),
    /// Wrote the full staged byte slice to an existing file with no prior unsynced write.
    Write(&'a Path, &'a [u8]),
    /// Flushed the pending write on this file to durable storage.
    SyncFile(&'a Path),
    /// Moved an existing live entry from the first path to the second path.
    Rename(&'a Path, &'a Path),
    /// Unlinked an existing live file or empty directory at this path.
    Remove(&'a Path),
    /// Flushed the live directory entries of this directory to durable storage.
    SyncDir(&'a Path),
}

thread_local! {
    static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

/// Observe successful operations only on the thread running the simulated save. Ordinary tests
/// (including recovery of the reconstructed images) do not arm the model.
pub(super) fn observe(op: Op<'_>) {
    TRACE.with_borrow_mut(|slot| {
        if let Some(trace) = slot {
            trace.apply(op);
        }
    });
}

type Inode = usize;
type Entries = BTreeMap<OsString, Inode>;
type Image = BTreeMap<PathBuf, Option<Arc<[u8]>>>;

/// A rename changes names, not file data or the contents of the moved directory.
enum Node {
    Dir { live: Entries, durable: Entries },
    File { durable: Arc<[u8]>, pending: Option<Arc<[u8]>> },
}

struct Cut {
    operation: &'static str,
    path: PathBuf,
    lost: Image,
    torn: Option<Image>,
}

struct Trace {
    root: PathBuf,
    nodes: Vec<Node>,
    last_write: Option<Inode>,
    cuts: Vec<Cut>,
}

impl Trace {
    /// Start with a durable root at inode zero. Other nodes are assigned stable model identities.
    fn empty(root: &Path) -> Self {
        Self { root: root.to_owned(), nodes: vec![Node::Dir { live: Entries::new(), durable: Entries::new() }], last_write: None, cuts: Vec::new() }
    }

    /// Capture the full pre-existing project as durable, including any empty directories.
    fn seed(&mut self, from: &Path, parent: Inode) {
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let id = self.nodes.len();
            if kind.is_dir() {
                self.nodes.push(Node::Dir { live: Entries::new(), durable: Entries::new() });
                self.seed(&entry.path(), id);
            } else {
                assert!(kind.is_file(), "nonregular fixture entry: {:?}", entry.path());
                self.nodes.push(Node::File { durable: fs::read(entry.path()).unwrap().into(), pending: None });
            }
            let Node::Dir { live, durable } = &mut self.nodes[parent] else { panic!("seed parent is not a directory") };
            live.insert(entry.file_name(), id);
            durable.insert(entry.file_name(), id);
        }
    }

    /// Resolve the working, not durable, name for the next operation in the save trace.
    fn live_id(&self, relative: &Path) -> Inode {
        relative.components().fold(0, |parent, component| {
            let Node::Dir { live, .. } = &self.nodes[parent] else { panic!("file cannot contain a child") };
            live[component.as_os_str()]
        })
    }

    /// Return the working parent map used by one create, rename or unlink.
    fn live_parent(&mut self, relative: &Path) -> &mut Entries {
        let parent = self.live_id(relative.parent().unwrap());
        let Node::Dir { live, .. } = &mut self.nodes[parent] else { panic!("file cannot contain a child") };
        live
    }

    /// Replay one actual operation, then retain the state that a cut immediately after it sees.
    fn apply(&mut self, op: Op<'_>) {
        let (operation, path) = match op {
            Op::Directory(path) => ("create directory", path),
            Op::File(path) => ("create file", path),
            Op::Write(path, _) => ("write", path),
            Op::SyncFile(path) => ("sync file", path),
            Op::Rename(_, to) => ("rename", to),
            Op::Remove(path) => ("remove", path),
            Op::SyncDir(path) => ("sync directory", path),
        };
        let Ok(relative) = path.strip_prefix(&self.root).map(Path::to_owned) else { return };
        match op {
            Op::Directory(_) | Op::File(_) => {
                let id = self.nodes.len();
                self.nodes.push(if matches!(op, Op::Directory(_)) {
                    Node::Dir { live: Entries::new(), durable: Entries::new() }
                } else {
                    Node::File { durable: Arc::from([]), pending: None }
                });
                assert!(self.live_parent(&relative).insert(relative.file_name().unwrap().into(), id).is_none());
            }
            Op::Write(_, bytes) => {
                let id = self.live_id(&relative);
                let Node::File { pending, .. } = &mut self.nodes[id] else { panic!("write requires a file") };
                assert!(pending.replace(Arc::from(bytes)).is_none(), "folder publication stages each file with one write");
                self.last_write = Some(id);
            }
            Op::SyncFile(_) => {
                let id = self.live_id(&relative);
                let Node::File { durable, pending } = &mut self.nodes[id] else { panic!("file sync requires a file") };
                *durable = pending.take().unwrap();
            }
            Op::Rename(from, _) => {
                let from = from.strip_prefix(&self.root).unwrap().to_owned();
                let id = self.live_parent(&from).remove(from.file_name().unwrap()).unwrap();
                self.live_parent(&relative).insert(relative.file_name().unwrap().into(), id);
            }
            Op::Remove(_) => {
                self.live_parent(&relative).remove(relative.file_name().unwrap()).unwrap();
            }
            Op::SyncDir(_) => {
                let id = self.live_id(&relative);
                let Node::Dir { live, durable } = &mut self.nodes[id] else { panic!("directory sync requires a directory") };
                durable.clone_from(live);
            }
        }
        let lost = self.image(None);
        let torn = self.last_write.and_then(|id| match &self.nodes[id] {
            Node::File { pending: Some(bytes), .. } if bytes.len() > 1 => Some((id, Arc::from(&bytes[..bytes.len() / 2]))),
            _ => None,
        });
        let torn = torn.as_ref().map(|write| self.image(Some(write)));
        self.cuts.push(Cut { operation, path: relative, lost, torn });
    }

    /// Follow durable directory entries. In the alternate image, only the last pending write
    /// can leave a prefix, and only when the file has a durable name.
    fn image(&self, torn: Option<&(Inode, Arc<[u8]>)>) -> Image {
        let mut image = Image::new();
        let mut stack = vec![(PathBuf::new(), 0)];
        while let Some((path, id)) = stack.pop() {
            match &self.nodes[id] {
                Node::Dir { durable, .. } => {
                    stack.extend(durable.iter().map(|(name, &child)| (path.join(name), child)));
                    image.insert(path, None);
                }
                Node::File { durable, .. } => {
                    let bytes = torn.filter(|(target, _)| *target == id).map_or(durable, |(_, prefix)| prefix);
                    image.insert(path, Some(bytes.clone()));
                }
            }
        }
        image
    }
}

/// Probe the model itself: file sync does not publish a name, directory sync does not flush
/// bytes, and a torn write differs from both discarding it and syncing it.
#[test]
fn durability_model_separates_data_sync_directory_sync_and_torn_writes() {
    let root = Path::new("project");
    let leaf = Path::new("leaf");
    let path = root.join(leaf);
    let mut trace = Trace::empty(root);
    trace.apply(Op::File(&path));
    trace.apply(Op::Write(&path, b"abcd"));
    assert!(!trace.image(None).contains_key(leaf));
    trace.apply(Op::SyncDir(root));
    assert_eq!(trace.image(None)[leaf].as_deref(), Some(b"".as_slice()));
    assert_eq!(trace.cuts.last().unwrap().torn.as_ref().unwrap()[leaf].as_deref(), Some(b"ab".as_slice()));
    trace.apply(Op::SyncFile(&path));
    assert_eq!(trace.image(None)[leaf].as_deref(), Some(b"abcd".as_slice()));
    assert!(trace.cuts.last().unwrap().torn.is_none());
    let renamed = Path::new("renamed");
    let destination = root.join(renamed);
    trace.apply(Op::Rename(&path, &destination));
    assert!(!trace.image(None).contains_key(renamed));
    trace.apply(Op::SyncDir(root));
    assert_eq!(trace.image(None)[renamed].as_deref(), Some(b"abcd".as_slice()));
    assert!(!trace.image(None).contains_key(leaf));
    trace.apply(Op::Remove(&destination));
    assert!(trace.image(None).contains_key(renamed));
    trace.apply(Op::SyncDir(root));
    assert!(!trace.image(None).contains_key(renamed));
}

/// Materialize just one power-cut image inside a fresh temp directory, not over the live save.
fn materialize(root: &Path, image: &Image) {
    for (path, entry) in image {
        let target = root.join(path);
        if let Some(bytes) = entry {
            fs::write(target, bytes).unwrap();
        } else {
            fs::create_dir(target).unwrap();
        }
    }
}

/// Cut after every observed mutation and sync in a real folder replacement, with the pending
/// write lost and (where applicable) torn. The ordinary open path must recover one exact state.
#[test]
fn folder_save_opens_a_complete_project_after_every_simulated_power_cut() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("project");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Saved project"})).unwrap();
    session.apply("sheet.create", &json!({"name":"Old sheet","expected_revision":session.revision()})).unwrap();
    let original = session.snapshot().unwrap();
    let old = encode_documents(original.clone()).unwrap();
    let old_sheet = original.sheets().find(|sheet| sheet.name == "Old sheet").unwrap().target.id();
    session.apply("sheet.delete", &json!({"sheet":old_sheet.to_string(),"expected_revision":session.revision()})).unwrap();
    session.apply("project.rename", &json!({"name":"New project"})).unwrap();
    session.apply("sheet.create", &json!({"name":"New sheet","expected_revision":session.revision()})).unwrap();
    let new = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(old.keys().any(|key| !new.contains_key(key)));
    assert!(new.keys().any(|key| !old.contains_key(key)));
    crate::save(&root, None, &old, &mut |_| Ok(())).unwrap();

    let mut trace = Trace::empty(&root);
    trace.seed(&root, 0);
    TRACE.set(Some(trace));
    let saved = crate::save(&root, Some(&old), &new, &mut |_| Ok(()));
    let trace = TRACE.take().unwrap();
    saved.unwrap();
    for op in ["create directory", "create file", "write", "sync file", "rename", "remove", "sync directory"] {
        assert!(trace.cuts.iter().any(|cut| cut.operation == op), "save did not exercise {op}");
    }

    let journal = Path::new(".pcbcraft-save");
    let mut committed = false;
    let mut tested_torn = false;
    for (index, cut) in trace.cuts.iter().enumerate() {
        committed |= cut.lost.contains_key(journal);
        let expected = if committed { &new } else { &old };
        let mut images = vec![("lost", &cut.lost)];
        if let Some(torn) = &cut.torn {
            tested_torn = true;
            images.push(("torn", torn));
        }
        for (variant, image) in images {
            let crash = tempfile::tempdir().unwrap();
            let folder = crash.path().join("project");
            materialize(&folder, image);
            let label = || format!("cut {index} after {} {:?} ({variant})", cut.operation, cut.path);
            let opened = crate::open(&folder).unwrap_or_else(|err| panic!("{}: {err}", label()));
            assert_eq!(&encode_documents(opened).unwrap(), expected, "{}", label());
        }
    }
    assert!(committed && tested_torn);
    assert!(!trace.cuts.last().unwrap().lost.contains_key(journal), "completed journal is still durable");
}
