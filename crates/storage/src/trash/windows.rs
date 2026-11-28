//! Windows Recycle Bin adapter that refuses permanent deletion (#630).
//!
//! Windows deletes an item permanently and silently when it can't recycle it, for example on
//! a network drive or UNC path, or when the item is larger than the Recycle Bin allows. A
//! successful exit and a missing source path therefore do not prove a recoverable move.
//!
//! The Shell's `IFileOperation` reports before each delete whether it will recycle the item,
//! and after it whether a Recycle Bin entry was created. Calling it directly from Rust would
//! need `unsafe` COM code, which the workspace forbids, so a small C# helper
//! (`recycle_bin.cs`) runs it inside Windows PowerShell, which every supported Windows ships.

use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

/// C# source compiled by `Add-Type`; it is passed through the environment so that PowerShell's
/// command-line parsing never sees its quotes.
const HELPER: &str = include_str!("recycle_bin.cs");

/// Runs the helper on PowerShell's default single-threaded apartment, which the Shell requires.
const SCRIPT: &str = "$ErrorActionPreference = 'Stop'; Add-Type -TypeDefinition $env:PCBCRAFT_RECYCLE_HELPER; \
     exit [PcbcraftRecycle.Recycler]::Run($env:PCBCRAFT_TRASH_PATH)";

/// Shown when Windows would have deleted the folder permanently; nothing was deleted.
pub(super) const NO_RECYCLE_BIN: &str = "Windows can't move this folder to the Recycle Bin, so nothing was deleted. \
     Network drives and UNC paths have no Recycle Bin, and very large folders can exceed its size limit.";

/// Move the folder at absolute `path` to the Recycle Bin, or fail without deleting it.
///
/// Success means the Shell confirmed the folder's new Recycle Bin entry. Errors:
/// - [`NO_RECYCLE_BIN`] when Windows would delete permanently; the folder is unchanged.
/// - a "did not confirm" error when the Shell failed or created no Recycle Bin entry.
/// - a start or timeout error from the helper process. On timeout the process is killed, so
///   the folder may or may not have moved and must be inspected.
pub(super) fn recycle_directory(path: &Path, timeout: Duration) -> Result<(), String> {
    let mut command = Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("PCBCRAFT_RECYCLE_HELPER", HELPER)
        .env("PCBCRAFT_TRASH_PATH", path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // CREATE_NO_WINDOW: the desktop app has no console, so PowerShell would otherwise flash one.
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    let mut child = command.spawn().map_err(|e| format!("Could not start the Recycle Bin operation: {e}"))?;
    // Drain stderr on its own thread so long PowerShell errors can't fill the pipe and stall the
    // helper until the timeout. The thread ends when the process exits or is killed.
    let reader = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        })
    });
    let status = super::wait_for_child(&mut child, timeout)?;
    let detail = reader.and_then(|reader| reader.join().ok()).unwrap_or_default();
    interpret(status.code(), &short(&detail))
}

/// Keep the first lines of the helper's diagnostics, enough to identify a failure in a notice.
fn short(detail: &str) -> String {
    detail.trim().lines().take(3).collect::<Vec<_>>().join(" ").chars().take(400).collect()
}

/// Map the helper's exit code to the adapter result; see `recycle_bin.cs` for the codes.
fn interpret(code: Option<i32>, detail: &str) -> Result<(), String> {
    match code {
        Some(0) => Ok(()),
        Some(3) => Err(NO_RECYCLE_BIN.into()),
        Some(4) => Err(format!("Windows did not confirm the move to the Recycle Bin ({detail}); inspect the folder before retrying.")),
        _ => Err(format!("The Recycle Bin operation could not run; the folder was not moved. {detail}").trim_end().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each helper outcome maps to the documented result, and only exit 0 counts as success.
    #[test]
    fn helper_exit_codes_map_to_results() {
        assert_eq!(interpret(Some(0), ""), Ok(()));
        assert_eq!(interpret(Some(3), "flags=0x202"), Err(NO_RECYCLE_BIN.into()));
        assert!(interpret(Some(4), "failure=0x80070005").unwrap_err().contains("did not confirm"));
        assert!(interpret(Some(1), "Add-Type failed").unwrap_err().contains("could not run"));
        assert!(interpret(None, "").is_err());
    }

    /// Create a disposable folder with a nested record, like a staged library folder.
    fn disposable(root: &Path, name: &str) -> std::path::PathBuf {
        let folder = root.join(name);
        std::fs::create_dir_all(folder.join("parts")).unwrap();
        std::fs::write(folder.join("library.json"), "{}").unwrap();
        std::fs::write(folder.join("parts").join("x-r1.json"), "{}").unwrap();
        folder
    }

    /// A local folder goes to the real Recycle Bin. Run on demand only, because it adds an
    /// entry to the developer's Recycle Bin: `cargo test -p pcbcraft-storage -- --ignored recycle`.
    #[test]
    #[ignore = "adds an entry to the real Recycle Bin"]
    fn local_folder_is_recycled() {
        let temp = tempfile::tempdir().unwrap();
        let folder = disposable(temp.path(), "pcbcraft-recycle-test");
        assert_eq!(recycle_directory(&folder, Duration::from_secs(30)), Ok(()));
        assert!(!folder.exists());
    }

    /// The same folder reached through the administrative UNC share has no Recycle Bin, so it
    /// must be kept byte for byte. Needs the `C$` share, which requires an administrator.
    #[test]
    #[ignore = "requires the local administrative share \\\\localhost\\C$"]
    fn unc_folder_is_kept() {
        let temp = tempfile::tempdir().unwrap();
        let folder = disposable(temp.path(), "pcbcraft-recycle-test");
        let local = folder.to_str().unwrap();
        let unc = format!(r"\\localhost\{}${}", &local[..1], &local[2..]);
        assert_eq!(recycle_directory(Path::new(&unc), Duration::from_secs(30)), Err(NO_RECYCLE_BIN.into()));
        assert_eq!(std::fs::read_to_string(folder.join("parts").join("x-r1.json")).unwrap(), "{}");
    }
}
