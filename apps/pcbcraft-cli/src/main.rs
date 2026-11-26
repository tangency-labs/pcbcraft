//! PCBCraft without a window. `pcbcraft-cli mcp` serves MCP on stdin and stdout.

use std::{ffi::OsString, path::Path, process::ExitCode};

use pcbcraft_engine::SessionScope;
use pcbcraft_mcp::{
    Backend, Headless, Server,
    live::{Remote, TOKEN_ENV},
};

const USAGE: &str = "Usage: pcbcraft-cli mcp [--read-only] [--project FILE_OR_FOLDER]
       pcbcraft-cli mcp --connect PORT [--token-file FILE] [--wait SECONDS]
                        Serve MCP on stdin and stdout. --read-only applies only to headless sessions.
                        --connect reads the editor's credential from
                        --token-file, or else from PCBCRAFT_CONTROL_TOKEN.
       pcbcraft-cli preroute-check --project FILE_OR_FOLDER [--board UUID] [--grid-nm NM]
                        Run read-only pre-route checks on a saved project; exits 0 when clean
                        and 1 when findings are reported.
       pcbcraft-cli convert SOURCE DESTINATION
                        Convert a previous split project to a new destination. A .pc destination
                        creates a ZIP package; other names create a new project folder.
       pcbcraft-cli --help, -h
                        Print this usage information.
       pcbcraft-cli --version";

/// Dispatch the CLI and report file or server errors on stderr.
fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [command, options @ ..] if command == "preroute-check" => {
            return run_preroute_check_cli(options);
        }
        [command, source, destination] if command == "convert" => {
            let destination = Path::new(destination);
            let encoding = if destination.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pc")) {
                pcbcraft_engine::persistence::Encoding::Zip
            } else {
                pcbcraft_engine::persistence::Encoding::Json
            };
            pcbcraft_storage::conversion::convert(Path::new(source), destination, encoding).map(|()| {
                println!("Converted project written to {}", destination.display());
            })
        }
        [command, flag, port, options @ ..] if command == "mcp" && flag == "--connect" => match connect_options(options) {
            Some((token_file, wait)) => connect_editor(port, token_file, wait).and_then(|backend| serve(Box::new(backend))),
            None => Err(format!("unrecognized --connect options\n{USAGE}")),
        },
        [command, options @ ..] if command == "mcp" => {
            let Some((scope, path)) = headless_options(options) else {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            };
            let project = path.map(|path| load_project(path, scope)).transpose();
            project.and_then(|project| serve(Box::new(Headless::with_scope(scope, project))))
        }
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        [flag] if flag == "--version" => {
            println!("pcbcraft-cli {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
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

/// Serve the selected backend on stdio.
fn serve(backend: Box<dyn Backend>) -> Result<(), String> {
    Server::new(backend).serve(std::io::stdin().lock(), std::io::stdout().lock()).map_err(|error| error.to_string())
}

/// Parsed options for `pcbcraft-cli preroute-check`.
struct PrerouteOptions<'a> {
    project: &'a Path,
    board: Option<&'a str>,
    grid_nm: Option<i64>,
}

/// Parse `preroute-check` CLI flags (`--project` required, optional `--board` and `--grid-nm`).
fn preroute_options(mut options: &[OsString]) -> Option<PrerouteOptions<'_>> {
    let (mut project, mut board, mut grid_nm) = (None, None, None);
    while let Some((flag, rest)) = options.split_first() {
        match (flag, rest) {
            (flag, [value, tail @ ..]) if flag == "--project" && project.is_none() => {
                project = Some(Path::new(value));
                options = tail;
            }
            (flag, [value, tail @ ..]) if flag == "--board" && board.is_none() => {
                board = Some(value.to_str()?);
                options = tail;
            }
            (flag, [value, tail @ ..]) if flag == "--grid-nm" && grid_nm.is_none() => {
                let parsed: i64 = value.to_str()?.trim().parse().ok()?;
                if parsed <= 0 {
                    return None;
                }
                grid_nm = Some(parsed);
                options = tail;
            }
            _ => return None,
        }
    }
    Some(PrerouteOptions { project: project?, board, grid_nm })
}

