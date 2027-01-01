//! Immutable native revision publication through verified directory handles.
use crate::bound::Directory;
#[cfg(test)]
mod tests;
use pcbcraft_engine::{
    authoring::publishing::Publication,
    library::sources::{Documents, Kind, MAX_FILE_BYTES, NativeSource},
};
use std::{collections::BTreeMap, fs::File, io::Write, path::Path};

/// Disk publication is distinct from subsequent catalog refresh. Once a final record is visible,
/// a sync failure is reported as uncertain and callers must refresh rather than publish again.
#[derive(Debug)]
pub enum Failure {
    /// No final revision was exposed; the draft may be prepared again after fixing the error.
    BeforeWrite(String),
    /// A complete revision is visible but durability is uncertain; verify that same revision.
    Published(String),
}
impl std::fmt::Display for Failure {
    /// Preserve whether a record may already exist when explaining retry behavior to a host.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BeforeWrite(error) => f.write_str(error),
            Self::Published(error) => {
                write!(f, "Revision is published but durable confirmation failed: {error}. Refresh the library before retrying.")
            }
        }
    }
}

/// A process lock keeps simultaneous cooperating publishers from allocating different snapshots
/// of the same next revision. Crash/shutdown releases the OS lock; its empty file is reusable.
pub(super) struct Lock(pub(super) File);
impl Drop for Lock {
    /// Explicitly release the advisory lock on every staging and publication failure path.
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Read an exact bounded manifest through the same no-follow directory binding used for writes.
pub fn read_manifest(root: &Path) -> Result<String, String> {
    let directory = Directory::open(root).map_err(|e| e.to_string())?;
    let bytes = directory.read("library.json", MAX_FILE_BYTES).map_err(|e| e.to_string())?.ok_or("Missing library manifest.")?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

/// Recover durable confirmation of an already visible exact revision, and of its asset, without
/// writing another.
pub fn confirm(root: &Path, prepared: &impl Publication) -> Result<(), String> {
    let directory = Directory::open(root).map_err(|e| e.to_string())?;
    if read_manifest(root)? != prepared.manifest() {
        return Err("Destination manifest changed after publication.".into());
    }
    let asset = prepared.asset().into_iter();
    for (path, bytes) in asset.chain(prepared.documents().iter().map(|(path, text)| (path.as_str(), text.as_bytes()))) {
        let (target, name) = parent(&directory, path, false)?.ok_or("Published record directory is missing.")?;
        target
            .confirm_file(name, bytes)
            .map_err(|error| format!("Published revision could not be confirmed: {error}; inspect the destination before retrying."))?;
        target.sync().map_err(|e| e.to_string())?;
    }
    directory.sync().map_err(|e| e.to_string())
}

/// Open the directory holding `path`'s leaf, walking each component without following links.
/// `None` when a component is missing and `create` is false.
fn parent<'a>(directory: &Directory, path: &'a str, create: bool) -> Result<Option<(Directory, &'a str)>, String> {
    let (directories, name) = path.rsplit_once('/').ok_or("Invalid prepared document path.")?;
    let mut target = directory.clone();
    for component in directories.split('/') {
        match target.child(component, create).map_err(|e| e.to_string())? {
            Some(child) => target = child,
            None => return Ok(None),
        }
    }
    Ok(Some((target, name)))
}

/// Resume the same captured revision after an uncertain worker outcome. An absent final record
/// can be published under its original name; an existing record must match exactly and is never replaced.
/// [`Failure::BeforeWrite`] means the record is known to be absent and stays unwritten; when
/// whether it is there can't be read, such as a library folder that can't be opened, the
/// failure is [`Failure::Published`].
pub fn recover(root: &Path, prepared: &impl Publication) -> Result<(), Failure> {
    let directory = Directory::open(root).map_err(|e| Failure::Published(e.to_string()))?;
    let (path, _) = prepared.documents().iter().next().ok_or_else(|| Failure::BeforeWrite("Missing prepared record.".into()))?;
    let (parent, name) = path.split_once('/').ok_or_else(|| Failure::BeforeWrite("Invalid prepared path.".into()))?;
    let present = directory
        .child(parent, false)
        .map_err(|e| Failure::Published(e.to_string()))?
        .map(|target| target.read(name, MAX_FILE_BYTES))
        .transpose()
        .map_err(|e| Failure::Published(e.to_string()))?
        .flatten()
        .is_some();
    if present { confirm(root, prepared).map_err(Failure::Published) } else { publish(root, prepared) }
}

/// Validate the destination again, then stage, sync and expose exactly one complete native record,
/// after its optional asset. Existing revisions, assets and unrelated files are never replaced,
/// including raced-in destinations; a failure after the asset leaves the record unpublished.
/// A caller with many records for one library publishes them through one [`Batch`].
pub fn publish(root: &Path, prepared: &impl Publication) -> Result<(), Failure> {
    Batch::open(root, prepared.manifest()).map_err(Failure::BeforeWrite)?.publish(prepared)
}

/// Publishes any number of records into one library, holding its publication lock and its
/// documents as read once. Other cooperating publishers are refused until it is dropped. Each
/// record is checked against those documents and the ones published before it. What another
/// program writes into the folder meanwhile isn't read, but never replaced either.
pub struct Batch {
    root: std::path::PathBuf,
    directory: Directory,
    /// The expected manifest, which the one on disk must still match before every write.
    manifest: String,
    library: String,
    documents: Documents,
    /// The highest revision of each item in `documents`.
    latest: BTreeMap<(Kind, String), u32>,
    _lock: Lock,
}

impl Batch {
    /// Lock the writable library at `root` and read it. Refuses a library whose manifest isn't
    /// `manifest`, that has diagnostics, or that another publisher is using. Call from a worker.
    pub fn open(root: &Path, manifest: &str) -> Result<Self, String> {
        if !super::writable(root) {
            return Err("Choose a writable native library folder.".into());
        }
        let directory = Directory::open(root).map_err(|e| e.to_string())?;
        let lock = directory.lock_file(".library-publish.pcbcraft-lock").map_err(|e| e.to_string())?;
        crate::try_lock(&lock).map_err(|e| format!("Another publisher is using this library: {e}"))?;
        let lock = Lock(lock);
        check_manifest(&directory, manifest)?;
        let (documents, problems) = super::read_documents(root)?;
        let disk = NativeSource::load(&documents)?;
        if !disk.problems().is_empty() || !problems.is_empty() {
            return Err(DIAGNOSTICS.into());
        }
        let mut latest = BTreeMap::new();
        for item in disk.items() {
            let revision = latest.entry((item.key.kind, item.key.id.clone())).or_insert(0);
            *revision = item.key.revision.max(*revision);
        }
        let library = disk.library().to_owned();
        Ok(Self { root: root.to_path_buf(), directory, manifest: manifest.to_owned(), library, documents, latest, _lock: lock })
    }

