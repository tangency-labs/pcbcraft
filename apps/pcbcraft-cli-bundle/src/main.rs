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

    /// Drain terminal output before exiting. Console input can still be blocked after the
    /// child has exited, so never wait for its reader or consume input for non-MCP commands.
    pub(super) fn launch(mut editor: Command) -> io::Result<()> {
        let mut child = editor.stdin(handle(io::stdin())).stdout(handle(io::stdout())).stderr(handle(io::stderr())).spawn()?;
        if let Some(mut input) = child.stdin.take()
            && std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("mcp"))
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
