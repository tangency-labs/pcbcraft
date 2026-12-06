//! PCBCraft without a window. `pcbcraft-cli mcp` serves MCP on stdin and stdout.

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use pcbcraft_engine::{
    Project, SessionScope,
    error_codes::ErrorCode,
    persistence::{ENTRY_POINT, Encoding, OLDEST_READABLE_PROJECT_FORMAT},
};
use pcbcraft_mcp::{
    Backend, Failure, Headless, SaveAs, Server,
    live::{Remote, TOKEN_ENV},
};

mod recovery;

const USAGE: &str = "Usage: pcbcraft-cli mcp [--read-only] [--project FILE_OR_FOLDER]
       pcbcraft-cli mcp --recovery
       pcbcraft-cli mcp --connect PORT [--token-file FILE] [--wait SECONDS]
       pcbcraft-cli mcp --connection-file FILE [--wait SECONDS]
                        Serve MCP on stdin and stdout. --read-only applies only to headless sessions.
                        An editable headless session can write a new project copy with file.save_as.
                        --recovery enables local recovery commands in an empty session.
                        --connect reads the editor's credential from
                        --token-file, or else from PCBCRAFT_CONTROL_TOKEN.
                        --connection-file reads the port and credential from a desktop startup file.
       pcbcraft-cli recovery list [PROJECT_UUID]
       pcbcraft-cli recovery accept ENTRY_ID
                        Open an unsaved recovery copy and serve MCP on stdin and stdout.
       pcbcraft-cli recovery discard ENTRY_ID
                        Permanently remove just the specified recovery entry.
       pcbcraft-cli convert SOURCE DESTINATION
                        Convert a previous split project to a new destination. A .pc destination
                        creates a ZIP package; other names create a new project folder.
       pcbcraft-cli import-kicad SOURCE DESTINATION
                        Import a KiCad project, root schematic or standalone board as a new project at
                        DESTINATION, a .pc package or a new folder, and list what was left out.
       pcbcraft-cli import-kicad --board BOARD SCHEMATIC DESTINATION
                        Also import footprints, routed copper, and the outline from the matching .kicad_pcb file.
       pcbcraft-cli --help, -h
                        Print this usage information.
       pcbcraft-cli --version";

/// Include the oldest readable split format wherever usage is printed.
fn usage() -> String {
    format!(
        "{USAGE}\n\nThe oldest split project entry-point format this build opens is {OLDEST_READABLE_PROJECT_FORMAT}, in project folders and .pc packages."
    )
}

