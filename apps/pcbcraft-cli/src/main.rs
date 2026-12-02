//! PCBCraft without a window. `pcbcraft-cli mcp` serves MCP on stdin and stdout;
//! `pcbcraft-cli snapshot` writes a PNG of a named 3D view.

use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{ErrorKind, Write},
    path::{Component, Path, PathBuf},
    process::ExitCode,
};

use pcbcraft_engine::{SessionScope, persistence::OLDEST_READABLE_PROJECT_FORMAT};
use pcbcraft_mcp::{
    Backend, Headless, Server,
    live::{Remote, TOKEN_ENV},
};

const USAGE: &str = "Usage: pcbcraft-cli mcp [--read-only] [--project FILE_OR_FOLDER]
       pcbcraft-cli mcp --connect PORT [--token-file FILE] [--wait SECONDS]
                        Serve MCP on stdin and stdout. --read-only applies only to headless sessions.
                        --connect reads the editor's credential from
                        --token-file, or else from PCBCRAFT_CONTROL_TOKEN.
       pcbcraft-cli convert SOURCE DESTINATION
                        Convert a previous split project to a new destination. A .pc destination
                        creates a ZIP package; other names create a new project folder.
       pcbcraft-cli import-kicad SCHEMATIC DESTINATION
                        Import a KiCad schematic (.kicad_sch) and its referenced sheets as a new project
                        at DESTINATION, a .pc package or a new folder, and list what was left out.
       pcbcraft-cli import-kicad --board BOARD SCHEMATIC DESTINATION
                        Also import footprints, routed copper, and the outline from the matching .kicad_pcb file.
       pcbcraft-cli snapshot PROJECT VIEW OUTPUT.png [--size WIDTHxHEIGHT]
                        Write a PNG of the board in a named 3D view: top, bottom, front, back,
                        left, right or iso. The project is read without a lock and never changed.
                        Use a new output path outside the input project folder, if any.
                        The default size is 800x600.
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
        [command, project, view, output, options @ ..] if command == "snapshot" => match snapshot_options(view, options) {
            Some((view, size)) => write_snapshot(Path::new(project), view, size, Path::new(output)),
            None => Err(format!("unrecognized snapshot view or options\n{}", usage())),
        },
        [command, flag, port, options @ ..] if command == "mcp" && flag == "--connect" => match connect_options(options) {
            Some((token_file, wait)) => connect_editor(port, token_file, wait).and_then(|backend| serve(Box::new(backend))),
            None => Err(format!("unrecognized --connect options\n{}", usage())),
        },
        [command, options @ ..] if command == "mcp" => {
            let Some((scope, path)) = headless_options(options) else {
                eprintln!("{}", usage());
                return ExitCode::from(2);
            };
            let project = path.map(|path| load_project(path, scope)).transpose();
            project.and_then(|project| serve(Box::new(Headless::with_scope(scope, project))))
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
    use std::io::Read;
    let source = source.canonicalize().map_err(|error| format!("{}: {error}", source.display()))?;
    let folder = source.parent().ok_or("the KiCad schematic has no parent directory")?;
    let root = source.file_name().and_then(|name| name.to_str()).ok_or("the KiCad schematic filename is not UTF-8")?;
    let occurrences = pcbcraft_engine::kicad_import::hierarchy::load(root, |file, remaining| {
        let path = folder.join(file).canonicalize().map_err(|error| error.to_string())?;
        if !path.starts_with(folder) || !path.is_file() {
            return Err("sheet source is outside the project directory or is not a regular file".into());
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path).and_then(|source| source.take(remaining as u64 + 1).read_to_end(&mut bytes)).map_err(|error| error.to_string())?;
        String::from_utf8(bytes).map_err(|_| "sheet source is not UTF-8 text".to_owned())
    })
    .map_err(|error| error.to_string())?;
    let name = source.file_stem().map(|stem| stem.to_string_lossy()).unwrap_or_else(|| "Imported".into());
    let mut imported = pcbcraft_engine::kicad_import::hierarchy::import(&occurrences, &name).map_err(|error| error.to_string())?;
    if let Some(board) = board {
        use pcbcraft_engine::kicad_import::board::{MAX_TEXT_BYTES, import};
        let mut text = String::new();
        let file = std::fs::File::open(board).map_err(|error| format!("{}: {error}", board.display()))?;
        file.take(MAX_TEXT_BYTES as u64 + 1).read_to_string(&mut text).map_err(|error| format!("{}: {error}", board.display()))?;
        imported = import(imported, &text).map_err(|error| format!("{}: {error}", board.display()))?;
    }
    pcbcraft_storage::conversion::create(imported.project, destination, pcbcraft_storage::conversion::encoding_for(destination))?;
    println!("Imported project written to {}", destination.display());
    for (note, count) in imported.report.notes() {
        println!("  left out or changed: {note} ({count}×)");
    }
    Ok(())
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

/// `--connect`'s optional `--token-file FILE` and `--wait SECONDS`, each at most once; `None`
/// for anything else.
fn connect_options(options: &[OsString]) -> Option<(Option<&Path>, Option<u64>)> {
    let (mut token_file, mut wait) = (None, None);
    for pair in options.chunks(2) {
        match pair {
            [flag, path] if flag == "--token-file" && token_file.is_none() => token_file = Some(Path::new(path)),
            [flag, seconds] if flag == "--wait" && wait.is_none() => wait = Some(seconds.to_str()?.trim().parse().ok()?),
            _ => return None,
        }
    }
    Some((token_file, wait))
}

/// Read the explicitly selected port and the credential: from the token file the editor wrote
/// (its in-app chat), or else from the environment the person's MCP client sets. `wait`: how
/// long a reply may take, for an endpoint that holds requests for approval.
fn connect_editor(port: &std::ffi::OsStr, token_file: Option<&Path>, wait: Option<u64>) -> Result<Remote, String> {
    let port = port.to_str().and_then(|port| port.parse().ok()).ok_or("--connect requires a local port number")?;
    let remote = match token_file {
        Some(path) => Remote::from_token_file(port, path)?,
        None => {
            let token = std::env::var(TOKEN_ENV).map_err(|_| format!("Set {TOKEN_ENV} from the editor's Local MCP configuration"))?;
            Remote::new(port, &token)?
        }
    };
    Ok(match wait {
        Some(seconds) => remote.with_wait(seconds),
        None => remote,
    })
}

/// The default snapshot size in pixels.
const SNAPSHOT_SIZE: [u32; 2] = [800, 600];

/// The named view and an optional `--size WIDTHxHEIGHT`; `None` for anything else.
fn snapshot_options(view: &std::ffi::OsStr, options: &[OsString]) -> Option<(pcbcraft_board_3d::NamedView, [u32; 2])> {
    let view = pcbcraft_board_3d::NamedView::from_name(view.to_str()?)?;
    match options {
        [] => Some((view, SNAPSHOT_SIZE)),
        [flag, size] if flag == "--size" => {
            let (width, height) = size.to_str()?.split_once('x')?;
            Some((view, [width.parse().ok()?, height.parse().ok()?]))
        }
        _ => None,
    }
}

/// The final name must stay a single ordinary component when joined to its resolved parent.
fn is_snapshot_filename(name: &OsStr) -> bool {
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(Component::Normal(part)) if part == name)
        && parts.next().is_none()
        && !(cfg!(windows) && name.as_encoded_bytes().contains(&b':'))
}

