//! Earlier versions of a project from the Git repository it is stored in.
//!
//! This only reads: it runs the installed `git` with commands that change no branch, index or
//! file, need no network, and start no program that the repository's settings name. Each command
//! is asked to stop when it runs longer than [`TIME_LIMIT`]. A Git process caught in a disk read
//! that the system cannot interrupt ends only when that read returns, and holds its caller until
//! then.

use pcbcraft_engine::{
    Project,
    persistence::{ENTRY_POINT, Encoding, MAX_ARCHIVE_BYTES, MAX_DOCUMENTS, MAX_STORED_BYTES, document_limit, is_document_path},
};
use serde::Serialize;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{self, RecvTimeoutError},
    },
    time::Duration,
};

/// The most versions one listing returns.
pub const MAX_VERSIONS: usize = 1000;
/// How long one Git command may run before it is killed and its read fails. Listing a long
/// history with path filters on a slow disk stays well within it; a Git that waits on a stalled
/// disk or a lock does not. A process in a disk read the system cannot interrupt dies only once
/// that read returns, so the caller can wait longer then.
pub const TIME_LIMIT: Duration = Duration::from_secs(60);
/// How often the end of a Git process is checked once its output is read.
const EXIT_POLL: Duration = Duration::from_millis(2);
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
/// A list cut short here is reported as truncated.
const MAX_LIST_BYTES: u64 = 16 * 1024 * 1024;
/// The fields of one commit in the version list after a marker byte that starts each record: ID,
/// date, author, references and the first message line. The paths it changed follow.
const LOG_FORMAT: &str = "--format=%x01%H%x00%aI%x00%an%x00%D%x00%s";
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

    /// List at most `limit` commits that changed the project, newest first. A branch without
    /// commits, as in a new repository, has none; any other failure to read the current commit,
    /// such as a damaged branch, is an error rather than an empty list.
    ///
    /// Every commit reachable from `HEAD` counts, also on a merged branch whose change the merge
    /// did not keep; a merge counts when it changed the project against its first parent. A
    /// commit counts only when it changed a file that the project reads, not other files in its
    /// folders. Needs Git 2.31 or later.
    pub fn versions(&self, limit: usize) -> Result<Versions, String> {
        let limit = limit.clamp(1, MAX_VERSIONS);
        if let Err(error) = self.read_command(&["rev-parse", "--verify", "HEAD^{commit}"], 256) {
            return if self.unborn() { Ok(Versions { versions: Vec::new(), truncated: false }) } else { Err(error) };
        }
        // The path filter only narrows what Git reports; each changed path is checked again below.
        let mut arguments = vec![
            "log",
            "-z",
            LOG_FORMAT,
            "--decorate=full",
            "--decorate-refs=refs/tags/*",
            "--full-history",
            "--diff-merges=first-parent",
            "--no-renames",
            "--relative",
            "--name-only",
            "HEAD",
            "--",
        ];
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
        let (mut child, errors) = start(&mut self.command(&arguments))?;
        let stdout = child.stdout.take();
        let ((mut versions, ended), status) = supervise(child, TIME_LIMIT, |stop| {
            let stdout = stdout.ok_or("Could not read from Git.")?;
            let read = read_log(BufReader::new(stdout), |path| self.is_project_file(path), limit + 1, MAX_LIST_BYTES)?;
            if read.1 != Ended::All {
                // The rest of the list is not needed, and Git would wait for a reader.
                stop();
            }
            Ok(read)
        })?;
        if ended == Ended::All {
            explain(status, errors)?;
        }
        let truncated = ended != Ended::All || versions.len() > limit;
        versions.truncate(limit);
        Ok(Versions { versions, truncated })
    }

    /// Whether `path`, relative to [`Self::folder`], is a file that the project reads: a project
    /// document or the old entry file, or the archive itself.
    fn is_project_file(&self, path: &str) -> bool {
        match &self.stored {
            Stored::Folder => is_document_path(path) || path == LEGACY_ENTRY_POINT,
            Stored::Archive(name) => path == name,
        }
    }

    /// Read the project as it was in one commit. Files of the project that are not committed,
    /// and the files on disk, play no part. The ID must name a commit in the history of the
    /// checked-out branch, where [`Self::versions`] lists them; another object or a commit of
    /// another branch is refused.
    pub fn read(&self, commit: &str) -> Result<Arc<Project>, String> {
        if !matches!(commit.len(), 40 | 64) || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Name the version by its full commit ID.".into());
        }
        if self.read_command(&["cat-file", "-t", commit], 64)?.trim_ascii() != b"commit" {
            return Err("This ID does not name a commit.".into());
        }
        let (_, status, errors) = self.run(&["merge-base", "--is-ancestor", commit, "HEAD"], 256)?;
        match status.code() {
            Some(0) => {}
            Some(1) => return Err("This commit is not in the history of the checked-out branch.".into()),
            _ => explain(status, errors)?,
        }
        let missing = || "The project is not in this version.".to_owned();
        let listed = self.read_command(&["ls-tree", "-r", "-z", commit, "--", "."], MAX_TREE_BYTES)?;
        let files: Vec<_> = parse_tree(&listed)?.into_iter().filter(|(path, _)| self.is_project_file(path)).collect();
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

    /// Whether the checked-out branch has no commit yet, as in a new repository: `HEAD` names a
    /// branch and that branch does not exist. A detached or unreadable `HEAD`, a branch that names
    /// a missing commit, and a Git that cannot answer all count as not unborn.
    fn unborn(&self) -> bool {
        if self.read_command(&["symbolic-ref", "--quiet", "HEAD"], 1024).is_err() {
            return false;
        }
        // `--quiet` makes a missing name exit with 1 and nothing else; damage exits otherwise or
        // prints the commit the branch names.
        let ran = self.run(&["rev-parse", "--verify", "--quiet", "HEAD"], 256);
        matches!(ran, Ok((printed, status, _)) if printed.is_empty() && status.code() == Some(1))
    }

    /// Write the contents of committed files below `target`, within the limits of a project.
    fn write_files(&self, files: &[(String, String)], target: &Path) -> Result<(), String> {
        let (mut child, errors) = start(self.command(&["cat-file", "--batch"]).stdin(Stdio::piped()))?;
        let (input, output) = (child.stdin.take(), child.stdout.take());
        let names: String = files.iter().map(|(_, object)| format!("{object}\n")).collect();
        let ((), status) = supervise(child, TIME_LIMIT, |stop| {
            let (Some(mut input), Some(output)) = (input, output) else {
                return Err("Could not read from Git.".into());
            };
            std::thread::scope(|scope| {
                // Git answers while it is still being asked, so one side has to wait on its own
                // thread. A failed copy stops Git first, so a write that Git no longer reads ends.
                let asking = scope.spawn(move || input.write_all(names.as_bytes()));
                let result = self.copy_files(files, BufReader::new(output), target);
                if result.is_err() {
                    stop();
                }
                match (result, asking.join()) {
                    (Ok(()), Ok(Err(error))) => Err(format!("Could not read from Git: {error}")),
                    (result, _) => result,
                }
            })
        })?;
        explain(status, errors)
    }

    /// Copy the answers of `git cat-file --batch`, which come in the order of `files`.
    fn copy_files(&self, files: &[(String, String)], mut output: impl BufRead, target: &Path) -> Result<(), String> {
        let read_error = |error: std::io::Error| format!("Could not read from Git: {error}");
        // An archive may be as large as the ordinary reader opens; folder files keep their limits.
        let mut left = if self.stored == Stored::Folder { MAX_STORED_BYTES } else { MAX_ARCHIVE_BYTES };
        for (path, object) in files {
            let mut header = String::new();
            output.by_ref().take(256).read_line(&mut header).map_err(read_error)?;
            let size = header.trim_end().strip_prefix(&format!("{object} blob ")).and_then(|size| size.parse::<usize>().ok());
            let size = size.ok_or_else(|| format!("{path} is missing from the repository."))?;
            let limit = if self.stored == Stored::Folder { document_limit(path) } else { MAX_ARCHIVE_BYTES };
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

    /// The output of one command that succeeded, which may not exceed `limit` bytes. A command
    /// that fails, answers too much or runs past [`TIME_LIMIT`] is an error.
    fn read_command(&self, arguments: &[&str], limit: u64) -> Result<Vec<u8>, String> {
        let (output, status, errors) = self.run(arguments, limit)?;
        explain(status, errors)?;
        Ok(output)
    }

    /// Run one command to its end and return its output, how it ended and its error messages,
    /// for the caller to judge. Output beyond `limit` bytes, a failed read and [`TIME_LIMIT`]
    /// are errors.
    fn run(&self, arguments: &[&str], limit: u64) -> Result<(Vec<u8>, ExitStatus, fs::File), String> {
        let (mut child, errors) = start(&mut self.command(arguments))?;
        let stdout = child.stdout.take();
        let (output, status) = supervise(child, TIME_LIMIT, |_| {
            let mut output = Vec::new();
            let read = stdout.ok_or("Could not read from Git.")?.take(limit + 1).read_to_end(&mut output);
            if output.len() as u64 > limit {
                return Err("The repository's answer is too long.".into());
            }
            read.map_err(|error| format!("Could not read from Git: {error}"))?;
            Ok(output)
        })?;
        Ok((output, status, errors))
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

/// Run `work`, which reads what `child` answers, and wait for the child to end. `work` gets a
/// function that stops the child, for a failure that leaves it blocked on a pipe nobody serves.
///
/// The child is stopped and waited for when `work` fails, and when `work` and the child have not
/// both finished within `limit`; the error then says that Git did not answer in time. Otherwise
/// the result of `work` comes back with how the child ended, for the caller to judge. Stopping
/// ends `work` only through the child's pipes closing: the commands here start no other program
/// that could hold them open.
fn supervise<T>(child: Child, limit: Duration, work: impl FnOnce(&dyn Fn()) -> Result<T, String>) -> Result<(T, ExitStatus), String> {
    let child = Mutex::new(child);
    let lock = || child.lock().unwrap_or_else(PoisonError::into_inner);
    // Killing a child that has already been waited for does nothing, so this never reaches a
    // process that reused its ID.
    let stop = || {
        let _ = lock().kill();
    };
    let (finished, done) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let deadline = scope.spawn(move || {
            let expired = matches!(done.recv_timeout(limit), Err(RecvTimeoutError::Timeout));
            if expired {
                stop();
            }
            expired
        });
        let result = work(&stop);
        if result.is_err() {
            stop();
        }
        let ended = loop {
            // The lock is released before sleeping or stopping, so the deadline can stop Git.
            let polled = lock().try_wait();
            match polled {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => std::thread::sleep(EXIT_POLL),
                Err(error) => {
                    stop();
                    let _ = lock().wait();
                    break Err(format!("Could not wait for Git: {error}"));
                }
            }
        };
        let _ = finished.send(());
        // A deadline thread that could not report counts as expired, so nothing is taken as read.
        if deadline.join().unwrap_or(true) {
            return Err(format!("Git did not answer within {} seconds and was stopped.", limit.as_secs()));
        }
        Ok((result?, ended?))
    })
}

/// Turn a failed Git command into its own first line of explanation.
fn explain(status: ExitStatus, mut errors: fs::File) -> Result<(), String> {
    if status.success() {
        return Ok(());
    }
    let mut message = Vec::new();
    let _ = errors.rewind().and_then(|()| errors.take(4096).read_to_end(&mut message));
    let message = String::from_utf8_lossy(&message);
    let line = message.lines().find(|line| !line.trim().is_empty()).unwrap_or("no reason given");
    Err(format!("Git could not read the repository: {}", line.trim_start_matches("fatal: ")))
}

/// Where reading the version list stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    /// At the end of the list.
    All,
    /// Once enough commits were kept.
    Enough,
    /// At the byte limit, with older commits left out.
    Cut,
}

