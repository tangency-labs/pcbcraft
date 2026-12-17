//! Run the actual launcher with captured handles, including the Windows GUI executable.
//! Invalid usage must finish before native-window initialization on every desktop platform.
#![allow(clippy::unwrap_used)]

use std::{
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// Help is command output. Diagnostics must not mix with it or start the editor.
#[test]
fn help_describes_diagnostic_destinations() {
    let output = Command::new(env!("CARGO_BIN_EXE_pcbcraft")).arg("--help").env("PCBCRAFT_LOG_STDERR", "trace").output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("--log-level") && help.contains("--log-file") && help.contains("warn, info, debug, trace"));
}

/// Piped stderr remains observable even for Windows' release GUI subsystem. Keep the
/// test bounded if a regression starts the event loop instead of rejecting the arguments.
#[test]
fn usage_errors_exit_before_opening_a_window() {
    for args in [vec!["--log-level", "invalid"], vec!["--log-file"], vec!["first project.pc", "second.pc"], vec!["--live-mcp-connection-file"]] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pcbcraft"))
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                assert!(Instant::now() < deadline, "usage error did not exit before window initialization");
            }
            thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert_eq!(
            String::from_utf8(output.stderr).unwrap().trim_end(),
            "Usage: pcbcraft [--log-level LEVEL] [--log-file LEVEL] [--live-mcp-connection-file FILE] [PROJECT]"
        );
    }
}