/// Execute `pcbcraft-cli preroute-check` read-only and return exit code 0 (clean), 1 (findings)
/// or 2 (usage/load error).
fn execute_preroute_check(options: &[OsString]) -> (ExitCode, Result<String, String>) {
    let Some(parsed) = preroute_options(options) else {
        return (ExitCode::from(2), Err(USAGE.to_owned()));
    };
    let project = match load_project(parsed.project, SessionScope::ReadOnly) {
        Ok(project) => project,
        Err(error) => return (ExitCode::from(2), Err(error)),
    };
    let mut session = pcbcraft_engine::Session::with_scope(SessionScope::ReadOnly);
    session.open_snapshot(project);
    let report = match session.preroute_check(parsed.board, None, parsed.grid_nm) {
        Ok(report) => report,
        Err(error) => return (ExitCode::from(2), Err(error.to_string())),
    };
    let code = if report.is_clean() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    match report.to_json_pretty() {
        Ok(text) => (code, Ok(text)),
        Err(error) => (ExitCode::from(2), Err(error.to_string())),
    }
}

/// Print the `preroute-check` JSON report or error and return its process exit code.
fn run_preroute_check_cli(options: &[OsString]) -> ExitCode {
    let (code, output) = execute_preroute_check(options);
    match output {
        Ok(text) => println!("{text}"),
        Err(error) => eprintln!("pcbcraft-cli: {error}"),
    }
    code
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

    /// Clean boards exit 0 with zero findings through `pcbcraft-cli preroute-check`, while a
    /// board missing an outline exits 1 with its error count reported.
    #[test]
    fn precheck_clean_board_zero_findings() {
        let dir = tempfile::tempdir().unwrap();
        let missing_outline_path = dir.path().join("no-outline.pc");
        let clean_path = dir.path().join("clean.pc");

        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &r#"{"name":"CLI Precheck","create_board":true}"#.parse().unwrap()).unwrap();
        let rev = session.revision();
        session
            .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &format!(r#"{{"copper_layers":2,"expected_revision":{rev}}}"#).parse().unwrap())
            .unwrap();

        // Save board without outline -> CLI must exit 1 with 1 error finding.
        let bytes_no_outline = pcbcraft_engine::persistence::encode_packed(session.snapshot().unwrap()).unwrap();
        std::fs::write(&missing_outline_path, bytes_no_outline).unwrap();
        let (fail_code, fail_out) = execute_preroute_check(&options(&["--project", missing_outline_path.to_str().unwrap()]));
        assert_eq!(fail_code, ExitCode::FAILURE);
        let fail_text = fail_out.unwrap();
        assert!(fail_text.contains("\"error\": 1"), "{fail_text}");
        assert!(fail_text.contains("\"warning\": 0"), "{fail_text}");
        assert!(fail_text.contains("\"info\": 0"), "{fail_text}");
        assert!(fail_text.contains("\"total\": 1"), "{fail_text}");
        assert!(fail_text.contains("\"rule_id\": \"board.no_outline\""), "{fail_text}");

        // Add closed board outline via shared command -> CLI must exit 0 with 0 findings.
        let project = session.project().unwrap();
        let target = project.board_target().unwrap();
        let outline = project
            .board_view(target)
            .unwrap()
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
            .unwrap()
            .id;
        let rev = session.revision();
        let draw_params = format!(
            concat!(
                r#"{{"board":"{board}","layer":"{outline}","closed":true,"expected_revision":{rev},"#,
                r#""points":[{{"x_nm":-10000000,"y_nm":-10000000}},{{"x_nm":10000000,"y_nm":-10000000}},"#,
                r#"{{"x_nm":10000000,"y_nm":10000000}},{{"x_nm":-10000000,"y_nm":10000000}}]}}"#,
            ),
            board = target.board,
            outline = outline,
            rev = rev,
        );
        session.apply(pcbcraft_engine::ADD_DRAWING, &draw_params.parse().unwrap()).unwrap();
        let bytes_clean = pcbcraft_engine::persistence::encode_packed(session.snapshot().unwrap()).unwrap();
        std::fs::write(&clean_path, bytes_clean).unwrap();
        let (ok_code, ok_out) = execute_preroute_check(&options(&["--project", clean_path.to_str().unwrap()]));
        assert_eq!(ok_code, ExitCode::SUCCESS);
        let ok_text = ok_out.unwrap();
        assert!(ok_text.contains("\"error\": 0"), "{ok_text}");
        assert!(ok_text.contains("\"warning\": 0"), "{ok_text}");
        assert!(ok_text.contains("\"info\": 0"), "{ok_text}");
        assert!(ok_text.contains("\"total\": 0"), "{ok_text}");
    }
}