/// Resolve the directory that would receive the file, including relative components and
/// directory aliases. Use that same resolved parent for creation; do not follow a final link.
fn snapshot_output(output: &Path, source_root: Option<&Path>) -> Result<PathBuf, String> {
    let name = output.file_name().filter(|name| is_snapshot_filename(name)).ok_or("snapshot output must have an ordinary filename")?;
    let Some(root) = source_root else { return Ok(output.to_owned()) };
    let parent = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let resolved = fs::canonicalize(parent).map_err(|error| format!("could not resolve output directory {}: {error}", parent.display()))?;
    let root = fs::canonicalize(root).map_err(|error| format!("could not resolve project folder {}: {error}", root.display()))?;
    if resolved.starts_with(root) {
        return Err(format!("snapshot output must be outside the input project folder: {}", output.display()));
    }
    Ok(resolved.join(name))
}

/// Render the project's board from a no-lock preview and create a new output file without
/// changing the archive or adding files to the input's split project folder.
fn write_snapshot(project: &Path, view: pcbcraft_board_3d::NamedView, size: [u32; 2], output: &Path) -> Result<(), String> {
    pcbcraft_board_3d::render::check_size(size).map_err(|error| error.to_string())?;
    let (opened, folder_root) =
        pcbcraft_storage::preview_with_folder_root(project).map_err(|error| format!("could not open {}: {error}", project.display()))?;
    let destination = snapshot_output(output, folder_root.as_deref())?;
    let target = opened.board_target().ok_or("the project has no addressed board")?;
    let board = opened.board_view(target).ok_or("the project has no addressed board")?;
    let scene = pcbcraft_board_3d::Scene::board(board).map_err(|error| error.to_string())?;
    let png = pcbcraft_board_3d::snapshot(&scene, view, size).and_then(|image| image.to_png()).map_err(|error| error.to_string())?;
    let mut file = fs::File::create_new(destination).map_err(|error| match error.kind() {
        ErrorKind::AlreadyExists => format!("snapshot output already exists: {}", output.display()),
        _ => format!("could not create {}: {error}", output.display()),
    })?;
    file.write_all(&png).map_err(|error| format!("could not write {}: {error}", output.display()))?;
    let nominal = if scene.thickness() == pcbcraft_board_3d::Thickness::NominalFallback { " (thickness nominal)" } else { "" };
    println!("{} view written to {}{nominal}", view.name(), output.display());
    Ok(())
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
        assert_eq!(connect_options(&options(&["--read-only"])), None);
    }

    /// A snapshot takes a named view and an optional size, and refuses anything else.
    #[test]
    fn snapshot_takes_a_named_view_and_an_optional_size() {
        use pcbcraft_board_3d::NamedView;
        assert_eq!(snapshot_options("iso".as_ref(), &[]), Some((NamedView::Iso, SNAPSHOT_SIZE)));
        assert_eq!(snapshot_options("top".as_ref(), &options(&["--size", "320x200"])), Some((NamedView::Top, [320, 200])));
        let bad: [(&str, &[&str]); 6] =
            [("Top", &[]), ("section", &[]), ("top", &["--size"]), ("top", &["--size", "320"]), ("top", &["--size", "ax2"]), ("top", &["-s", "2x2"])];
        for (view, flags) in bad {
            assert_eq!(snapshot_options(view.as_ref(), &options(flags)), None, "{view} {flags:?}");
        }
    }

    /// An extracted Windows leaf may have different path semantics when parsed on its own.
    #[cfg(windows)]
    #[test]
    fn snapshot_filename_requires_a_single_windows_file_component() {
        assert!(is_snapshot_filename(OsStr::new("board.png")));
        for name in ["C:board.png", "board.png:metadata", r"nested\board.png", ".."] {
            assert!(!is_snapshot_filename(OsStr::new(name)), "{name}");
        }
    }

    /// Connect takes a token file and a wait once each.
    #[test]
    fn connect_takes_a_token_file_and_a_wait_once_each() {
        assert_eq!(connect_options(&[]), Some((None, None)));
        let given = options(&["--token-file", "/run/a.token", "--wait", "600"]);
        assert_eq!(connect_options(&given), Some((Some(Path::new("/run/a.token")), Some(600))));
        let reversed = options(&["--wait", "30", "--token-file", "b"]);
        assert_eq!(connect_options(&reversed), Some((Some(Path::new("b")), Some(30))));
        for bad in [&["--token-file"][..], &["--wait", "soon"], &["--wait", "1", "--wait", "2"], &["--token", "abc"], &["--token-file", "a", "extra"]]
        {
            assert_eq!(connect_options(&options(bad)), None, "{bad:?}");
        }
    }
}
