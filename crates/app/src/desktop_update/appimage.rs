//! Replace a running AppImage by atomically renaming a verified image beside it.

use std::{
    fs::{self, File, Metadata, Permissions},
    io::{Read, Seek, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Debug, Clone)]
pub(super) struct Target {
    path: PathBuf,
    original: Identity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
    size: u64,
    mtime: i64,
    mtime_ns: i64,
}

impl Identity {
    /// Capture file identity and metadata used to reject a stale replacement.
    fn from(metadata: &Metadata) -> Self {
        Self { device: metadata.dev(), inode: metadata.ino(), size: metadata.len(), mtime: metadata.mtime(), mtime_ns: metadata.mtime_nsec() }
    }
}

impl Target {
    /// Identify the original launcher image, with an inode check against the running AppDir.
    pub(super) fn running() -> Option<Self> {
        let appdir = PathBuf::from(std::env::var_os("APPDIR")?);
        if !same_file(&appdir.join("usr/bin/pcbcraft"), &std::env::current_exe().ok()?).ok()? {
            return None;
        }
        let path = PathBuf::from(std::env::var_os("APPIMAGE")?);
        if !path.is_absolute() {
            return None;
        }
        // Keep the resolved directory and the leaf separately. A replaced symlink at the
        // leaf must fail the identity check rather than redirect where we write.
        let path = path.parent()?.canonicalize().ok()?.join(path.file_name()?);
        let target = Self::inspect(path).ok()?;
        let inode = std::env::var("PCBCRAFT_APPIMAGE_INODE").ok()?;
        (inode == format!("{}:{}", target.original.device, target.original.inode)).then_some(target)
    }

    /// The image's absolute path, with its folder resolved.
    #[cfg(not(test))]
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Accept only regular, executable type 2 AppImages at the replacement path.
    fn inspect(path: PathBuf) -> Result<Self, String> {
        let metadata = fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
            return Err("The AppImage is not a regular executable file.".to_owned());
        }
        verify_header(&mut File::open(&path).map_err(|error| error.to_string())?)?;
        Ok(Self { path, original: Identity::from(&metadata) })
    }

    /// Stage in the target directory so the verified image can be renamed atomically.
    pub(super) fn stage(&self) -> Result<NamedTempFile, String> {
        let parent = self.path.parent().ok_or("The AppImage has no parent directory.")?;
        tempfile::Builder::new()
            .prefix(".pcbcraft-update-")
            .tempfile_in(parent)
            .map_err(|error| format!("Could not stage the update beside the AppImage: {error}"))
    }

    /// Recheck identity under a lock and replace only after verification and file sync.
    pub(super) fn replace(self, mut staged: NamedTempFile) -> Result<PathBuf, String> {
        staged.as_file_mut().flush().map_err(|error| error.to_string())?;
        staged.as_file_mut().rewind().map_err(|error| error.to_string())?;
        verify_header(staged.as_file_mut())?;

        let current = File::open(&self.path).map_err(|error| error.to_string())?;
        current.try_lock().map_err(|error| format!("Could not lock the current AppImage: {error}"))?;
        let metadata = fs::symlink_metadata(&self.path).map_err(|error| error.to_string())?;
        if !metadata.is_file()
            || Identity::from(&metadata) != self.original
            || Identity::from(&current.metadata().map_err(|error| error.to_string())?) != self.original
        {
            return Err("The AppImage changed while the update was downloading. Reopen PCBcraft before retrying.".to_owned());
        }
        let mode = metadata.permissions().mode() & 0o777;
        staged.as_file().set_permissions(Permissions::from_mode(mode)).map_err(|error| error.to_string())?;
        staged.as_file().sync_all().map_err(|error| error.to_string())?;
        staged.persist(&self.path).map_err(|error| format!("Could not replace the AppImage: {}", error.error))?;
        Ok(self.path)
    }
}

/// Compare device and inode for two paths that may spell the same running executable.
fn same_file(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (a, b) = (fs::metadata(a)?, fs::metadata(b)?);
    Ok(a.dev() == b.dev() && a.ino() == b.ino())
}

/// Require the ELF signature and type 2 AppImage marker.
fn verify_header(file: &mut File) -> Result<(), String> {
    let mut header = [0; 11];
    file.read_exact(&mut header).map_err(|error| format!("Could not read the AppImage header: {error}"))?;
    if !header.starts_with(b"\x7fELF") || !header.ends_with(b"AI\x02") {
        return Err("The package is not a type 2 AppImage.".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &[u8] = b"\x7fELF\x02\x01\x01\x00AI\x02";

    fn image(dir: &Path, name: &str, data: &[u8]) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, [HEADER, data].concat()).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn replaces_the_image_and_keeps_its_name_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = image(dir.path(), "PCBcraft.AppImage", b"before");
        let target = Target::inspect(path.clone()).unwrap();
        let concurrent = target.clone();
        let mut staged = target.stage().unwrap();
        let mut competing = concurrent.stage().unwrap();
        staged.write_all(&[HEADER, b"after"].concat()).unwrap();
        competing.write_all(&[HEADER, b"competing"].concat()).unwrap();
        assert_eq!(target.replace(staged).unwrap(), path);
        assert!(concurrent.replace(competing).is_err());
        assert_eq!(fs::read(&path).unwrap(), [HEADER, b"after"].concat());
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn preserves_the_image_if_staging_is_invalid_or_the_path_becomes_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let path = image(dir.path(), "PCBCraft.AppImage", b"before");
        let target = Target::inspect(path.clone()).unwrap();
        let mut staged = target.stage().unwrap();
        staged.write_all(b"wrong package").unwrap();
        assert!(target.clone().replace(staged).is_err());
        assert_eq!(fs::read(&path).unwrap(), [HEADER, b"before"].concat());

        let moved = dir.path().join("moved");
        fs::rename(&path, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &path).unwrap();
        let mut staged = target.stage().unwrap();
        staged.write_all(&[HEADER, b"after"].concat()).unwrap();
        assert!(target.replace(staged).is_err());
        assert_eq!(fs::read(&moved).unwrap(), [HEADER, b"before"].concat());
        assert!(path.is_symlink());
    }
}
