//! Earlier versions of a project from the Git repository it is stored in.
//!
//! This only reads: it runs the installed `git` with commands that change no branch, index or
//! file, need no network, and start no program that the repository's settings name.

use pcbcraft_engine::{
    Project,
    persistence::{ENTRY_POINT, Encoding, MAX_DOCUMENTS, MAX_STORED_BYTES, document_limit, is_document_path},
};
use serde::Serialize;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
};

/// The most versions one listing returns.
pub const MAX_VERSIONS: usize = 1000;
/// The entry file of project folders saved before [`ENTRY_POINT`] replaced it.
const LEGACY_ENTRY_POINT: &str = "project.pc";
/// Environment variables that point Git at another repository or change what a path argument
/// means. Every command here runs without them, and tests that write repositories must too.
pub const REDIRECTING_ENVIRONMENT: [&str; 11] = [
    "GIT_DIR",
    "GIT_COMMON_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_LITERAL_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];
/// Bytes of the version list that are read; far more than [`MAX_VERSIONS`] ordinary commits need.
const MAX_LIST_BYTES: u64 = 16 * 1024 * 1024;
/// Bytes of the file list of one version. The project folder can hold other files too.
const MAX_TREE_BYTES: u64 = 64 * 1024 * 1024;

/// One commit that changed the project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Version {
    /// The full commit ID, which [`History::read`] takes.
    pub commit: String,
    /// When the change was made, such as `2026-01-31T12:00:00+01:00`.
    pub date: String,
    pub author: String,
    /// The first line of the commit message.
    pub message: String,
    pub tags: Vec<String>,
}

/// The commits of the checked-out branch that changed one saved project, newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Versions {
    pub versions: Vec<Version>,
    /// Whether older versions were left out.
    pub truncated: bool,
}

/// What the repository stores for a project.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Stored {
    /// The documents below the folder.
    Folder,
    /// One archive with this file name.
    Archive(String),
}

/// A saved project whose folder is in a Git repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History {
    /// The project folder, or the folder that holds the archive. `git` runs here, so every path
    /// is relative to it.
    folder: PathBuf,
    stored: Stored,
}

impl History {
    /// Find the repository of a saved project: its folder, entry file or archive. The old entry
    /// file still names its folder after a save replaced it. Fails with the reason when Git is
    /// not installed or the project is not in a repository.
    pub fn open(project: &Path) -> Result<Self, String> {
        let migrated = project.with_file_name(ENTRY_POINT);
        let replaced = project.file_name().is_some_and(|name| name == LEGACY_ENTRY_POINT)
            && matches!(fs::symlink_metadata(project), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
            && migrated.is_file();
        let project = if replaced { &migrated } else { project };
        let metadata = fs::metadata(project).map_err(|error| format!("Could not read {}: {error}", project.display()))?;
        let history = if metadata.is_dir() {
            Self { folder: project.to_path_buf(), stored: Stored::Folder }
        } else {
            let folder = project.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf();
            let name = project.file_name().and_then(|name| name.to_str()).ok_or("The project's file name is not valid Unicode.")?;
            let mut head = Vec::new();
            let file = fs::File::open(project).map_err(|error| error.to_string())?;
            file.take(4).read_to_end(&mut head).map_err(|error| error.to_string())?;
            let stored = if Encoding::detect(&head) == Encoding::Json { Stored::Folder } else { Stored::Archive(name.to_owned()) };
            Self { folder, stored }
        };
        let inside = history
            .read_command(&["rev-parse", "--is-inside-work-tree"], 64)
            .map_err(|error| if error.contains("not a git repository") { "This project is not in a Git repository.".into() } else { error })?;
        if inside.trim_ascii() != b"true" {
            return Err("This project is not in the files of a Git repository.".into());
        }
        Ok(history)
    }

    /// List at most `limit` commits that changed the project, newest first. A project that was
    /// never committed has none.
    pub fn versions(&self, limit: usize) -> Result<Versions, String> {
        let limit = limit.clamp(1, MAX_VERSIONS);
        if self.read_command(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], 256).is_err() {
            return Ok(Versions { versions: Vec::new(), truncated: false });
        }
        let count = format!("--max-count={}", limit + 1);
        let mut arguments =
            vec!["log", "-z", "--format=%H%x00%aI%x00%an%x00%D%x00%s", "--decorate=full", "--decorate-refs=refs/tags/*", &count, "HEAD", "--"];
        let archive;
        match &self.stored {
            Stored::Archive(name) => {
                archive = format!(":(literal){name}");
                arguments.push(&archive);
            }
            // The documents of a project, wherever its layout keeps the boards. Other files in
            // the folder, such as exports, do not make a version.
            Stored::Folder => arguments.extend([
                ENTRY_POINT,
                LEGACY_ENTRY_POINT,
                "simulation.json",
                "sheets",
                "library",
                "assets",
                "variants",
                ":(glob)**/board.json",
                ":(glob)**/instances.json",
            ]),
        }
        let output = self.read_command(&arguments, MAX_LIST_BYTES)?;
        let mut versions = parse_log(&output)?;
        let truncated = versions.len() > limit;
        versions.truncate(limit);
        Ok(Versions { versions, truncated })
    }

