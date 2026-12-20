//! Bounded native I/O for exact where-used across an explicit, request-local selection.

use crate::{
    bound::{Directory, file_filesystem_identity},
    folder,
};
use pcbcraft_engine::{
    CommandError, Project,
    library::sources::{
        Key,
        where_used::{Instance, MAX_PATH_BYTES, MAX_PROJECT_PATHS, instances, key_from_params, validate_key},
    },
    persistence::{ENTRY_POINT, Encoding, decode_documents, decode_packed, read_bytes},
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Seek},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, TryLockError},
};

/// The maximum total returned instances; a larger result is refused, never silently truncated.
pub const MAX_INSTANCES: usize = 4096;

/// The desktop workspace retains at most this many registered project paths.
pub const MAX_REGISTERED_PROJECTS: usize = 12;

static SEARCH: Mutex<()> = Mutex::new(());

/// A validated exact item address and the complete caller-selected path list, in caller order.
#[derive(Debug)]
pub struct Query {
    key: Key,
    paths: Vec<String>,
    registered: bool,
}

/// The saved-project result, independent of any editor session or loaded catalog.
#[derive(Debug, Serialize)]
pub struct Report {
    pub item: Key,
    pub inputs: Vec<Input>,
    pub instance_count: usize,
}

/// Always preserve the input spelling and order, including unreadable and duplicate inputs.
#[derive(Debug, Serialize)]
pub struct Input {
    pub path: String,
    #[serde(flatten)]
    pub outcome: Outcome,
}

/// Only successfully decoded projects contribute counts. A duplicate names the first searched
/// input's zero-based index (not an inferred project UUID alias).
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Searched { project: String, name: String, instance_count: usize, instances: Vec<Instance> },
    Unreadable { reason: String },
    Duplicate { searched_input: usize },
}

impl Query {
    /// Validate the entire MCP command before touching the filesystem.
    pub fn from_params(params: &Value) -> Result<Self, CommandError> {
        let key = key_from_params(params)?;
        let paths = params["project_paths"].as_array().ok_or_else(|| CommandError::InvalidParams("Missing project_paths".into()))?;
        Self::new(key, paths.iter().filter_map(Value::as_str).map(str::to_owned).collect())
    }

    /// Validate typed GUI input with the same bounds and path rules as MCP. An invalid list is an
    /// all-or-nothing refusal; a well-formed but unreadable project has its own result entry.
    pub fn new(key: Key, paths: Vec<String>) -> Result<Self, CommandError> {
        validate_key(&key)?;
        if !(1..=MAX_PROJECT_PATHS).contains(&paths.len()) {
            return Err(CommandError::InvalidParams(format!("Select 1 to {MAX_PROJECT_PATHS} saved project paths")));
        }
        for path in &paths {
            validate_path(path).map_err(CommandError::InvalidParams)?;
        }
        Ok(Self { key, paths, registered: false })
    }

    /// Count uses across a snapshot of desktop registrations. Unlike explicit requests, an
    /// unsupported history path is reported individually and cannot hide valid neighbours.
    /// Searched rows carry counts only (empty `instances`), independent of the detail limit.
    pub fn registered(key: Key, paths: Vec<String>) -> Result<Self, CommandError> {
        validate_key(&key)?;
        if paths.len() > MAX_REGISTERED_PROJECTS {
            return Err(CommandError::InvalidParams("Too many registered projects".into()));
        }
        Ok(Self { key, paths, registered: true })
    }

    /// Search serially, dropping each decoded snapshot before opening the next. Only one scan per
    /// process is admitted, without waiting. Cancel between inputs; an OS read already in flight
    /// may finish, but cancellation prevents producing a result or opening the next input.
    pub fn search(self, cancelled: impl Fn() -> bool) -> Result<Report, CommandError> {
        self.search_in(&SEARCH, cancelled, |parent| fs::canonicalize(parent))
    }

