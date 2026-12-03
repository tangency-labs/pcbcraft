//! Private connection descriptor for an explicitly launched desktop endpoint.

use std::{io, path::Path};

/// Publish the complete descriptor at a new path. The caller chooses a private
/// directory. The endpoint owns the published path and unlinks it on revocation.
pub(super) fn publish(path: &Path, port: u16, token: &str) -> io::Result<tempfile::TempPath> {
    let path = std::path::absolute(path)?;
    let parent = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "connection file needs a parent directory"))?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".pcbcraft-mcp-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o600));
    }
    let mut staged = builder.tempfile_in(parent)?;
    #[cfg(windows)]
    restrict_to_user(staged.path())?;

    serde_json::to_writer(staged.as_file_mut(), &serde_json::json!({"port": port, "token": token}))?;
    staged.as_file().sync_all()?;
    staged.persist_noclobber(&path).map_err(|error| error.error)?;
    tempfile::TempPath::try_from_path(path)
}

/// How long `icacls` may take. It finishes at once, but on some computers security software
/// leaves the new process suspended, and waiting without a limit would freeze the window.
#[cfg(windows)]
const ICACLS_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Windows: drop the file's inherited entries and grant only the current user full access, with
/// the system's own `icacls`. Restrict the empty file before writing any credential.
#[cfg(windows)]
pub(crate) fn restrict_to_user(path: &std::path::Path) -> std::io::Result<()> {
    use std::{io::Error, os::windows::process::CommandExt};
    let user = std::env::var("USERNAME").map_err(|_| Error::other("USERNAME is not set"))?;
    let who = match std::env::var("USERDOMAIN").ok().filter(|domain| !domain.is_empty()) {
        Some(domain) => format!("{domain}\\{user}"),
        None => user,
    };
    let system = std::env::var_os("SystemRoot").ok_or_else(|| Error::other("SystemRoot is not set"))?;
    let icacls = std::path::Path::new(&system).join("System32").join("icacls.exe");
    let mut child = std::process::Command::new(icacls)
        .arg(path)
        .args(["/inheritance:r", "/grant:r", &format!("{who}:F")])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(_) => return Err(Error::other(format!("icacls could not restrict {}", path.display()))),
            None if start.elapsed() >= ICACLS_LIMIT => {
                let _ = child.kill();
                return Err(Error::new(std::io::ErrorKind::TimedOut, "icacls did not finish in time"));
            }
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
}