    /// Read the project as it was in one commit. Files of the project that are not committed,
    /// and the files on disk, play no part.
    pub fn read(&self, commit: &str) -> Result<Arc<Project>, String> {
        if !matches!(commit.len(), 40 | 64) || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Name the version by its full commit ID.".into());
        }
        let missing = || "The project is not in this version.".to_owned();
        let listed = self.read_command(&["ls-tree", "-r", "-z", commit, "--", "."], MAX_TREE_BYTES)?;
        let wanted = |path: &str| match &self.stored {
            Stored::Folder => is_document_path(path) || path == LEGACY_ENTRY_POINT,
            Stored::Archive(name) => path == name,
        };
        let files: Vec<_> = parse_tree(&listed)?.into_iter().filter(|(path, _)| wanted(path)).collect();
        let has_entry = || files.iter().any(|(path, _)| path == ENTRY_POINT || path == LEGACY_ENTRY_POINT);
        if files.is_empty() || (self.stored == Stored::Folder && !has_entry()) {
            return Err(missing());
        }
        if files.len() > MAX_DOCUMENTS {
            return Err("This version has too many project files.".into());
        }
        // The ordinary reader then applies every check that opening the project applies.
        let copy = tempfile::tempdir().map_err(|error| format!("Could not prepare the version: {error}"))?;
        self.write_files(&files, copy.path())?;
        let path = match &self.stored {
            Stored::Folder => copy.path().to_path_buf(),
            Stored::Archive(_) => copy.path().join(ARCHIVE_COPY),
        };
        crate::preview(&path).map_err(|error| format!("Could not open this version: {error}"))
    }

    /// Write the contents of committed files below `target`, within the limits of a project.
    fn write_files(&self, files: &[(String, String)], target: &Path) -> Result<(), String> {
        let (mut child, errors) = start(self.command(&["cat-file", "--batch"]).stdin(Stdio::piped()))?;
        let (Some(mut input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err("Could not read from Git.".into());
        };
        let names: String = files.iter().map(|(_, object)| format!("{object}\n")).collect();
        let result = std::thread::scope(|scope| {
            // Git answers while it is still being asked, so one side has to wait on its own thread.
            let asking = scope.spawn(move || input.write_all(names.as_bytes()));
            let result = self.copy_files(files, BufReader::new(output), target);
            if result.is_err() {
                let _ = child.kill();
            }
            match (result, asking.join()) {
                (Ok(()), Ok(Err(error))) => Err(format!("Could not read from Git: {error}")),
                (result, _) => result,
            }
        });
        let ended = finish(child, errors);
        result.and(ended)
    }

    /// Copy the answers of `git cat-file --batch`, which come in the order of `files`.
    fn copy_files(&self, files: &[(String, String)], mut output: impl BufRead, target: &Path) -> Result<(), String> {
        let read_error = |error: std::io::Error| format!("Could not read from Git: {error}");
        let mut left = MAX_STORED_BYTES;
        for (path, object) in files {
            let mut header = String::new();
            output.by_ref().take(256).read_line(&mut header).map_err(read_error)?;
            let size = header.trim_end().strip_prefix(&format!("{object} blob ")).and_then(|size| size.parse::<usize>().ok());
            let size = size.ok_or_else(|| format!("{path} is missing from the repository."))?;
            let limit = if self.stored == Stored::Folder { document_limit(path) } else { MAX_STORED_BYTES };
            if size > limit || size > left {
                return Err(format!("{path} is larger than a project file can be."));
            }
            left -= size;
            let file = match &self.stored {
                Stored::Folder => target.join(path),
                Stored::Archive(_) => target.join(ARCHIVE_COPY),
            };
            let write_error = |error: std::io::Error| format!("Could not prepare the version: {error}");
            if let Some(folder) = file.parent() {
                fs::create_dir_all(folder).map_err(write_error)?;
            }
            let mut file = fs::File::create_new(file).map_err(write_error)?;
            let copied = std::io::copy(&mut output.by_ref().take(size as u64), &mut file).map_err(write_error)?;
            let mut end = [0];
            output.read_exact(&mut end).map_err(read_error)?;
            if copied != size as u64 || end != *b"\n" {
                return Err(format!("{path} could not be read from the repository."));
            }
        }
        Ok(())
    }

    /// A `git` command in the project's folder that neither writes to the repository nor runs the
    /// programs its settings can name, and ignores a repository chosen by the environment.
    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new("git");
        command
            .current_dir(&self.folder)
            .args(["--no-pager", "-c", "core.fsmonitor=false", "-c", "log.showSignature=false"])
            .args(arguments)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            // An older Git that does not know the setting above has no protocol to fetch with.
            .env("GIT_ALLOW_PROTOCOL", "none")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        for name in REDIRECTING_ENVIRONMENT {
            command.env_remove(name);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
    }

    /// The output of one command, which may not exceed `limit` bytes.
    fn read_command(&self, arguments: &[&str], limit: u64) -> Result<Vec<u8>, String> {
        let (mut child, errors) = start(&mut self.command(arguments))?;
        let mut output = Vec::new();
        let read = child.stdout.take().map(|stdout| stdout.take(limit + 1).read_to_end(&mut output));
        if output.len() as u64 > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err("The repository's answer is too long.".into());
        }
        if let Some(Err(error)) = read {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Could not read from Git: {error}"));
        }
        finish(child, errors)?;
        Ok(output)
    }
}