    /// Keep production admission nonblocking; functional tests can use their own slot and
    /// simulate path resolution without contacting any network volume.
    fn search_in(
        self,
        slot: &Mutex<()>,
        cancelled: impl Fn() -> bool,
        resolve_parent: impl Fn(&Path) -> io::Result<PathBuf>,
    ) -> Result<Report, CommandError> {
        let _slot = match slot.try_lock() {
            Ok(slot) => slot,
            Err(TryLockError::WouldBlock) => return Err(CommandError::Unavailable("A saved-project where-used search is already running".into())),
            Err(TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("The saved-project search worker failed".into())),
        };
        let mut seen = BTreeMap::new();
        let mut inputs = Vec::with_capacity(self.paths.len());
        let mut instance_count = 0;
        for path in self.paths {
            check_cancelled(&cancelled)?;
            let bound = validate_path(&path).and_then(|()| target(Path::new(&path), self.registered, &resolve_parent));
            let outcome = match bound.and_then(|target| target.identity().map(|identity| (target, identity))) {
                Ok((target, identity)) => {
                    if let Some(&searched_input) = seen.get(&identity) {
                        Outcome::Duplicate { searched_input }
                    } else {
                        match target.read() {
                            Ok(project) => {
                                let instances = instances(&project, &self.key);
                                instance_count += instances.len();
                                if !self.registered && instance_count > MAX_INSTANCES {
                                    return Err(CommandError::CapExceeded(format!("More than {MAX_INSTANCES} uses; select fewer projects")));
                                }
                                seen.insert(identity, inputs.len());
                                Outcome::Searched {
                                    project: project.id().to_string(),
                                    name: project.name().into(),
                                    instance_count: instances.len(),
                                    instances: if self.registered { Vec::new() } else { instances },
                                }
                            }
                            Err(reason) => unreadable(&reason),
                        }
                    }
                }
                Err(reason) => unreadable(&reason),
            };
            inputs.push(Input { path, outcome });
        }
        check_cancelled(&cancelled)?;
        Ok(Report { item: self.key, inputs, instance_count })
    }
}

/// Apply the native path policy before resolution, including for restored desktop settings.
fn validate_path(path: &str) -> Result<(), String> {
    if path.len() <= MAX_PATH_BYTES && !path.chars().any(char::is_control) && network_path(Path::new(path)) {
        return Err(NETWORK_REFUSAL.into());
    }
    if path.len() > MAX_PATH_BYTES || path.chars().any(char::is_control) || !absolute_project_path(Path::new(path)) {
        return Err(format!(
            "Project paths must be absolute filesystem paths without parent traversal or control characters, at most {MAX_PATH_BYTES} UTF-8 bytes each"
        ));
    }
    Ok(())
}

/// A disconnected consumer gets no partial report.
fn check_cancelled(cancelled: &impl Fn() -> bool) -> Result<(), CommandError> {
    if cancelled() { Err(CommandError::Unavailable("Saved-project where-used was canceled".into())) } else { Ok(()) }
}

/// Bound and flatten per-input diagnostics; project data is never included as a raw error dump.
fn unreadable(reason: &str) -> Outcome {
    Outcome::Unreadable { reason: reason.chars().take(240).map(|c| if c.is_control() { ' ' } else { c }).collect() }
}

/// Reject direct Windows UNC input before I/O; also reject UNC parents discovered by resolution.
/// Resolution of a drive-letter path can itself perform I/O before the second check.
const NETWORK_REFUSAL: &str =
    "Network project paths (\\\\server\\share or a mapped network drive) are not searched; select or copy the project to a local disk";

/// Windows UNC and verbatim UNC paths name a network share. Other hosts have no such prefix;
/// their mounted network file systems are ordinary local paths to this reader.
fn network_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Reject relative paths, traversal, and Windows device/alternate-stream namespaces before I/O.
fn absolute_project_path(path: &Path) -> bool {
    path.is_absolute() && path.file_name().is_some() && !path.components().any(|part| part == Component::ParentDir) && windows_drive_path(path)
}

/// On Windows, accept only drive-letter paths whose components name no device or alternate stream.
#[cfg(windows)]
fn windows_drive_path(path: &Path) -> bool {
    use std::path::Prefix;
    matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && !path.components().any(|part| {
            matches!(part, Component::Normal(name) if name.to_str().is_none_or(|name| {
                name.contains(':') || folder::windows_device_name(name).is_some()
            }))
        })
}

/// Other platforms have no drive prefixes or device namespaces to reject.
#[cfg(not(windows))]
fn windows_drive_path(_path: &Path) -> bool {
    true
}

