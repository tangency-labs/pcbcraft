//! The installed CLI runs the adjacent editor in headless mode, independent of PATH and cwd.
use std::{env, io, process::Command};

/// Keep the case of the signed macOS executable even on a case-sensitive volume.
fn main() -> io::Result<()> {
    let sibling = if cfg!(target_os = "macos") {
        "PCBCraft"
    } else if cfg!(windows) {
        "pcbcraft.exe"
    } else {
        "pcbcraft"
    };
    let mut editor = Command::new(env::current_exe()?.with_file_name(sibling));
    editor.arg("--cli").args(env::args_os().skip(1));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Keep the original PID for cancellation and deliver signals and exit status directly.
        Err(editor.exec())
    }
    #[cfg(windows)]
    {
        windows::launch(editor)
    }
    #[cfg(not(any(unix, windows)))]
    std::process::exit(editor.status()?.code().unwrap_or(1))
}

/// Only MCP sessions consume console input. Accepting a recovery entry starts one too.
#[cfg(any(windows, test))]
fn reads_console(mut args: impl Iterator<Item = std::ffi::OsString>) -> bool {
    match args.next().as_deref() {
        Some(command) if command == "mcp" => true,
        Some(command) if command == "recovery" => {
            args.next().is_some_and(|action| action == "accept") && args.next().is_some() && args.next().is_none()
        }
        _ => false,
    }
}

#[test]
fn console_input_is_reserved_for_servers() {
    let reads = |args: &str| reads_console(args.split_whitespace().map(Into::into));
    assert!(reads("recovery accept id"));
    assert!(reads("mcp --recovery"));
    assert!(reads("mcp --connect 1234"));
    for command in ["recovery list", "recovery accept", "recovery discard id", "snapshot", "--help"] {
        assert!(!reads(command));
    }
}

/// A Windows GUI process can inherit redirected handles, but has no console for terminal I/O.
#[cfg(windows)]
mod windows {
    use std::{
        io::{self, IsTerminal},
        process::{Command, Stdio},
        thread,
    };

    /// Leave files and MCP pipes directly connected. Bridge only handles backed by a console.
    fn handle(stream: impl IsTerminal) -> Stdio {
        if stream.is_terminal() { Stdio::piped() } else { Stdio::inherit() }
    }

    /// Join the job before spawning so even immediate cancellation covers the child.
    /// The anonymous job handle is non-inheritable. Only process teardown must close it,
    /// since dropping it earlier would also terminate this launcher and lose its exit code.
    fn bind_lifetime() -> io::Result<()> {
        let mut limits = win32job::ExtendedLimitInfo::default();
        limits.limit_kill_on_job_close();
        let job = win32job::Job::create_with_limit_info(&limits).map_err(io::Error::from)?;
        job.assign_current_process().map_err(io::Error::from)?;
        let _ = job.into_handle();
        Ok(())
    }

    /// Drain terminal output before exiting. Console input can still be blocked after the
    /// child has exited, so never wait for its reader or consume input for non-MCP commands.
    pub(super) fn launch(mut editor: Command) -> io::Result<()> {
        // A supervisor can prohibit nested jobs. Never silently launch an orphanable editor.
        if let Err(error) = bind_lifetime() {
            eprintln!("Cannot supervise the bundled CLI ({error}). Use the standalone Windows -cli.zip in restricted environments.");
            std::process::exit(1);
        }
        let mut child = editor.stdin(handle(io::stdin())).stdout(handle(io::stdout())).stderr(handle(io::stderr())).spawn()?;
        if let Some(mut input) = child.stdin.take()
            && super::reads_console(std::env::args_os().skip(1))
        {
            thread::spawn(move || io::copy(&mut io::stdin(), &mut input));
        }
        let stdout = child.stdout.take().map(|mut out| thread::spawn(move || io::copy(&mut out, &mut io::stdout())));
        let stderr = child.stderr.take().map(|mut err| thread::spawn(move || io::copy(&mut err, &mut io::stderr())));
        let status = child.wait()?;
        for reader in [stdout, stderr].into_iter().flatten() {
            reader.join().map_err(|_| io::Error::other("CLI output reader failed"))??;
        }
        std::process::exit(status.code().unwrap_or(1))
    }
}
