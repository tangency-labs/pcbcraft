//! Pack a small AppDir with the real packager, then read and start the image the way Linux
//! desktop launchers do.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
#![allow(clippy::unwrap_used)]

use std::{
    fs::{self, Permissions},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};

const PACKAGER: &str = env!("CARGO_BIN_EXE_pcbcraft-appimage");
/// The SquashFS compression ID of zlib, the one method every SquashFS reader must support.
const ZLIB: u16 = 1;

/// Build an AppDir whose AppRun reports how it was started, and pack it into `image`. The
/// identity that the runtime offers for an in-place update goes to standard error.
fn pack(work: &Path) -> PathBuf {
    let appdir = work.join("Sample.AppDir");
    fs::create_dir_all(appdir.join("usr/share")).unwrap();
    fs::write(appdir.join("usr/share/notice.txt"), "notice ".repeat(4096)).unwrap();
    fs::write(
        appdir.join("AppRun"),
        "#!/bin/sh\nprintf '%s|%s|' \"$APPIMAGE\" \"$*\"\ncat \"$APPDIR/usr/share/notice.txt\"\nprintf '%s' \"$PCBCRAFT_APPIMAGE_INODE\" >&2\n",
    )
    .unwrap();
    fs::set_permissions(appdir.join("AppRun"), Permissions::from_mode(0o755)).unwrap();
    let image = work.join("sample.AppImage");
    let packed = Command::new(PACKAGER).arg("pack").arg(&appdir).arg(&image).output().unwrap();
    assert!(packed.status.success(), "{}", String::from_utf8_lossy(&packed.stderr));
    fs::canonicalize(image).unwrap()
}

/// Copy the runtime of `image` with the type marker cleared, as AppImageLauncher does.
fn runtime_copy(work: &Path, image: &Path) -> PathBuf {
    let bytes = fs::read(image).unwrap();
    let mut runtime = bytes[..payload_offset(&bytes)].to_vec();
    runtime[8..11].fill(0);
    let copy = work.join("runtime-copy");
    fs::write(&copy, runtime).unwrap();
    fs::set_permissions(&copy, Permissions::from_mode(0o755)).unwrap();
    copy
}

/// The payload starts after the ELF section table, where AppImage tools look for it.
fn payload_offset(image: &[u8]) -> usize {
    let section_offset = u64::from_le_bytes(image[40..48].try_into().unwrap());
    let entry_size = u64::from(u16::from_le_bytes(image[58..60].try_into().unwrap()));
    let count = u64::from(u16::from_le_bytes(image[60..62].try_into().unwrap()));
    usize::try_from(section_offset + entry_size * count).unwrap()
}

/// Run `program` with its temporary files kept inside the test folder, and with an update
/// identity left over from another session.
fn run(program: &Path, work: &Path, target: Option<&Path>, args: &[&str]) -> Output {
    let mut command = Command::new(program);
    command.args(args).env("TMPDIR", work).env_remove("TARGET_APPIMAGE").env("PCBCRAFT_APPIMAGE_INODE", "stale");
    if let Some(target) = target {
        command.env("TARGET_APPIMAGE", target);
    }
    command.output().unwrap()
}

#[test]
fn the_payload_uses_the_compression_every_squashfs_reader_supports() {
    let work = tempfile::tempdir().unwrap();
    let image = fs::read(pack(work.path())).unwrap();
    let superblock = &image[payload_offset(&image)..];
    assert_eq!(&superblock[..4], b"hsqs");
    assert_eq!(u16::from_le_bytes(superblock[20..22].try_into().unwrap()), ZLIB, "SquashFS compression ID");
}

#[test]
fn the_image_starts_its_own_payload() {
    let work = tempfile::tempdir().unwrap();
    let image = pack(work.path());
    let output = run(&image, work.path(), None, &["--cli", "--version"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let expected = format!("{}|--cli --version|{}", image.display(), "notice ".repeat(4096));
    assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
    // A started image names its own file for an in-place update.
    let metadata = fs::metadata(&image).unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stderr), format!("{}:{}", metadata.dev(), metadata.ino()));

    // An image that carries its own marker ignores a variable left over from another launch.
    let output = run(&image, work.path(), Some(&work.path().join("missing.AppImage")), &["--cli", "--version"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
}

/// AppImageLauncher starts a copy of the runtime with the type marker cleared and names the
/// image in `TARGET_APPIMAGE`.
#[test]
fn a_runtime_copy_starts_the_image_named_by_the_launcher() {
    let work = tempfile::tempdir().unwrap();
    let image = pack(work.path());
    let bytes = fs::read(&image).unwrap();
    let copy = runtime_copy(work.path(), &image);

    let output = run(&copy, work.path(), Some(&image), &["--cli", "--version"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let expected = format!("{}|--cli --version|{}", image.display(), "notice ".repeat(4096));
    assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
    // The copy does not run the image as its own program, so it offers no in-place update of it.
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");

    let offset = run(&copy, work.path(), Some(&image), &["--appimage-offset"]);
    assert!(offset.status.success(), "{}", String::from_utf8_lossy(&offset.stderr));
    assert_eq!(String::from_utf8_lossy(&offset.stdout).trim(), payload_offset(&bytes).to_string());
}

/// A launcher may name the image through a link or a relative path. The application still
/// receives the absolute path of the image file, which in-place update needs to replace it.
#[test]
fn a_runtime_copy_reports_the_absolute_path_of_the_image_file() {
    let work = tempfile::tempdir().unwrap();
    let image = pack(work.path());
    let copy = runtime_copy(work.path(), &image);
    std::os::unix::fs::symlink(&image, work.path().join("link.AppImage")).unwrap();
    let expected = format!("{}|--version|{}", image.display(), "notice ".repeat(4096));
    for spelling in ["sample.AppImage", "link.AppImage"] {
        let started = Command::new(&copy)
            .arg("--version")
            .current_dir(work.path())
            .env("TMPDIR", work.path())
            .env("TARGET_APPIMAGE", spelling)
            .output()
            .unwrap();
        assert!(started.status.success(), "{spelling}: {}", String::from_utf8_lossy(&started.stderr));
        assert_eq!(String::from_utf8_lossy(&started.stdout), expected, "{spelling}");
    }
}

#[test]
fn a_runtime_copy_refuses_a_target_that_is_not_an_appimage() {
    let work = tempfile::tempdir().unwrap();
    let image = pack(work.path());
    let copy = runtime_copy(work.path(), &image);

    let output = run(&copy, work.path(), Some(&copy), &[]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("TARGET_APPIMAGE does not name an AppImage"));
}