/// Hold the object identified for deduplication until its saved data has been read. Folder and
/// archive keys are disjoint; copies that share a project UUID still count separately.
#[derive(Debug)]
enum Target {
    Folder { root: Directory, parent: Directory, path: PathBuf },
    Archive(File),
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Identity {
    Folder((u64, u64)),
    Archive((u64, u64)),
}

/// Only a chosen directory, its split entry, or a chosen native archive is eligible.
/// Canonicalize the explicitly named ancestor, not a linked project leaf or a document inside it.
fn target(input: &Path, registered: bool, resolve_parent: impl FnOnce(&Path) -> io::Result<PathBuf>) -> Result<Target, String> {
    let fail = |error: io::Error| error.to_string();
    let name = input.file_name().and_then(|name| name.to_str()).ok_or("No selected project filename")?;
    let parent = resolve_parent(input.parent().ok_or("No selected project parent")?).map_err(fail)?;
    if network_path(&parent) {
        return Err(NETWORK_REFUSAL.into());
    }
    let path = parent.join(name);
    if !absolute_project_path(&path) {
        return Err("The selected project does not resolve to a supported local path".into());
    }
    let metadata = match fs::symlink_metadata(&path) {
        // Recent history can outlive a migration. Never substitute a sibling for an explicit selection.
        Err(error) if registered && name == "project.pc" && error.kind() == io::ErrorKind::NotFound => {
            return bind_entry(parent, ENTRY_POINT, None);
        }
        result => result.map_err(fail)?,
    };
    if metadata.is_dir() {
        return bind_folder(path);
    }
    if !metadata.is_file() {
        return Err("Not a regular project file or folder".into());
    }
    if !registered {
        if name == ENTRY_POINT {
            return bind_entry(parent, name, None);
        }
        let extension = path.extension().and_then(|ext| ext.to_str());
        if !extension.is_some_and(|ext| ext.eq_ignore_ascii_case("pc") || ext.eq_ignore_ascii_case("zip")) {
            return Err("Select a project folder, project.json, or a .pc/.zip archive".into());
        }
    }
    // Desktop Open registers archives by encoding, even under a split entry's filename.
    let directory = Directory::open(&parent).map_err(fail)?;
    let mut file = directory.open_file(name).map_err(fail)?.ok_or("Selected project file is missing")?;
    let mut header = [0; 4];
    file.read_exact(&mut header).map_err(fail)?;
    if Encoding::detect(&header) == Encoding::Json {
        if name == ENTRY_POINT || name == "project.pc" {
            return bind_entry(parent, name, Some(&directory));
        }
        return Err("Not a packed project or a split project entry".into());
    }
    file.rewind().map_err(fail)?;
    Ok(Target::Archive(file))
}

/// Validate the chosen entry even on duplicate paths. If we inspected a header, require that
/// the folder bound through its sibling lock's parent is the same directory we inspected.
fn bind_entry(path: PathBuf, name: &str, inspected: Option<&Directory>) -> Result<Target, String> {
    let target = bind_folder(path)?;
    if let Target::Folder { root, .. } = &target {
        if let Some(directory) = inspected
            && directory.filesystem_identity().map_err(|e| e.to_string())? != root.filesystem_identity().map_err(|e| e.to_string())?
        {
            return Err("Project folder changed while selecting its entry".into());
        }
        if folder::selected_entry(root)? != name {
            return Err("Selected project entry is missing".into());
        }
    }
    Ok(target)
}

/// Open the folder once through its parent and keep both handles, so later identity checks and
/// reads use the object found here rather than resolving the path again.
fn bind_folder(path: PathBuf) -> Result<Target, String> {
    let fail = |error: io::Error| error.to_string();
    let name = path.file_name().and_then(|name| name.to_str()).ok_or("Invalid project folder name")?;
    let parent = Directory::open(path.parent().ok_or("Missing project parent")?).map_err(fail)?;
    let root = parent.child(name, false).map_err(fail)?.ok_or("Selected project folder is missing")?;
    Ok(Target::Folder { root, parent, path })
}

impl Target {
    /// Identify the retained binding, not the request spelling or a second path resolution.
    fn identity(&self) -> Result<Identity, String> {
        match self {
            Self::Folder { root, .. } => root.filesystem_identity().map(Identity::Folder),
            Self::Archive(file) => file_filesystem_identity(file).map(Identity::Archive),
        }
        .map_err(|error| error.to_string())
    }

    /// Decode only the captured object, without editing-session upgrades, registration,
    /// journal replay, writes, or external library fetches.
    fn read(self) -> Result<Arc<Project>, String> {
        match self {
            Self::Folder { root, parent, path } => decode_documents(&folder::selected_documents(&root, &parent, &path)?),
            Self::Archive(file) => decode_packed(&read_bytes(file).map_err(|error| error.to_string())?).map(|packed| packed.project),
        }
    }
}

#[cfg(test)]
mod tests;