/// One NUL-terminated field of the version list.
enum Field {
    Text(String),
    End,
    Cut,
}

/// Read the next field, within the `left` bytes that may still be read.
fn field(output: &mut impl BufRead, left: &mut u64) -> Result<Field, String> {
    let mut bytes = Vec::new();
    let read = output.by_ref().take(*left).read_until(0, &mut bytes).map_err(|error| format!("Could not read from Git: {error}"))?;
    *left -= read as u64;
    if bytes.last() == Some(&0) {
        bytes.pop();
    } else if *left == 0 {
        return Ok(Field::Cut);
    } else if read == 0 {
        return Ok(Field::End);
    }
    Ok(Field::Text(String::from_utf8_lossy(&bytes).into_owned()))
}

/// Read the output of `git log -z --name-only` with [`LOG_FORMAT`]: each record is a marked
/// header of five fields, then the paths that the commit changed. Keep the commits that changed
/// a path `wanted` accepts, newest first, until `enough` are kept or `max_bytes` are read. A
/// record that the byte limit cuts short is left out.
fn read_log(mut output: impl BufRead, wanted: impl Fn(&str) -> bool, enough: usize, max_bytes: u64) -> Result<(Vec<Version>, Ended), String> {
    let mut versions = Vec::new();
    let mut left = max_bytes;
    // The record being read and whether it changed a wanted path.
    let mut current: Option<(Version, bool)> = None;
    loop {
        let text = match field(&mut output, &mut left)? {
            Field::Text(text) => text,
            Field::End => break,
            Field::Cut => return Ok((versions, Ended::Cut)),
        };
        // The paths of a commit start on a new line.
        let text = text.strip_prefix('\n').unwrap_or(&text);
        let Some(commit) = text.strip_prefix('\u{1}') else {
            if !text.is_empty() {
                let (_, changed) = current.as_mut().ok_or("Git returned a list of versions that cannot be read.")?;
                *changed |= wanted(text);
            }
            continue;
        };
        if let Some((version, true)) = current.take() {
            versions.push(version);
            if versions.len() >= enough {
                return Ok((versions, Ended::Enough));
            }
        }
        // An empty last message leaves its field out together with the final separator.
        let mut header: [String; 4] = Default::default();
        for slot in &mut header {
            match field(&mut output, &mut left)? {
                Field::Text(text) => *slot = text,
                Field::End => break,
                Field::Cut => return Ok((versions, Ended::Cut)),
            }
        }
        let [date, author, references, message] = header;
        let tags = references.split(", ").filter_map(|name| name.strip_prefix("tag: refs/tags/")).map(str::to_owned).collect();
        current = Some((Version { commit: commit.to_owned(), date, author, message, tags }, false));
    }
    if let Some((version, true)) = current {
        versions.push(version);
    }
    Ok((versions, Ended::All))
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