/// Dispatch the CLI and report file or server errors on stderr.
fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [command, source, destination] if command == "convert" => {
            let destination = Path::new(destination);
            let encoding = pcbcraft_storage::conversion::encoding_for(destination);
            pcbcraft_storage::conversion::convert(Path::new(source), destination, encoding).map(|()| {
                println!("Converted project written to {}", destination.display());
            })
        }
        [command, source, destination] if command == "import-kicad" => import_kicad(Path::new(source), None, Path::new(destination)),
        [command, flag, board, source, destination] if command == "import-kicad" && flag == "--board" => {
            import_kicad(Path::new(source), Some(Path::new(board)), Path::new(destination))
        }
        [command, options @ ..] if command == "recovery" => {
            let Some(action) = recovery_options(options) else {
                eprintln!("{}", usage());
                return ExitCode::from(2);
            };
            recovery_command(action)
        }
        [command, flag] if command == "mcp" && flag == "--recovery" => recovery::Workspace::new().and_then(|workspace| serve(Box::new(workspace))),
        [command, flag, target, options @ ..] if command == "mcp" && (flag == "--connect" || flag == "--connection-file") => {
            let explicit_port = flag == "--connect";
            match connect_options(options, explicit_port) {
                Some((token_file, wait)) => {
                    let remote = if explicit_port { connect_editor(target, token_file) } else { Remote::from_connection_file(Path::new(target)) };
                    remote.and_then(|remote| serve(Box::new(if let Some(seconds) = wait { remote.with_wait(seconds) } else { remote })))
                }
                None => Err(format!("unrecognized {} options\n{}", flag.to_string_lossy(), usage())),
            }
        }
        [command, options @ ..] if command == "mcp" => {
            let Some((scope, path)) = headless_options(options) else {
                eprintln!("{}", usage());
                return ExitCode::from(2);
            };
            let project = path.map(|path| load_project(path, scope)).transpose();
            project.and_then(|project| serve(Box::new(headless(scope, path, project))))
        }
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        [flag] if flag == "--version" => {
            println!("pcbcraft-cli {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pcbcraft-cli: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Import a KiCad schematic file through the shared engine command and write the result as a
/// new project; what the import left out is printed. Nothing is written when the file is
/// refused, too large or the destination is taken.
fn import_kicad(source: &Path, board: Option<&Path>, destination: &Path) -> Result<(), String> {
    let imported = pcbcraft_storage::kicad::import_project(source, board)?;
    pcbcraft_storage::conversion::create(imported.project, destination, pcbcraft_storage::conversion::encoding_for(destination))?;
    println!("Imported project written to {}", destination.display());
    for (note, count) in imported.report.notes() {
        println!("  left out or changed: {note} ({count}×)");
    }
    Ok(())
}

enum RecoveryAction<'a> {
    List(Option<&'a std::ffi::OsStr>),
    Accept(&'a std::ffi::OsStr),
    Discard(&'a std::ffi::OsStr),
}

/// Match recovery CLI options before opening the store so usage errors exit with code 2.
fn recovery_options(options: &[OsString]) -> Option<RecoveryAction<'_>> {
    match options {
        [action] if action == "list" => Some(RecoveryAction::List(None)),
        [action, project] if action == "list" => Some(RecoveryAction::List(Some(project))),
        [action, id] if action == "accept" => Some(RecoveryAction::Accept(id)),
        [action, id] if action == "discard" => Some(RecoveryAction::Discard(id)),
        _ => None,
    }
}

/// Use the same decisions as the desktop and opt-in MCP. Accept delegates subsequent
/// inspection and editing to a new stdio session, with no automatic write or discard.
fn recovery_command(action: RecoveryAction<'_>) -> Result<(), String> {
    let mut workspace = recovery::Workspace::new()?;
    match action {
        RecoveryAction::List(None) => workspace.list(None).map(|entries| println!("{entries}")),
        RecoveryAction::List(Some(project)) => {
            workspace.list(Some(project.to_str().ok_or("Expected a project UUID.")?)).map(|entries| println!("{entries}"))
        }
        RecoveryAction::Accept(id) => {
            let opened = workspace.accept(id.to_str().ok_or("Expected a recovery entry ID.")?)?;
            if opened.partial {
                eprintln!("Recovered the last readable state; some later changes could not be recovered.");
            }
            eprintln!("Recovery opened without saving; serving MCP on stdin and stdout.");
            serve(Box::new(workspace))
        }
        RecoveryAction::Discard(id) => workspace.discard(id.to_str().ok_or("Expected a recovery entry ID.")?),
    }
}

/// Read headless options in either order, refusing duplicates and all live-only options.
fn headless_options(mut options: &[OsString]) -> Option<(SessionScope, Option<&Path>)> {
    let (mut scope, mut path) = (SessionScope::Edit, None);
    while let Some((flag, rest)) = options.split_first() {
        match (flag, rest) {
            (flag, _) if flag == "--read-only" && scope == SessionScope::Edit => {
                scope = SessionScope::ReadOnly;
                options = rest;
            }
            (flag, [project, tail @ ..]) if flag == "--project" && path.is_none() => {
                path = Some(Path::new(project));
                options = tail;
            }
            _ => return None,
        }
    }
    Some((scope, path))
}

/// Validate a bounded native project before serving it. Read-only startup must not recover an
/// interrupted folder save or create a writer lock; ask the owner to open such a folder first.
fn load_project(path: &Path, scope: SessionScope) -> Result<std::sync::Arc<pcbcraft_engine::Project>, String> {
    let project = match scope {
        SessionScope::ReadOnly => pcbcraft_storage::preview(path),
        SessionScope::Edit => pcbcraft_storage::open(path),
    };
    project.map_err(|error| format!("could not open {}: {error}", path.display()))
}

/// A headless session whose `file.save_as` writes new project copies through [`save_copy`].
/// Read-only sessions keep the writer only so that they refuse the command as out of scope.
fn headless(scope: SessionScope, source: Option<&Path>, project: Option<Arc<Project>>) -> Headless {
    let source_folder = source.and_then(project_folder);
    Headless::with_scope(scope, project).with_save_as(SaveAs::new(move |project, destination, encoding| {
        save_copy(project, &destination, encoding, source_folder.as_deref().map(Protected::SourceFolder))
    }))
}

/// A `file.save_as` writer for recovery edit sessions (`mcp --recovery` and `recovery accept`).
/// Writes only a new copy outside the recovery store without altering or cleaning up any entry.
pub(crate) fn recovery_save_as(recovery_dir: PathBuf) -> SaveAs {
    SaveAs::new(move |project, destination, encoding| save_copy(project, &destination, encoding, Some(Protected::RecoveryFolder(&recovery_dir))))
}

/// A folder that `file.save_as` must not write into or collide with.
enum Protected<'a> {
    /// The canonical folder an ordinary `--project` session opened from (always exists).
    SourceFolder(&'a Path),
    /// The local recovery store folder, which may be relative or not exist yet.
    RecoveryFolder(&'a Path),
}

/// The canonical folder an opened native project lives in: the folder itself, or the parent of
/// its entry point (`project.json`, or a legacy JSON `project.pc`). A `.pc` archive, even one
/// named `project.pc`, or a source that cannot be resolved, has none.
fn project_folder(source: &Path) -> Option<PathBuf> {
    let folder = if source.is_dir() {
        source
    } else if source.file_name().is_some_and(|name| name == OsStr::new(ENTRY_POINT) || (name == OsStr::new("project.pc") && !is_archive(source))) {
        source.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."))
    } else {
        return None;
    };
    std::fs::canonicalize(folder).ok()
}

/// Whether `path` starts with a ZIP signature, as storage judges a `.pc` container. A missing,
/// unreadable or shorter file is not an archive, so a legacy folder entry keeps its folder.
fn is_archive(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0; 4];
    std::fs::File::open(path).and_then(|mut file| file.read_exact(&mut head)).is_ok() && Encoding::detect(&head) == Encoding::Zip
}

/// The closest ancestor of `path` that exists, resolved through symlinks, so a destination under
/// folders that don't exist yet is judged by where it would be created. `None` when no ancestor
/// exists or can be resolved.
fn nearest_existing_ancestor(path: &Path) -> Option<PathBuf> {
    path.ancestors().skip(1).find(|ancestor| std::fs::symlink_metadata(ancestor).is_ok()).and_then(|ancestor| std::fs::canonicalize(ancestor).ok())
}

/// Resolve `path` by canonicalizing its closest existing prefix (itself or an ancestor) and
/// appending any remaining components lexically, so a possibly nonexistent recovery folder can
/// be compared against an absolute `file.save_as` destination.
fn resolve_path(path: &Path) -> Option<PathBuf> {
    let absolute = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().ok()?.join(path) };
    let (existing, mut resolved) =
        absolute.ancestors().find_map(|ancestor| std::fs::canonicalize(ancestor).ok().map(|canonical| (ancestor, canonical)))?;
    let suffix = absolute.strip_prefix(existing).ok()?;
    for component in suffix.components() {
        match component {
            std::path::Component::Normal(part) => resolved.push(part),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !resolved.pop() {
                    return None;
                }
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => return None,
        }
    }
    Some(resolved)
}

/// Write a headless session's snapshot as a new project for `file.save_as`, through the storage
/// creation path `import-kicad` uses. An existing destination, one inside the opened project
/// folder (even under folders that don't exist yet), or one that overlaps a recovery session's
/// store folder is refused with `invalid_params` and nothing is written. Any other
/// failure, such as a missing parent folder or a destination created meanwhile, is `unavailable`;
/// storage never replaces an existing file or folder.
fn save_copy(project: Arc<Project>, destination: &Path, encoding: Encoding, protected: Option<Protected<'_>>) -> Result<(), Failure> {
    let shown = destination.display();
    let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
    match std::fs::symlink_metadata(destination) {
        Ok(_) => {
            return Err(invalid(format!("{shown} already exists; existing files and folders are never replaced. Choose an unused destination.")));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Failure::new(ErrorCode::Unavailable, format!("could not check {shown}: {error}"))),
    }
    match protected {
        Some(Protected::SourceFolder(folder)) => {
            if nearest_existing_ancestor(destination).is_some_and(|ancestor| ancestor.starts_with(folder)) {
                return Err(invalid(format!("{shown} is inside the opened project folder; choose a destination outside it.")));
            }
        }
        Some(Protected::RecoveryFolder(recovery_dir)) => {
            if let Some(dir) = resolve_path(recovery_dir)
                && let Some(dest) = resolve_path(destination)
            {
                if dest == dir {
                    return Err(invalid(format!("{shown} is the recovery folder; choose a destination outside it.")));
                }
                if dest.starts_with(&dir) {
                    return Err(invalid(format!("{shown} is inside the recovery folder; choose a destination outside it.")));
                }
                if dir.starts_with(&dest) {
                    return Err(invalid(format!("{shown} contains the recovery folder; choose a destination outside it.")));
                }
            }
        }
        None => {}
    }
    pcbcraft_storage::conversion::create(project, destination, encoding)
        .map_err(|error| Failure::new(ErrorCode::Unavailable, format!("could not save {shown}: {error}")))
}

/// Both live modes accept a reply timeout. Only the explicit port mode takes a
/// separate token file.
fn connect_options(options: &[OsString], explicit_port: bool) -> Option<(Option<&Path>, Option<u64>)> {
    let (mut token_file, mut wait) = (None, None);
    for pair in options.chunks(2) {
        match pair {
            [flag, path] if flag == "--token-file" && explicit_port && token_file.is_none() => token_file = Some(Path::new(path)),
            [flag, seconds] if flag == "--wait" && wait.is_none() => wait = Some(seconds.to_str()?.trim().parse().ok()?),
            _ => return None,
        }
    }
    Some((token_file, wait))
}

/// Read the explicitly selected port and the credential: from the token file the editor wrote
/// (its in-app chat), or else from the environment the person's MCP client sets.
fn connect_editor(port: &std::ffi::OsStr, token_file: Option<&Path>) -> Result<Remote, String> {
    let port = port.to_str().and_then(|port| port.parse().ok()).ok_or("--connect requires a local port number")?;
    match token_file {
        Some(path) => Remote::from_token_file(port, path),
        None => {
            let token = std::env::var(TOKEN_ENV).map_err(|_| format!("Set {TOKEN_ENV} from the editor's Local MCP configuration"))?;
            Remote::new(port, &token)
        }
    }
}

/// Serve the selected backend on stdio.
fn serve(backend: Box<dyn Backend>) -> Result<(), String> {
    Server::new(backend).serve(std::io::stdin().lock(), std::io::stdout().lock()).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    /// A headless scope and project may be given in either order but not repeated or mixed
    /// with live options. The default headless scope remains editable.
    #[test]
    fn headless_options_keep_read_only_separate_from_live_connections() {
        assert_eq!(headless_options(&[]), Some((SessionScope::Edit, None)));
        for flags in [["--read-only", "--project", "example.pc"], ["--project", "example.pc", "--read-only"]] {
            assert_eq!(headless_options(&options(&flags)), Some((SessionScope::ReadOnly, Some(Path::new("example.pc")))));
        }
        assert_eq!(headless_options(&options(&["--project", "--review.pc"])), Some((SessionScope::Edit, Some(Path::new("--review.pc")))));
        for bad in [&["--read-only", "--read-only"][..], &["--project"], &["--project", "x", "--project", "y"], &["--read-only", "--connect", "10"]] {
            assert_eq!(headless_options(&options(bad)), None, "{bad:?}");
        }
        assert_eq!(connect_options(&options(&["--read-only"]), true), None);
        assert_eq!(headless_options(&options(&["--connection-file", "editor.json"])), None);
    }

    /// Copy the checked-in split two-resistor project into `root/source` and return its entry point.
    fn source_project(root: &Path) -> PathBuf {
        fn copy_dir(from: &Path, to: &Path) {
            std::fs::create_dir(to).unwrap();
            for entry in std::fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                let target = to.join(entry.file_name());
                if entry.file_type().unwrap().is_dir() {
                    copy_dir(&entry.path(), &target);
                } else {
                    std::fs::copy(entry.path(), &target).unwrap();
                }
            }
        }
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/app/tests/fixtures/split/two-resistors");
        copy_dir(&fixture, &root.join("source"));
        root.join("source").join(ENTRY_POINT)
    }

    /// Every file under `root` with its bytes, to show that a folder was left as it was.
    fn files(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut found = std::collections::BTreeMap::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(folder) = pending.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    found.insert(path.clone(), std::fs::read(&path).unwrap());
                }
            }
        }
        found
    }

    /// Run `file.save_as` through the MCP `execute` tool.
    fn save_as(session: &mut Headless, path: &Path, format: &str) -> serde_json::Value {
        let params = serde_json::json!({"path": path.to_str().unwrap(), "format": format});
        pcbcraft_mcp::call_tool(session, "execute", &serde_json::json!({"command": "file.save_as", "params": params}))
    }

    /// The published code of a failed tool result.
    fn error_code(result: &serde_json::Value) -> &str {
        assert_eq!(result["isError"], true, "{result}");
        result["structuredContent"]["error"]["code"].as_str().unwrap()
    }

    /// An edit-scope headless session writes its edited snapshot as a new folder and a new `.pc`
    /// archive that reopen with the edit, while the opened project stays byte-identical.
    /// Discovery describes the command; `file.save` still needs a live editor.
    #[test]
    fn headless_save_as_writes_new_folder_and_archive_copies() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let project = load_project(&entry, SessionScope::Edit).unwrap();
        let original = project.name.clone();
        let before = files(&root.join("source"));
        let mut session = headless(SessionScope::Edit, Some(entry.as_path()), Some(project));

        let listed = pcbcraft_mcp::call_tool(&mut session, "list_commands", &serde_json::json!({"filter": "file.save"}));
        let listed: serde_json::Value = serde_json::from_str(listed["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(listed.as_array().unwrap().iter().any(|command| command["id"] == pcbcraft_mcp::SAVE_AS), "{listed}");
        assert!(!listed.as_array().unwrap().iter().any(|command| command["id"] == "file.save"), "{listed}");
        let described = pcbcraft_mcp::call_tool(&mut session, "describe_command", &serde_json::json!({"command": "file.save_as"}));
        assert_eq!(described["structuredContent"]["scope"], "edit", "{described}");
        assert_eq!(described["structuredContent"]["command"]["id"], pcbcraft_mcp::SAVE_AS, "{described}");

        let renamed = pcbcraft_mcp::call_tool(
            &mut session,
            "execute",
            &serde_json::json!({"command": "project.rename", "params": {"name": "Renamed headless"}, "inspect": false}),
        );
        assert_ne!(renamed["isError"], true, "{renamed}");
        let save = pcbcraft_mcp::call_tool(&mut session, "execute", &serde_json::json!({"command": "file.save", "params": {}}));
        assert_eq!(error_code(&save), "needs_live_editor");

        let folder = root.join("copy");
        let written = save_as(&mut session, &folder, "folder");
        let written: serde_json::Value = serde_json::from_str(written["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(written["path"], folder.display().to_string());
        assert_eq!(written["format"], "folder");
        assert!(written["revision"].is_u64(), "{written}");
        let archive = root.join("copy-archive.pc");
        let written = save_as(&mut session, &root.join("copy-archive"), "archive");
        let written: serde_json::Value = serde_json::from_str(written["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(written["path"], archive.display().to_string(), "an archive name gains .pc");
        assert_eq!(written["format"], "archive");

        for path in [&folder, &archive] {
            assert_eq!(pcbcraft_storage::open(path).unwrap().name, "Renamed headless", "{}", path.display());
        }
        assert_eq!(files(&root.join("source")), before, "the opened project is never written");
        assert_eq!(pcbcraft_storage::preview(&entry).unwrap().name, original);
    }

    /// Existing destinations, destinations inside the opened folder and relative paths are refused
    /// with `invalid_params`, and nothing is written or replaced.
    #[test]
    fn headless_save_as_refuses_existing_and_source_destinations() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let project = load_project(&entry, SessionScope::Edit).unwrap();
        let mut session = headless(SessionScope::Edit, Some(entry.as_path()), Some(project));
        let taken = root.join("taken");
        std::fs::create_dir(&taken).unwrap();
        std::fs::write(taken.join("keep.txt"), "keep").unwrap();
        std::fs::write(root.join("taken-archive.pc"), "x").unwrap();
        let before = files(&root);

        assert_eq!(error_code(&save_as(&mut session, &taken, "folder")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &root.join("taken-archive"), "archive")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &root.join("source").join("nested"), "folder")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &root.join("source").join("missing").join("nested"), "folder")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, Path::new("relative-copy"), "folder")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &root.join("copy"), "zip")), "invalid_params");
        assert_eq!(files(&root), before, "refused saves write nothing");
        assert!(!root.join("source").join("nested").exists());
    }

    /// An archive named `project.pc` is not a folder entry point, so Save As may write next to
    /// it; a legacy JSON `project.pc` and `project.json` still protect their folder.
    #[test]
    fn project_folder_tells_an_archive_named_project_pc_from_a_folder_entry() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        assert_eq!(project_folder(&entry), Some(root.join("source")));
        let work = root.join("work");
        std::fs::create_dir(&work).unwrap();
        let archive = work.join("project.pc");
        pcbcraft_storage::conversion::create(load_project(&entry, SessionScope::Edit).unwrap(), &archive, Encoding::Zip).unwrap();
        assert_eq!(project_folder(&archive), None);
        let mut session = headless(SessionScope::Edit, Some(archive.as_path()), Some(pcbcraft_storage::open(&archive).unwrap()));
        let written = save_as(&mut session, &work.join("copy"), "archive");
        assert_ne!(written["isError"], true, "{written}");
        assert!(work.join("copy.pc").is_file());
        let legacy = root.join("legacy");
        std::fs::create_dir(&legacy).unwrap();
        std::fs::write(legacy.join("project.pc"), "{}").unwrap();
        assert_eq!(project_folder(&legacy.join("project.pc")), Some(legacy));
    }

    /// A read-only session lists `file.save_as` but refuses it as out of scope before writing.
    #[test]
    fn read_only_headless_save_as_is_out_of_scope() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let project = load_project(&entry, SessionScope::ReadOnly).unwrap();
        let mut session = headless(SessionScope::ReadOnly, Some(entry.as_path()), Some(project));
        let before = files(&root);

        let refused = save_as(&mut session, &root.join("copy"), "folder");
        assert_eq!(error_code(&refused), "out_of_scope");
        assert_eq!(refused["structuredContent"]["error"]["details"], serde_json::json!({"command": "file.save_as", "scope": "read_only"}));
        assert!(!root.join("copy").exists());
        assert_eq!(files(&root), before);
    }

    /// Recovery `file.save_as` refuses destinations at, inside, or enclosing the recovery store
    /// folder (even when the folder does not exist yet), while allowing siblings outside it.
    #[test]
    fn recovery_save_as_refuses_recovery_folder_overlap_and_allows_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let project = load_project(&entry, SessionScope::Edit).unwrap();

        let store = root.join("nested").join("recovery");
        let mut session = Headless::with_project(project).with_save_as(recovery_save_as(store.clone()));

        assert_eq!(error_code(&save_as(&mut session, &store, "folder")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &store.join("copy"), "folder")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &store.join("sub").join("copy"), "archive")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &root.join("nested"), "folder")), "invalid_params");
        assert!(!root.join("nested").exists(), "refused saves write nothing");

        let sibling = root.join("recovery-copy");
        let written = save_as(&mut session, &sibling, "folder");
        assert_ne!(written["isError"], true, "{written}");
        assert!(sibling.join(ENTRY_POINT).is_file());
    }

    /// Connect takes a token file and a wait once each.
    #[test]
    fn connect_takes_a_token_file_and_a_wait_once_each() {
        assert_eq!(connect_options(&[], true), Some((None, None)));
        let given = options(&["--token-file", "/run/a.token", "--wait", "600"]);
        assert_eq!(connect_options(&given, true), Some((Some(Path::new("/run/a.token")), Some(600))));
        let reversed = options(&["--wait", "30", "--token-file", "b"]);
        assert_eq!(connect_options(&reversed, true), Some((Some(Path::new("b")), Some(30))));
        for bad in [&["--token-file"][..], &["--wait", "soon"], &["--wait", "1", "--wait", "2"], &["--token", "abc"], &["--token-file", "a", "extra"]]
        {
            assert_eq!(connect_options(&options(bad), true), None, "{bad:?}");
        }
    }

    #[test]
    fn connection_file_mode_accepts_only_the_reply_timeout() {
        assert_eq!(connect_options(&options(&["--wait", "30"]), false), Some((None, Some(30))));
        for flags in [["--token-file", "another.token"], ["--connection-file", "another.json"], ["--connect", "12345"]] {
            assert_eq!(connect_options(&options(&flags), false), None);
        }
    }
}
