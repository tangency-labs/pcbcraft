//! Shared platform trash adapter for confirmed native folder operations.

use std::{fs, path::Path};

#[cfg(target_os = "windows")]
mod windows;

/// How long the platform trash service may take before the operation is abandoned.
#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "macos", target_os = "windows"))]
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Move a folder through the platform trash service with no permanent-delete fallback.
///
/// Success means the folder is gone from `root` and the platform reported a trash move. On
/// Windows that report is the Shell's confirmation of a Recycle Bin entry; where Windows would
/// delete permanently instead (network drives, UNC paths, folders over the size limit), the
/// folder is kept and an error is returned without deleting anything.
pub(crate) fn directory(root: &Path) -> Result<(), String> {
    let path = if root.is_absolute() { root.to_path_buf() } else { std::env::current_dir().map_err(|e| e.to_string())?.join(root) };
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    let mut command = {
        let mut command = std::process::Command::new("gio");
        command.arg("trash").arg("--").arg(&path);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("osascript");
        command.args(["-e", "on run argv\ntell application \"Finder\" to delete (POSIX file (item 1 of argv) as alias)\nend run", "--"]).arg(&path);
        command
    };
    #[cfg(target_os = "windows")]
    let reported = windows::recycle_directory(&path, TIMEOUT).map(|()| true)?;
    #[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "macos"))]
    let reported = wait_for_trash(&mut command, TIMEOUT)?.success();
    #[cfg(not(any(target_os = "linux", target_os = "freebsd", target_os = "macos", target_os = "windows")))]
    return Err(format!("System trash is unavailable for {}", path.display()));
    #[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "macos", target_os = "windows"))]
    if reported && fs::symlink_metadata(root).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        Ok(())
    } else {
        Err("System trash did not move the folder; inspect it before retrying.".into())
    }
}

/// Bound the platform trash subprocess so an unavailable desktop service cannot hold the
/// operation slot indefinitely. Filesystem reads/renames remain native blocking worker I/O.
#[cfg(unix)]
pub(crate) fn wait_for_trash(command: &mut std::process::Command, timeout: std::time::Duration) -> Result<std::process::ExitStatus, String> {
    let mut child = command.spawn().map_err(|e| format!("Could not start system trash: {e}"))?;
    wait_for_child(&mut child, timeout)
}

/// Wait up to `timeout` for a started trash subprocess. On timeout or a failed status check the
/// process is killed and reaped, and the error says the folder must be inspected, because the
/// platform may have moved it before the process ended.
#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "macos", target_os = "windows"))]
fn wait_for_child(child: &mut std::process::Child, timeout: std::time::Duration) -> Result<std::process::ExitStatus, String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(20)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match result {
                    Err(error) => format!("Could not inspect system trash: {error}"),
                    _ => "System trash timed out; inspect the folder before retrying.".into(),
                });
            }
        }
    }
}

#[cfg(all(test, unix))]
mod trash_process_tests {
    /// A stalled trash subprocess is terminated without ever applying a permanent-delete fallback.
    #[test]
    fn stalled_trash_process_times_out() {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "exec sleep 5"]);
        assert!(super::wait_for_trash(&mut command, std::time::Duration::from_millis(20)).unwrap_err().contains("timed out"));
    }
}