/// The name of an archive's copy while it is read.
const ARCHIVE_COPY: &str = "version.pc";

/// Start Git with a file for its error messages, so they never fill a pipe nobody reads.
fn start(command: &mut Command) -> Result<(Child, fs::File), String> {
    let prepare = |error: std::io::Error| format!("Could not start Git: {error}");
    let errors = tempfile::tempfile().map_err(prepare)?;
    let child = command.stderr(errors.try_clone().map_err(prepare)?).spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound { "Git is not installed, or is not on the search path.".into() } else { prepare(error) }
    })?;
    Ok((child, errors))
}

/// Wait for Git and turn a failure into its own first line of explanation.
fn finish(mut child: Child, mut errors: fs::File) -> Result<(), String> {
    let status = child.wait().map_err(|error| format!("Could not wait for Git: {error}"))?;
    if status.success() {
        return Ok(());
    }
    let mut message = Vec::new();
    let _ = errors.rewind().and_then(|()| errors.take(4096).read_to_end(&mut message));
    let message = String::from_utf8_lossy(&message);
    let line = message.lines().find(|line| !line.trim().is_empty()).unwrap_or("no reason given");
    Err(format!("Git could not read the repository: {}", line.trim_start_matches("fatal: ")))
}

/// Read the fields of `git log`, five per commit.
fn parse_log(output: &[u8]) -> Result<Vec<Version>, String> {
    let text = String::from_utf8_lossy(output);
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let fields: Vec<&str> = text.strip_suffix('\0').unwrap_or(&text).split('\0').collect();
    let (commits, rest) = fields.as_chunks::<5>();
    // An empty last message leaves its field out together with the final separator.
    let last = match rest {
        [] => None,
        [commit, date, author, tags] => Some([*commit, *date, *author, *tags, ""]),
        _ => return Err("Git returned a list of versions that cannot be read.".into()),
    };
    let version = |[commit, date, author, tags, message]: [&str; 5]| Version {
        commit: commit.into(),
        date: date.into(),
        author: author.into(),
        message: message.into(),
        tags: tags.split(", ").filter_map(|name| name.strip_prefix("tag: refs/tags/")).map(str::to_owned).collect(),
    };
    Ok(commits.iter().copied().chain(last).map(version).collect())
}

/// Read `git ls-tree`: the path and object ID of each ordinary file. Links and submodules are
/// left out, as a project has none.
fn parse_tree(output: &[u8]) -> Result<Vec<(String, String)>, String> {
    let mut files = Vec::new();
    for entry in output.split(|&byte| byte == 0).filter(|entry| !entry.is_empty()) {
        // A name that is not Unicode cannot be a project document.
        let Ok(entry) = std::str::from_utf8(entry) else { continue };
        let (about, path) = entry.split_once('\t').ok_or("Git returned a file list that cannot be read.")?;
        if let ["100644" | "100755", "blob", object] = about.split(' ').collect::<Vec<_>>()[..] {
            files.push((path.to_owned(), object.to_owned()));
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests;