    /// The number of documents in the locked library and their bytes, with the records published
    /// so far. A caller whose records belong together checks them against this before the first.
    pub fn size(&self) -> (usize, usize) {
        (self.documents.len(), self.documents.values().map(String::len).sum())
    }

    /// Publish one record as [`publish`] does. After [`Failure::BeforeWrite`] the batch can go
    /// on with another record; after [`Failure::Published`] drop it and verify that record.
    pub fn publish(&mut self, prepared: &impl Publication) -> Result<(), Failure> {
        let before = |e: String| Failure::BeforeWrite(e);
        if prepared.manifest() != self.manifest {
            return Err(before(CHANGED.into()));
        }
        check_manifest(&self.directory, &self.manifest).map_err(before)?;
        let reference = prepared.reference();
        if self.library != reference.library {
            return Err(before(DIAGNOSTICS.into()));
        }
        let item = (prepared.kind(), reference.id);
        if self.latest.get(&item).is_some_and(|latest| *latest > prepared.latest()) {
            return Err(before("A later revision appeared on disk; refresh and review the publication warning before retrying.".into()));
        }
        let (path, text) = prepared.documents().iter().next().ok_or_else(|| before("No prepared document.".into()))?;
        if self.documents.contains_key(path) {
            return Err(before("Revision destination already exists; refresh before retrying.".into()));
        }
        self.documents.extend(prepared.documents().clone());
        let written = pcbcraft_engine::library::sources::check_documents(&self.documents)
            .map_err(before)
            .and_then(|()| write_record(&self.root, &self.directory, prepared, path, text));
        match &written {
            // Not in the library, so it mustn't count against the next record.
            Err(Failure::BeforeWrite(_)) => self.documents.retain(|path, _| !prepared.documents().contains_key(path)),
            _ => {
                self.latest.insert(item, reference.revision);
            }
        }
        written
    }
}

const DIAGNOSTICS: &str = "Resolve the destination library's diagnostics before publishing.";
const CHANGED: &str = "Destination library changed; refresh before publishing.";

/// Refuse a library whose manifest on disk isn't exactly `expected`.
fn check_manifest(directory: &Directory, expected: &str) -> Result<(), String> {
    let manifest = directory.read("library.json", MAX_FILE_BYTES).map_err(|e| e.to_string())?.ok_or("Destination manifest disappeared.")?;
    if manifest != expected.as_bytes() {
        return Err(CHANGED.into());
    }
    Ok(())
}

/// Write a checked record's optional asset and then its document at `path`, durably.
fn write_record(root: &Path, directory: &Directory, prepared: &impl Publication, path: &str, text: &str) -> Result<(), Failure> {
    let before = |e: String| Failure::BeforeWrite(e);
    if let Some((asset, bytes)) = prepared.asset() {
        write_asset(directory, asset, bytes).map_err(before)?;
    }
    let (target, name) = parent(directory, path, true).map_err(before)?.ok_or_else(|| before("Missing item directory.".into()))?;
    let cleanup = write_new(directory, &target, name, text.as_bytes()).map_err(before)?;
    target.sync().and_then(|_| directory.sync()).map_err(|e| Failure::Published(e.to_string()))?;
    if let Err(error) = cleanup {
        // The complete final file and directory are durable, so report this separately from save failure.
        log_cleanup(root, error);
    }
    Ok(())
}

/// Write the immutable asset under `models/assets/` before its record. An existing file is
/// accepted only when its bytes are identical, and is never replaced. A written asset without
/// a record is harmless: loading skips the directory and a later import of the same bytes
/// reuses it.
fn write_asset(directory: &Directory, path: &str, bytes: &[u8]) -> Result<(), String> {
    if !path.strip_prefix("models/assets/").is_some_and(|name| !name.contains('/')) {
        return Err("Invalid prepared asset path.".into());
    }
    let (target, name) = parent(directory, path, true)?.ok_or("Missing asset directory.")?;
    if target.open_file(name).map_err(|e| e.to_string())?.is_some() {
        target.confirm_file(name, bytes).map_err(|error| {
            format!("A different file already exists at {path} and was left unchanged ({error}); inspect the library folder before importing again.")
        })?;
        // An earlier attempt may have linked it and then failed its directory sync.
        return target.sync().and_then(|_| directory.sync()).map_err(|e| format!("Could not confirm the model file: {e}"));
    }
    let cleanup = write_new(directory, &target, name, bytes)?;
    target.sync().and_then(|_| directory.sync()).map_err(|e| format!("Could not confirm the model file: {e}"))?;
    if let Err(error) = cleanup {
        eprintln!("Wrote model asset {path}, but could not remove its staging link: {error}");
    }
    Ok(())
}

/// Stage `bytes` in a root `.pending` file, sync it, and link it as `name` in `target` without
/// replacing anything. A failure removes the stage and exposes nothing. On success the result
/// is the stage cleanup, which the caller reports separately because the final file is complete.
fn write_new(directory: &Directory, target: &Directory, name: &str, bytes: &[u8]) -> Result<std::io::Result<()>, String> {
    // Root staging files are outside native item directories. A crash leaves inspectable bytes
    // without making the source invalid or preventing a retry from choosing another stage.
    let mut stage = None;
    for slot in 0..64 {
        let name = format!(".pcbcraft-{name}-{slot}.pending");
        match directory.create(&name) {
            Ok(file) => {
                stage = Some((name, file));
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    let (staged, mut file) = stage.ok_or("Too many interrupted publication stages; inspect the library folder.")?;
    let write = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if let Err(error) = write {
        let cleanup = directory.remove_file(&staged);
        return Err(format!("Could not stage revision: {error}; cleanup: {cleanup:?}"));
    }
    if let Err(error) = directory.publish_new(&staged, target, name) {
        let cleanup = directory.remove_file(&staged);
        return Err(format!("Could not publish unused revision: {error}; cleanup: {cleanup:?}"));
    }
    Ok(directory.remove_file(&staged))
}

/// Creation uses the same validated manifest and bounded installation as imported libraries.
/// `root` is a new folder this call creates, or an existing empty folder the person chose, which
/// becomes the library itself without an extra subfolder (#728). A folder that already holds
/// anything, a file or a link is refused and nothing is written.
pub fn create(root: &Path, manifest: &str) -> Result<NativeSource, String> {
    pcbcraft_engine::authoring::publishing::destination(manifest)?;
    let bundle = serde_json::json!({"format":"pcbcraft-library-bundle/1","documents":{"library.json":manifest}});
    super::install(&serde_json::to_vec(&bundle).map_err(|e| e.to_string())?, root, super::Destination::NewOrEmptyFolder)
}

/// A leftover staging hard link does not invalidate a confirmed immutable final record.
fn log_cleanup(root: &Path, error: std::io::Error) {
    eprintln!("Published library revision in {}, but could not remove staging link: {error}", root.display());
}
