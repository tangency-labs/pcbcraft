use super::*;
use pcbcraft_engine::{ADD_DRAWING, INITIALIZE_BOARD_SETUP, SET_OUTPUT_RECIPE, Session, board::setup::LayerPurpose};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs};
use uuid::Uuid;

#[cfg(target_os = "linux")]
use {
    super::{
        native::{MANIFEST, populate, publish_with, rename_package_at, xattr_requires_preservation},
        staging::{DirMount, Stage},
    },
    pcbcraft_engine::{
        ADD_TRACKS,
        board::{drc::CompletedCheck, fabrication::DrcFreshness},
    },
    rustix::{
        fs::{XattrFlags, fstat, llistxattr, llistxattr_query, lremovexattr, lsetxattr},
        io::Errno,
    },
    std::{
        env,
        ffi::OsStr,
        fs::File,
        io,
        os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    },
};

#[cfg(target_os = "linux")]
mod live_writer;

const RECIPE: Uuid = Uuid::from_u128(7);
#[cfg(target_os = "linux")]
const COLLABORATIVE_UMASK_PROBE: &str = "PCBCRAFT_FAB_TEST_COLLABORATIVE_UMASK";

/// Create an owner-only scratch parent so positive tests do not depend on the runner's umask.
#[cfg(target_os = "linux")]
fn private_parent() -> io::Result<tempfile::TempDir> {
    let dir = tempfile::Builder::new().permissions(fs::Permissions::from_mode(0o700)).tempdir()?;
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    isolate_test_parent(dir.path())?;
    Ok(dir)
}

#[cfg(target_os = "linux")]
/// Remove inherited ACL state from a temporary parent; tolerate unsupported attributes and
/// propagate unexpected filesystem errors.
pub(crate) fn isolate_test_parent(path: &Path) -> io::Result<()> {
    match lremovexattr(path, ACL) {
        Ok(()) | Err(Errno::NODATA) => {}
        Err(Errno::NOTSUP) => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    let mut names = vec![0_u8; llistxattr_query(path)?];
    if !names.is_empty() {
        let used = llistxattr(path, names.as_mut_slice())?;
        assert!(!names[..used].split(|byte| *byte == 0).any(|name| name == ACL.as_bytes()));
    }
    Ok(())
}

/// Build the package fixture's board through shared commands and return its recipe content.
fn fixture(drill: bool) -> (Session, Value) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let layers = project.board_view(target).unwrap().layers();
    let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let copper = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    let point = |x, y| json!({"x_nm":x,"y_nm":y});
    session
        .apply(
            ADD_DRAWING,
            &json!({"layer":outline,"points":[point(0,0),point(8_000_000,0),point(8_000_000,6_000_000),point(0,6_000_000)],
                "closed":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    let content = json!({"board":target.board,"name":"Package fixture","units":"mm","file_stem":"proto",
        "gerber_layers":[outline,copper],"drill":drill,"origin":{"kind":"point","x_nm":0,"y_nm":0}});
    (session, content)
}

/// Author the recipe through the same command path as other project edits.
fn set_recipe(session: &mut Session, content: &Value) {
    session.apply(SET_OUTPUT_RECIPE, &json!({"recipe":RECIPE,"expected_revision":session.revision(),"content":content})).unwrap();
}

/// Generate two distinct packages for replacement tests, with an edit between captures.
fn runs() -> (GeneratedRun, GeneratedRun) {
    runs_with_drills(true)
}

fn runs_with_drills(drill: bool) -> (GeneratedRun, GeneratedRun) {
    runs_with_options(drill, false)
}

fn runs_with_options(drill: bool, test_netlist: bool) -> (GeneratedRun, GeneratedRun) {
    let (mut session, mut content) = fixture(drill);
    content["test_netlist"] = json!(test_netlist);
    let mut capture = |stem| {
        content["file_stem"] = json!(stem);
        set_recipe(&mut session, &content);
        session.capture_fabrication_run(RECIPE, session.revision(), None).unwrap()
    };
    let old = capture("old");
    let new = capture("new");
    (old.generate().unwrap(), new.generate().unwrap())
}

/// Compare the entire visible folder independently of enumeration order.
fn read_package(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            assert!(entry.file_type().unwrap().is_file());
            (entry.file_name().into_string().unwrap(), fs::read(entry.path()).unwrap())
        })
        .collect()
}

/// Check the output set and manifest against the provider, without using the publisher's validator.
#[cfg(target_os = "linux")]
fn expected(run: &GeneratedRun) -> BTreeMap<String, Vec<u8>> {
    let mut manifest = serde_json::to_vec_pretty(run.record()).unwrap();
    manifest.push(b'\n');
    run.files().iter().map(|file| (file.name.clone(), file.contents.as_bytes().to_vec())).chain([(MANIFEST.into(), manifest)]).collect()
}

/// Running one captured, reopened recipe twice produces the same file names and bytes,
/// including the on-disk manifest, regardless of the package's destination name.
#[cfg(target_os = "linux")]
#[test]
fn captured_recipe_publishes_byte_identical_packages_and_manifests() {
    use pcbcraft_engine::{
        ADD_VIA,
        persistence::{decode_documents, encode_documents},
    };

    let (mut authored, content) = fixture(true);
    authored
        .apply(ADD_VIA, &json!({"board":content["board"],"at":{"x_nm":2_000_000,"y_nm":3_000_000},"expected_revision":authored.revision()}))
        .unwrap();
    set_recipe(&mut authored, &content);
    let saved = encode_documents(authored.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    let capture = reopened.capture_fabrication_run(RECIPE, reopened.revision(), None).unwrap();
    let dir = private_parent().unwrap();
    let first = dir.path().join("first-release");
    let second = dir.path().join("second-release");

    let run = capture.generate().unwrap();
    assert_eq!(publish_package_folder(&first, &run, PackageMode::Create).unwrap(), PackagePublication::Published);
    let repeated = capture.generate().unwrap();
    assert_eq!(publish_package_folder(&second, &repeated, PackageMode::Create).unwrap(), PackagePublication::Published);

    let first_bytes = read_package(&first);
    assert_eq!(first_bytes, expected(&run));
    assert_eq!(first_bytes.len(), 4, "two Gerbers, one drill file and one manifest");
    assert!(first_bytes["proto-PTH.drl"].split(|byte| *byte == b'\n').any(|line| line.starts_with(b"X")), "the plated via must add a drill hit");
    assert_eq!(read_package(&second), first_bytes);
}

/// A handled fault before the first member, between every pair, or after the manifest keeps
/// exactly the prior bytes visible and removes staging. A retry exchanges the whole folder.
#[cfg(target_os = "linux")]
#[test]
fn handled_faults_at_every_write_boundary_preserve_the_previous_complete_package() {
    let (old, new) = runs();
    assert!(new.files().len() >= 2);
    assert_ne!(expected(&old), expected(&new));
    for stop in 0..=new.files().len() + 1 {
        let dir = private_parent().unwrap();
        let destination = dir.path().join("fab");
        assert_eq!(publish_package_folder(&destination, &old, PackageMode::Create).unwrap(), PackagePublication::Published);
        assert_eq!(read_package(&destination), expected(&old));
        let mut checkpoints = Vec::new();
        let error = publish_with(
            &destination,
            &new,
            PackageMode::Replace,
            None,
            None,
            |written, staged| {
                assert_eq!(read_package(&destination), expected(&old));
                assert_eq!(read_package(staged).len(), written);
                checkpoints.push(written);
                if written == stop { Err(io::Error::other("injected stop after staged write")) } else { Ok(()) }
            },
            |_, _, _, _| panic!("an interrupted stage must not reach rename"),
            |_| panic!("an interrupted stage must not sync the destination parent"),
        )
        .unwrap_err()
        .into_message();
        assert!(error.contains("injected stop after staged write"), "{error}");
        assert_eq!(checkpoints, (0..=stop).collect::<Vec<_>>());
        assert_eq!(read_package(&destination), expected(&old));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        assert_eq!(publish_package_folder(&destination, &new, PackageMode::Replace).unwrap(), PackagePublication::Published);
        assert_eq!(read_package(&destination), expected(&new));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

/// Even after the final byte is written, altered staged member or manifest bytes prevent commit.
#[cfg(target_os = "linux")]
#[test]
fn staged_verification_failure_never_reaches_rename() {
    let (old, new) = runs();
    let dir = private_parent().unwrap();
    let destination = dir.path().join("fab");
    publish_package_folder(&destination, &old, PackageMode::Create).unwrap();
    for corrupt_manifest in [false, true] {
        let error = publish_with(
            &destination,
            &new,
            PackageMode::Replace,
            None,
            None,
            |written, staged| {
                if written == new.files().len() + 1 {
                    if corrupt_manifest {
                        fs::write(staged.join(MANIFEST), b"{}")?;
                    } else {
                        let path = staged.join(&new.files()[0].name);
                        let mut bytes = fs::read(&path)?;
                        bytes[0] ^= 1;
                        fs::write(path, bytes)?;
                    }
                }
                Ok(())
            },
            |_, _, _, _| panic!("a corrupt stage must not reach rename"),
            |_| panic!("a corrupt stage must not sync the destination parent"),
        )
        .unwrap_err()
        .into_message();
        let reason = if corrupt_manifest { "Staged manifest differs" } else { "does not match the recorded bytes" };
        assert!(error.contains(reason), "{error}");
        assert_eq!(read_package(&destination), expected(&old));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

/// Test privileged names without needing to set LSM attributes on the runner.
#[cfg(target_os = "linux")]
#[test]
fn xattr_policy_distinguishes_kernel_labels_from_access_controls() {
    for name in ["security.selinux", "security.ima", "security.evm", "user.pcbcraft"] {
        assert!(!xattr_requires_preservation(name.as_bytes()), "{name}");
    }
    for name in ["system.posix_acl_access", "system.posix_acl_default", "system.nfs4_acl", "security.capability", "security.selinux_other"] {
        assert!(xattr_requires_preservation(name.as_bytes()), "{name}");
    }
}

/// Ordinary metadata on staged and prior generations does not prevent publication.
#[cfg(target_os = "linux")]
#[test]
fn publish_accepts_user_attributes_on_staged_and_prior_packages() -> io::Result<()> {
    let (old, new) = runs();
    let dir = private_parent()?;
    let destination = dir.path().join("fab");
    let attribute = "user.pcbcraft_test";
    match lsetxattr(dir.path(), attribute, b"probe", XattrFlags::CREATE) {
        Ok(()) => {}
        Err(Errno::NOTSUP) => {
            eprintln!("Test filesystem does not support user xattrs; kernel label names are still covered by the policy test.");
            return Ok(());
        }
        Err(error) => panic!("Could not probe user xattrs: {error}"),
    }
    let result = publish_with(
        &destination,
        &old,
        PackageMode::Create,
        None,
        None,
        |written, staged| {
            if written == old.files().len() + 1 {
                lsetxattr(staged.join(MANIFEST), attribute, b"metadata", XattrFlags::CREATE)?;
            }
            Ok(())
        },
        rename_package_at,
        File::sync_all,
    );
    assert_eq!(result, Ok(PackagePublication::Published));
    assert_eq!(read_package(&destination), expected(&old));
    // The old manifest still carries the attribute applied in staging.
    assert_eq!(publish_package_folder(&destination, &new, PackageMode::Replace), Ok(PackagePublication::Published));
    assert_eq!(read_package(&destination), expected(&new));
    Ok(())
}

/// Neither an ACL on the previous directory nor one on the new stage may reach rename.
#[cfg(target_os = "linux")]
#[test]
fn publish_refuses_posix_acl_on_staged_or_prior_package() -> io::Result<()> {
    let (old, new) = runs();
    let dir = private_parent()?;
    let destination = dir.path().join("fab");
    assert_eq!(publish_package_folder(&destination, &old, PackageMode::Create), Ok(PackagePublication::Published));
    match lsetxattr(&destination, ACL, &OWNER_ONLY_DEFAULT, XattrFlags::CREATE) {
        Ok(()) => {}
        Err(Errno::NOTSUP) => {
            eprintln!("Test filesystem does not support POSIX ACLs; ACL names are still covered by the policy test.");
            return Ok(());
        }
        Err(error) => panic!("Could not attach default ACL: {error}"),
    }
    let Err(prior) = publish_package_folder(&destination, &new, PackageMode::Replace) else {
        panic!("replacement accepted a prior package with a POSIX ACL");
    };
    assert!(prior.contains("publication cannot preserve"), "{prior}");
    assert_eq!(read_package(&destination), expected(&old));

    let fresh = dir.path().join("fresh");
    let Err(staged) = publish_with(
        &fresh,
        &new,
        PackageMode::Create,
        None,
        None,
        |written, path| {
            if written == new.files().len() + 1 {
                lsetxattr(path, ACL, &OWNER_ONLY_DEFAULT, XattrFlags::CREATE)?;
            }
            Ok(())
        },
        |_, _, _, _| panic!("a stage with a POSIX ACL must not reach rename"),
        |_| panic!("a rejected stage must not sync the destination parent"),
    ) else {
        panic!("creation accepted a staged package with a POSIX ACL");
    };
    let staged = staged.into_message();
    assert!(staged.contains("publication cannot preserve"), "{staged}");
    assert!(!fresh.exists());
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

/// A collision at the create boundary (even an empty directory) is not a replacement request.
/// An extra user file or symlink also disqualifies an existing folder from exchange.
#[cfg(target_os = "linux")]
#[test]
fn create_never_overwrites_and_replace_never_adopts_unrelated_files() {
    let (old, new) = runs();
    let dir = private_parent().unwrap();
    let destination = dir.path().join("fab");
    fs::create_dir(&destination).unwrap();
    let err = publish_package_folder(&destination, &old, PackageMode::Create).unwrap_err();
    assert!(err.contains("Atomic directory rename (Create) failed"), "{err}");
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
    fs::remove_dir(&destination).unwrap();
    publish_package_folder(&destination, &old, PackageMode::Create).unwrap();

    let unrelated = destination.join("notes.txt");
    fs::write(&unrelated, b"keep").unwrap();
    let before = read_package(&destination);
    let err = publish_package_folder(&destination, &new, PackageMode::Replace).unwrap_err();
    assert!(err.contains("unexpected file or folder"), "{err}");
    assert_eq!(read_package(&destination), before);
    fs::remove_file(&unrelated).unwrap();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&destination, &alias).unwrap();
    let err = publish_package_folder(&alias, &new, PackageMode::Replace).unwrap_err();
    assert!(err.contains("not a file or link"), "{err}");
    assert_eq!(fs::read_link(&alias).unwrap(), destination);
    assert_eq!(read_package(&destination), expected(&old));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

/// An unavailable exchange leaves the old generation unchanged. A post-commit sync
/// failure instead reports the package as published and keeps the complete replacement.
#[cfg(target_os = "linux")]
#[test]
fn publish_distinguishes_rename_refusal_from_post_commit_sync_failure() {
    let (old, new) = runs();
    let dir = private_parent().unwrap();
    let destination = dir.path().join("fab");
    publish_package_folder(&destination, &old, PackageMode::Create).unwrap();
    let err = publish_with(
        &destination,
        &new,
        PackageMode::Replace,
        None,
        None,
        |_, _| Ok(()),
        |_slot_fd, parent_fd, name, mode| {
            assert_eq!(mode, PackageMode::Replace);
            assert_eq!(name, OsStr::new("fab"));
            let parent_stat = fstat(parent_fd)?;
            let dir_meta = fs::metadata(dir.path())?;
            assert_eq!((parent_stat.st_dev, parent_stat.st_ino), (dir_meta.dev(), dir_meta.ino()));
            assert_eq!(read_package(&destination), expected(&old));
            Err(io::Error::new(io::ErrorKind::Unsupported, "injected exchange refusal"))
        },
        File::sync_all,
    )
    .unwrap_err()
    .into_message();
    assert!(err.contains("not published") && err.contains("injected exchange refusal"), "{err}");
    assert_eq!(read_package(&destination), expected(&old));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    let result = publish_with(
        &destination,
        &new,
        PackageMode::Replace,
        None,
        None,
        |_, _| Ok(()),
        rename_package_at,
        |parent_fd| {
            let parent_stat = fstat(parent_fd)?;
            let dir_meta = fs::metadata(dir.path())?;
            assert_eq!((parent_stat.st_dev, parent_stat.st_ino), (dir_meta.dev(), dir_meta.ino()));
            assert_eq!(read_package(&destination), expected(&new));
            Err(io::Error::other("injected directory sync failure"))
        },
    )
    .unwrap();
    assert!(
        matches!(result, PackagePublication::PublishedWithWarning(ref warning) if warning.contains("injected directory sync failure")),
        "{result:?}"
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

/// Model a child holding an inherited descriptor before exec. The lock must last
/// through cleanup and the sync interval, but a duplicate must not block the retry.
#[cfg(target_os = "linux")]
#[test]
fn duplicate_parent_descriptor_does_not_extend_publication_lock() -> io::Result<()> {
    let dir = private_parent()?;
    let destination = dir.path().join("fab");
    let stage = Stage::begin(dir.path(), &destination)?;
    let inherited = stage.parent_fd().try_clone()?;
    let (cleanup, guard) = stage.clean();
    cleanup?;
    assert!(Stage::begin(dir.path(), &destination).is_err());
    drop(guard);
    let retry = Stage::begin(dir.path(), &destination)?;
    drop(inherited);
    retry.clean().0
}

/// Stage with the real marker and writer, then intentionally omit cleanup. Dropping the file
/// lock simulates the state observable after writer interruption without spawning a process.
#[cfg(target_os = "linux")]
#[test]
fn retry_reclaims_only_its_own_interrupted_stage() {
    let (old, new) = runs();
    let dir = private_parent().unwrap();
    let destination = dir.path().join("fab");
    publish_package_folder(&destination, &old, PackageMode::Create).unwrap();
    let other = Stage::begin(dir.path(), &dir.path().join("other-package")).unwrap();
    let other_slot = other.package_display_path().parent().unwrap().to_owned();
    drop(other);
    for stop in 0..=new.files().len() + 1 {
        let stage = Stage::begin(dir.path(), &destination).unwrap();
        let staged = stage.package_display_path();
        let failure =
            populate(
                stage.slot_fd(),
                &staged,
                &new,
                0o600,
                |written, _| {
                    if written == stop { Err(io::Error::other("injected interruption")) } else { Ok(()) }
                },
            )
            .unwrap_err();
        assert_eq!(failure.to_string(), "injected interruption");
        assert_eq!(read_package(&staged).len(), stop);
        let busy = publish_package_folder(&destination, &new, PackageMode::Replace).unwrap_err();
        assert!(busy.contains("Could not lock the fabrication destination parent"), "{busy}");
        drop(stage);
        assert_eq!(read_package(&destination), expected(&old));

        assert_eq!(publish_package_folder(&destination, &new, PackageMode::Replace).unwrap(), PackagePublication::Published);
        assert_eq!(read_package(&destination), expected(&new));
        assert!(!staged.parent().unwrap().exists());
        assert!(other_slot.is_dir());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3, "only the other slot and its marker may remain");
        assert_eq!(publish_package_folder(&destination, &old, PackageMode::Replace).unwrap(), PackagePublication::Published);
    }
}

/// Both ends of the cleanup interval are retryable: the marker may exist alone, or the
/// exchange may have moved the prior complete generation into the marked slot.
#[cfg(target_os = "linux")]
#[test]
fn retry_recovers_marker_only_and_post_exchange_slots() {
    let (old, new) = runs();
    let dir = private_parent().unwrap();
    let destination = dir.path().join("fab");
    let stage = Stage::begin(dir.path(), &destination).unwrap();
    let slot = stage.package_display_path().parent().unwrap().to_owned();
    fs::remove_dir(&slot).unwrap();
    drop(stage);
    publish_package_folder(&destination, &old, PackageMode::Create).unwrap();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    let stage = Stage::begin(dir.path(), &destination).unwrap();
    let staged = stage.package_display_path();
    populate(stage.slot_fd(), &staged, &new, 0o600, |_, _| Ok(())).unwrap();
    rename_package_at(stage.slot_fd(), stage.parent_fd(), OsStr::new("fab"), PackageMode::Replace).unwrap();
    assert_eq!(read_package(&staged), expected(&old));
    assert_eq!(read_package(&destination), expected(&new));
    drop(stage);
    publish_package_folder(&destination, &new, PackageMode::Replace).unwrap();
    assert_eq!(read_package(&destination), expected(&new));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

/// A FIFO parent is rejected by the directory open itself and leaves no staging behind.
/// Keep a nonblocking FIFO descriptor open so a regressed plain open fails the assertion
/// instead of hanging the test runner.
#[cfg(target_os = "linux")]
#[test]
fn fifo_parent_is_refused_at_directory_open() {
    use rustix::fs::{CWD, Mode, OFlags, mkfifoat, open};

    let dir = private_parent().unwrap();
    let fifo = dir.path().join("fifo");
    mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR).unwrap();
    let _keep_open = open(&fifo, OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()).unwrap();
    let error = Stage::begin(&fifo, &fifo.join("fab")).err().expect("a FIFO must never be used as a destination directory");
    assert_eq!(error.kind(), io::ErrorKind::NotADirectory);
    assert!(fs::symlink_metadata(&fifo).unwrap().file_type().is_fifo());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

/// Simulate both mkdir/chmod interruption boundaries without changing the process umask.
/// The old generation stays intact until retry and the inaccessible empty slot is removed.
#[cfg(target_os = "linux")]
#[test]
fn retry_recovers_empty_setup_directories_without_owner_access() {
    let (old, new) = runs();
    for inner in [false, true] {
        let dir = private_parent().unwrap();
        let destination = dir.path().join("fab");
        publish_package_folder(&destination, &old, PackageMode::Create).unwrap();
        let stage = Stage::begin(dir.path(), &destination).unwrap();
        let package = stage.package_display_path();
        let slot = package.parent().unwrap();
        let interrupted = if inner {
            fs::create_dir(&package).unwrap();
            package.as_path()
        } else {
            slot
        };
        fs::set_permissions(interrupted, fs::Permissions::from_mode(0o000)).unwrap();
        drop(stage);
        assert_eq!(read_package(&destination), expected(&old));
        assert_eq!(publish_package_folder(&destination, &new, PackageMode::Replace).unwrap(), PackagePublication::Published);
        assert_eq!(read_package(&destination), expected(&new));
        assert!(!slot.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

/// An inaccessible directory that contains unexpected data is not an empty setup state.
/// Refusal does not remove the data or change the directory mode, at either boundary.
#[cfg(target_os = "linux")]
#[test]
fn retry_preserves_inaccessible_nonempty_setup_directories() {
    let (old, new) = runs();
    for inner in [false, true] {
        let dir = private_parent().unwrap();
        let destination = dir.path().join("fab");
        publish_package_folder(&destination, &old, PackageMode::Create).unwrap();
        let stage = Stage::begin(dir.path(), &destination).unwrap();
        let package = stage.package_display_path();
        let slot = package.parent().unwrap();
        let interrupted = if inner {
            fs::create_dir(&package).unwrap();
            package.as_path()
        } else {
            slot
        };
        fs::write(interrupted.join("keep"), b"not ours").unwrap();
        fs::set_permissions(interrupted, fs::Permissions::from_mode(0o000)).unwrap();
        drop(stage);
        let refused = publish_package_folder(&destination, &new, PackageMode::Replace);
        let mode = fs::symlink_metadata(interrupted).unwrap().permissions().mode() & 0o777;
        fs::set_permissions(interrupted, fs::Permissions::from_mode(0o700)).unwrap();
        let error = refused.unwrap_err();
        assert!(error.contains("Could not remove inaccessible fabrication staging"), "{error}");
        assert_eq!(mode, 0);
        assert_eq!(fs::read(interrupted.join("keep")).unwrap(), b"not ours");
        assert_eq!(read_package(&destination), expected(&old));
    }
}

/// The parent directory must not permit unrelated writers before stage ownership is used.
#[cfg(target_os = "linux")]
#[test]
fn shared_writable_parent_is_refused_without_staging() {
    let (old, _) = runs();
    let dir = tempfile::tempdir().unwrap();
    for mode in [0o770, 0o775, 0o757] {
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode)).unwrap();
        let failure = publish_package_folder(&dir.path().join("fab"), &old, PackageMode::Create).unwrap_err();
        assert!(failure.contains("not writable by others"), "{mode:#o}: {failure}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

/// A matching pathname is not proof of ownership. Leave an unmarked stage untouched.
#[cfg(target_os = "linux")]
#[test]
fn an_unmarked_slot_is_not_recovered() {
    let (old, _) = runs();
    let dir = private_parent().unwrap();
    let destination = dir.path().join("fab");
    let stage = Stage::begin(dir.path(), &destination).unwrap();
    let slot = stage.package_display_path().parent().unwrap().to_owned();
    let (cleanup, lock) = stage.clean();
    cleanup.unwrap();
    drop(lock);
    fs::create_dir(&slot).unwrap();
    fs::write(slot.join("keep"), b"not ours").unwrap();
    let failure = publish_package_folder(&destination, &old, PackageMode::Create).unwrap_err();
    assert!(failure.contains("unrecognized fabrication staging"), "{failure}");
    assert_eq!(fs::read(slot.join("keep")).unwrap(), b"not ours");
    assert!(!destination.exists());
}

/// A missing top-level or nested provenance field refuses exchange even if every output's
/// bytes are still intact. Another valid revision is replaceable (covered by the retry test).
#[cfg(target_os = "linux")]
#[test]
fn corrupt_prior_provenance_refuses_replacement() {
    let (old, new) = runs();
    let dir = private_parent().unwrap();
    let destination = dir.path().join("fab");
    publish_package_folder(&destination, &old, PackageMode::Create).unwrap();
    for (container, missing) in [
        (None, "snapshot_sha256"),
        (None, "captured_at_utc"),
        (None, "source_revision"),
        (None, "generator_version"),
        (None, "selected_outputs"),
        (Some("origin"), "axes"),
    ] {
        let mut record = serde_json::to_value(old.record()).unwrap();
        let fields = match container {
            Some(key) => record[key].as_object_mut().unwrap(),
            None => record.as_object_mut().unwrap(),
        };
        assert!(fields.remove(missing).is_some());
        fs::write(destination.join(MANIFEST), serde_json::to_vec(&record).unwrap()).unwrap();
        let before = read_package(&destination);
        let failure = publish_package_folder(&destination, &new, PackageMode::Replace).unwrap_err();
        assert!(failure.contains("Incomplete or invalid fabrication provenance") && failure.contains(missing), "{failure}");
        assert_eq!(read_package(&destination), before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    for (field, bad) in [("captured_at_utc", "2025-02-29T00:00:00Z"), ("source_revision", "not-the-snapshot-revision")] {
        let mut record = serde_json::to_value(old.record()).unwrap();
        record[field] = json!(bad);
        fs::write(destination.join(MANIFEST), serde_json::to_vec(&record).unwrap()).unwrap();
        let before = read_package(&destination);
        let failure = publish_package_folder(&destination, &new, PackageMode::Replace).unwrap_err();
        assert!(failure.contains("Incomplete or invalid fabrication provenance"), "{failure}");
        assert_eq!(read_package(&destination), before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    let base = serde_json::to_value(old.record()).unwrap();
    let mut inconsistent_capture = base.clone();
    let mut id = old.record().snapshot_id.clone();
    let digit = if id.starts_with('0') { "1" } else { "0" };
    id.replace_range(..1, digit);
    inconsistent_capture["snapshot_id"] = json!(id);
    let mut unselected = base.clone();
    unselected["selected_outputs"] = json!(false);
    let mut array_origin = base.clone();
    array_origin["origin"] = json!([base["origin"]["anchor"], base["origin"]["source"], base["origin"]["at"], base["origin"]["axes"]]);
    let mut array_member = base.clone();
    array_member["files"][0] = json!([base["files"][0]["name"], base["files"][0]["size_bytes"], base["files"][0]["sha256"]]);
    let mut array_source = base.clone();
    array_source["origin"]["source"] = json!(["builtin"]);
    let mut array_drc = base.clone();
    array_drc["drc"] = json!(["not_recorded"]);
    let mut extra_builtin = base.clone();
    extra_builtin["origin"]["anchor"] = json!({"kind": "board_zero"});
    extra_builtin["origin"]["source"] = json!({"kind": "builtin", "origin": Uuid::from_u128(1)});
    let mut extra_not_recorded = base.clone();
    extra_not_recorded["drc"] = json!({"status": "not_recorded", "checked_revision": 7});
    let mut legacy_current_drc = base.clone();
    legacy_current_drc["drc"] = json!({"status": "current", "checked_revision": old.record().revision, "uses_rule_overrides": false});
    let mut clean_wrong_revision = base.clone();
    clean_wrong_revision["drc"] = json!({"status": "clean", "checked_revision": old.record().revision + 1, "uses_rule_overrides": false});
    let mut failed_zero_violations = base.clone();
    failed_zero_violations["drc"] =
        json!({"status": "failed", "checked_revision": old.record().revision, "violation_count": 0, "uses_rule_overrides": false});
    let mut failed_wrong_revision = base.clone();
    failed_wrong_revision["drc"] =
        json!({"status": "failed", "checked_revision": old.record().revision + 1, "violation_count": 1, "uses_rule_overrides": false});
    let mut stale_missing_count = base.clone();
    stale_missing_count["drc"] = json!({"status": "stale", "checked_revision": old.record().revision, "uses_rule_overrides": false});
    let whole_array = json!([
        base["target"],
        base["snapshot_id"],
        base["snapshot_sha256"],
        base["captured_at_utc"],
        base["source_revision"],
        base["revision"],
        base["recipe"],
        base["recipe_sha256"],
        base["origin"],
        base["drc"],
        base["generator_version"],
        base["files"],
        base["selected_outputs"],
    ]);
    for bad in [
        inconsistent_capture,
        unselected,
        whole_array,
        array_origin,
        array_member,
        array_source,
        array_drc,
        extra_builtin,
        extra_not_recorded,
        legacy_current_drc,
        clean_wrong_revision,
        failed_zero_violations,
        failed_wrong_revision,
        stale_missing_count,
    ] {
        fs::write(destination.join(MANIFEST), serde_json::to_vec(&bad).unwrap()).unwrap();
        let before = read_package(&destination);
        let failure = publish_package_folder(&destination, &new, PackageMode::Replace).unwrap_err();
        assert!(failure.contains("Incomplete or invalid fabrication provenance"), "{failure}");
        assert_eq!(read_package(&destination), before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

/// Exercise both engine generations: older records omitted the census even for drill jobs, and
/// newer ones may list blind and buried via files with their layers.
#[cfg(target_os = "linux")]
#[test]
fn drill_census_is_optional_but_strict_when_present() {
    let census = json!({
        "matched": true, "board_plated_total": 1, "file_plated_total": 1,
        "board_non_plated_total": 0, "file_non_plated_total": 0,
        "entries": [{"plating": "plated", "tool": 1, "diameter_nm": 350000, "diameter_mm": "0.350", "board_count": 1, "file_count": 1}],
        "mismatches": []
    });
    for drill in [false, true] {
        let (old, new) = runs_with_drills(drill);
        let dir = private_parent().unwrap();
        let destination = dir.path().join("fab");
        publish_package_folder(&destination, &old, PackageMode::Create).unwrap();
        publish_package_folder(&destination, &new, PackageMode::Replace).unwrap();
        let mut record = serde_json::to_value(new.record()).unwrap();
        let mut bad_entry = census.clone();
        bad_entry["entries"][0]["plating"] = json!("unknown");
        let mut extra = census.clone();
        extra["unexpected"] = json!(true);
        for bad in [json!([]), json!({}), bad_entry, extra] {
            record["drill_census"] = bad;
            fs::write(destination.join(MANIFEST), serde_json::to_vec(&record).unwrap()).unwrap();
            let before = read_package(&destination);
            let error = publish_package_folder(&destination, &old, PackageMode::Replace).unwrap_err();
            assert!(error.contains("Incomplete or invalid fabrication provenance"), "{error}");
            assert_eq!(read_package(&destination), before);
        }
        record["drill_census"] = if drill { census.clone() } else { json!(null) };
        fs::write(destination.join(MANIFEST), serde_json::to_vec(&record).unwrap()).unwrap();
        publish_package_folder(&destination, &old, PackageMode::Replace).unwrap();
        if drill {
            // A blind or buried via file's entries name the copper layers it joins.
            let mut spans = census.clone();
            let mut entry = census["entries"][0].clone();
            entry["layers"] = json!([1, 2]);
            spans["entries"].as_array_mut().unwrap().push(entry);
            (spans["board_plated_total"], spans["file_plated_total"]) = (json!(2), json!(2));
            // The folder now holds the old run's package, so its own record carries the census.
            let mut spanned = serde_json::to_value(old.record()).unwrap();
            spanned["drill_census"] = spans;
            fs::write(destination.join(MANIFEST), serde_json::to_vec(&spanned).unwrap()).unwrap();
            publish_package_folder(&destination, &old, PackageMode::Replace).unwrap();
        }
        let mut legacy = serde_json::to_value(old.record()).unwrap();
        legacy.as_object_mut().unwrap().remove("drill_census");
        fs::write(destination.join(MANIFEST), serde_json::to_vec(&legacy).unwrap()).unwrap();
        publish_package_folder(&destination, &new, PackageMode::Replace).unwrap();
        assert_eq!(read_package(&destination), expected(&new));
    }
}

/// A prior package exported for an assembly variant records its build in the manifest. Replace
/// still recognizes it as the same project, board and recipe; a malformed build ID is refused.
#[cfg(target_os = "linux")]
#[test]
fn prior_variant_manifest_is_replaceable_and_validated() {
    let (old, new) = runs();
    let dir = private_parent().unwrap();
    let destination = dir.path().join("fab");
    publish_package_folder(&destination, &old, PackageMode::Create).unwrap();
    let mut record = serde_json::to_value(old.record()).unwrap();
    for bad_variant in [json!("not-a-build-id"), json!(Uuid::nil())] {
        record["variant"] = bad_variant;
        fs::write(destination.join(MANIFEST), serde_json::to_vec(&record).unwrap()).unwrap();
        let before = read_package(&destination);
        let failure = publish_package_folder(&destination, &new, PackageMode::Replace).unwrap_err();
        assert!(failure.contains("Incomplete or invalid fabrication provenance"), "{failure}");
        assert_eq!(read_package(&destination), before);
    }
    record["variant"] = json!(Uuid::from_u128(0x5a));
    fs::write(destination.join(MANIFEST), serde_json::to_vec(&record).unwrap()).unwrap();
    assert_eq!(publish_package_folder(&destination, &new, PackageMode::Replace), Ok(PackagePublication::Published));
    assert_eq!(read_package(&destination), expected(&new));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

/// Packages with and without a test netlist publish and replace cleanly, legacy manifests
/// without origin records remain replaceable, and malformed records or extra fields are refused.
#[cfg(target_os = "linux")]
#[test]
fn origin_records_are_optional_for_legacy_and_strict_when_present() {
    for test_netlist in [false, true] {
        let (old, new) = runs_with_options(true, test_netlist);
        assert!(old.record().manifest.origin_record.is_some());
        assert_eq!(old.record().manifest.test_netlist_origin.is_some(), test_netlist);
        let dir = private_parent().unwrap();
        let destination = dir.path().join("fab");
        assert_eq!(publish_package_folder(&destination, &old, PackageMode::Create), Ok(PackagePublication::Published));
        assert_eq!(publish_package_folder(&destination, &new, PackageMode::Replace), Ok(PackagePublication::Published));
        assert_eq!(read_package(&destination), expected(&new));

        // Legacy manifests created before origin records remain replaceable.
        let mut legacy = serde_json::to_value(new.record()).unwrap();
        legacy.as_object_mut().unwrap().remove("origin_record");
        legacy.as_object_mut().unwrap().remove("test_netlist_origin");
        fs::write(destination.join(MANIFEST), serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert_eq!(publish_package_folder(&destination, &old, PackageMode::Replace), Ok(PackagePublication::Published));
        assert_eq!(read_package(&destination), expected(&old));

        // Malformed origin_record, malformed test_netlist_origin, and unknown fields are refused.
        let base = serde_json::to_value(old.record()).unwrap();
        let valid_origin = base["origin_record"].clone();
        let mut bad_cases: Vec<Value> = Vec::new();

        for bad_origin in [
            json!([]),
            json!({}),
            {
                let mut v = valid_origin.clone();
                v["at"] = json!([0, 0]);
                v
            },
            {
                let mut v = valid_origin.clone();
                v["unexpected"] = json!(true);
                v
            },
            {
                let mut v = valid_origin.clone();
                v["units"] = json!(null);
                v
            },
            {
                let mut v = valid_origin.clone();
                v["kind"] = json!("board_origin");
                v
            },
            {
                let mut v = valid_origin.clone();
                v["at"] = json!({"x_nm": 1, "y_nm": 0});
                v
            },
            {
                let mut v = valid_origin.clone();
                v["units"] = json!("ten_thousandth_inch");
                v
            },
            {
                let mut v = valid_origin.clone();
                v["axes"] = json!("x_right_y_down");
                v
            },
            {
                let mut v = valid_origin.clone();
                v["bottom_side"] = json!("viewed_from_bottom");
                v
            },
        ] {
            let mut record = base.clone();
            record["origin_record"] = bad_origin;
            bad_cases.push(record);
        }

        let valid_netlist = json!({
            "kind": "placement_origin",
            "at": {"x_nm": 0, "y_nm": 0},
            "units": "ten_thousandth_inch",
            "axes": "x_right_y_up",
            "bottom_side": "viewed_from_top",
        });
        for bad_netlist in [
            json!([]),
            {
                let mut v = valid_netlist.clone();
                v["unexpected"] = json!(true);
                v
            },
            {
                let mut v = valid_netlist.clone();
                v["units"] = json!("mm");
                v
            },
        ] {
            let mut record = base.clone();
            record["test_netlist_origin"] = bad_netlist;
            bad_cases.push(record);
        }

        let mut netlist_without_origin = base.clone();
        netlist_without_origin.as_object_mut().unwrap().remove("origin_record");
        netlist_without_origin["test_netlist_origin"] = valid_netlist;
        bad_cases.push(netlist_without_origin);

        let mut unknown_top = base.clone();
        unknown_top["unexpected_field"] = json!(true);
        bad_cases.push(unknown_top);

        for bad in bad_cases {
            fs::write(destination.join(MANIFEST), serde_json::to_vec(&bad).unwrap()).unwrap();
            let before = read_package(&destination);
            let failure = publish_package_folder(&destination, &new, PackageMode::Replace).unwrap_err();
            assert!(failure.contains("Incomplete or invalid fabrication provenance"), "{failure}");
            assert_eq!(read_package(&destination), before);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }
}

/// Finish a real DRC job on the package test fixture within a bounded step budget.
#[cfg(target_os = "linux")]
fn completed_check(session: &Session, board: Uuid) -> CompletedCheck {
    let mut job = session.design_check_job(&json!({"board": board})).unwrap();
    for _ in 0..256 {
        if job.step(128) {
            return job.completed_source().unwrap();
        }
    }
    panic!("fixture DRC did not complete");
}

/// Real captured runs carrying `Clean`, `Stale`, and `Failed` DRC freshness serialize,
/// validate, publish, and replace each other through the folder manifest validator.
#[cfg(target_os = "linux")]
#[test]
fn publish_and_replace_packages_across_clean_failed_and_stale_drc() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let layers = project.board_view(target).unwrap().layers();
    let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let copper = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    let point = |x, y| json!({"x_nm": x, "y_nm": y});
    session
        .apply(
            ADD_DRAWING,
            &json!({"layer": outline, "points": [point(0, 0), point(8_000_000, 0), point(8_000_000, 6_000_000), point(0, 6_000_000)],
                "closed": true, "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            SET_OUTPUT_RECIPE,
            &json!({"recipe": RECIPE, "expected_revision": session.revision(),
                "content": {"board": target.board, "name": "DRC package fixture", "units": "mm", "file_stem": "drc-pkg",
                "gerber_layers": [outline, copper], "drill": true, "origin": {"kind": "board_zero"}}}),
        )
        .unwrap();

    let clean_check = completed_check(&session, target.board);
    assert_eq!(clean_check.violation_count(), 0);
    let clean_run = session.capture_fabrication_run(RECIPE, session.revision(), Some(&clean_check)).unwrap().generate().unwrap();
    assert!(matches!(clean_run.record().drc, DrcFreshness::Clean { .. }));

    // Add a narrow track (0.1 mm < 0.15 mm minimum) to both stale the clean check and cause a violation.
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer": copper, "width_nm": 100_000,
                "points": [point(2_000_000, 2_000_000), point(6_000_000, 2_000_000)],
                "expected_revision": session.revision()}),
        )
        .unwrap();
    let stale_run = session.capture_fabrication_run(RECIPE, session.revision(), Some(&clean_check)).unwrap().generate().unwrap();
    assert!(matches!(stale_run.record().drc, DrcFreshness::Stale { violation_count: 0, .. }));

    let failed_check = completed_check(&session, target.board);
    assert!(failed_check.violation_count() > 0);
    let failed_run = session.capture_fabrication_run(RECIPE, session.revision(), Some(&failed_check)).unwrap().generate().unwrap();
    assert!(matches!(failed_run.record().drc, DrcFreshness::Failed { violation_count, .. } if violation_count > 0));

    let dir = private_parent().unwrap();
    let destination = dir.path().join("fab");
    assert_eq!(publish_package_folder(&destination, &clean_run, PackageMode::Create).unwrap(), PackagePublication::Published);
    assert_eq!(read_package(&destination), expected(&clean_run));
    assert_eq!(publish_package_folder(&destination, &stale_run, PackageMode::Replace).unwrap(), PackagePublication::Published);
    assert_eq!(read_package(&destination), expected(&stale_run));
    assert_eq!(publish_package_folder(&destination, &failed_run, PackageMode::Replace).unwrap(), PackagePublication::Published);
    assert_eq!(read_package(&destination), expected(&failed_run));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

/// A restrictive old member sets the access ceiling even for newly named files; owner-only
/// directories stay owner-only. Reject a folder too restrictive to retire after exchange.
#[cfg(target_os = "linux")]
#[test]
fn exchange_never_widens_the_prior_posix_modes() {
    let (old, new) = runs();
    let dir = private_parent().unwrap();
    let destination = dir.path().join("fab");
    publish_package_folder(&destination, &old, PackageMode::Create).unwrap();
    fs::set_permissions(destination.join(&old.files()[0].name), fs::Permissions::from_mode(0o400)).unwrap();
    assert_eq!(publish_package_folder(&destination, &new, PackageMode::Replace).unwrap(), PackagePublication::Published);
    assert_eq!(read_package(&destination), expected(&new));
    assert_eq!(fs::metadata(&destination).unwrap().permissions().mode() & 0o777, 0o700);
    for entry in fs::read_dir(&destination).unwrap() {
        assert_eq!(entry.unwrap().metadata().unwrap().permissions().mode() & 0o777, 0o400);
    }
    fs::set_permissions(&destination, fs::Permissions::from_mode(0o500)).unwrap();
    let failure = publish_package_folder(&destination, &old, PackageMode::Replace).unwrap_err();
    assert!(failure.contains("owner or mode is unsuitable for publication"), "{failure}");
    assert_eq!(read_package(&destination), expected(&new));
    assert_eq!(fs::metadata(&destination).unwrap().permissions().mode() & 0o777, 0o500);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    fs::set_permissions(&destination, fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(target_os = "linux")]
const ACL: &str = "system.posix_acl_default";
// Linux POSIX ACL xattr v2: owner rwx, group and other denied.
#[cfg(target_os = "linux")]
const OWNER_ONLY_DEFAULT: [u8; 28] = [
    2, 0, 0, 0, // version
    1, 0, 7, 0, 255, 255, 255, 255, // owner
    4, 0, 0, 0, 255, 255, 255, 255, // group
    32, 0, 0, 0, 255, 255, 255, 255, // other
];

/// Exercise positive fixtures and the shared-parent guard under a collaborative `0002` umask
/// in an isolated child process, never changing the parallel test runner's process umask.
#[cfg(target_os = "linux")]
#[test]
fn package_tests_hold_under_collaborative_umask() {
    let scratch = private_parent().unwrap();
    match lsetxattr(scratch.path(), ACL, &OWNER_ONLY_DEFAULT, XattrFlags::CREATE) {
        Ok(()) | Err(Errno::NOTSUP) => {}
        Err(error) => panic!("Could not attach default ACL: {error}"),
    }
    let mut child = Command::new("sh")
        .env("TMPDIR", scratch.path())
        .args(["-c", "umask 0002; exec \"$@\"", "package-umask"])
        .arg(env::current_exe().unwrap())
        .args(["--ignored", "--exact", "board_outputs::package::tests::collaborative_umask_probe", "--nocapture"])
        .env(COLLABORATIVE_UMASK_PROBE, "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    if child.try_wait().unwrap().is_none() {
        let _ = child.kill();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "umask 0002 probe failed ({}): {} {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Only an exclusive-rename collision (`AlreadyExists`) with a regular `manifest.json`
/// classifies as `PublishError::DestinationExists`. Any other rename error reports directly
/// as `PublishError::Failed`, even when the destination already holds a manifest.
#[cfg(target_os = "linux")]
#[test]
fn create_non_collision_rename_error_does_not_classify_as_destination_exists() {
    let (old, new) = runs();
    let dir = private_parent().unwrap();
    let destination = dir.path().join("fab");
    assert_eq!(publish_package_folder(&destination, &old, PackageMode::Create).unwrap(), PackagePublication::Published);

    let staging_error = publish_with(
        &destination,
        &new,
        PackageMode::Create,
        None,
        None,
        |_, _| Err(io::ErrorKind::AlreadyExists.into()),
        |_, _, _, _| panic!("staging failed before rename"),
        File::sync_all,
    )
    .unwrap_err();
    assert!(matches!(staging_error, PublishError::Failed(_)));

    let non_collision = publish_with(
        &destination,
        &new,
        PackageMode::Create,
        None,
        None,
        |_, _| Ok(()),
        |_, _, _, mode| {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("Atomic directory rename ({mode:?}) failed on this destination: EPERM")))
        },
        File::sync_all,
    )
    .unwrap_err();
    assert!(
        matches!(non_collision, PublishError::Failed(ref msg) if msg.contains("EPERM")),
        "expected Failed for non-collision rename error, got {non_collision:?}"
    );

    let collision = publish_package_folder_checked(&destination, &new, PackageMode::Create, None, None).unwrap_err();
    let expected_gen = inspect_package_generation(&destination).unwrap();
    assert!(
        matches!(collision, PublishError::DestinationExists { ref generation, .. } if generation == &expected_gen),
        "expected DestinationExists with observed generation, got {collision:?}"
    );
}

/// All staging, cleanup, commit and sync operations stay bound to the validated, locked
/// parent directory descriptor even if an ancestor directory is swapped after open.
#[cfg(target_os = "linux")]
#[test]
fn bound_parent_handle_ignores_ancestor_swap_after_open() {
    let (old, new) = runs();
    let root = private_parent().unwrap();
    let tree_a = root.path().join("tree_a");
    let tree_a_moved = root.path().join("tree_a_moved");
    let tree_b = root.path().join("tree_b");
    let valid_parent = tree_a.join("exports");
    let swapped_parent = tree_b.join("exports");
    fs::create_dir_all(&valid_parent).unwrap();
    fs::set_permissions(&valid_parent, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir_all(&swapped_parent).unwrap();
    fs::set_permissions(&swapped_parent, fs::Permissions::from_mode(0o777)).unwrap();

    let original_dest = valid_parent.join("fab");
    assert_eq!(publish_package_folder(&original_dest, &old, PackageMode::Create).unwrap(), PackagePublication::Published);

    let mut swapped = false;
    let result = publish_with(
        &original_dest,
        &new,
        PackageMode::Replace,
        None,
        None,
        |written, _| {
            if written == 1 && !swapped {
                fs::rename(&tree_a, &tree_a_moved).unwrap();
                fs::rename(&tree_b, &tree_a).unwrap();
                swapped = true;
            }
            Ok(())
        },
        rename_package_at,
        File::sync_all,
    );
    assert!(swapped);
    assert_eq!(result, Ok(PackagePublication::Published));
    let moved_parent = tree_a_moved.join("exports");
    assert_eq!(read_package(&moved_parent.join("fab")), expected(&new));
    assert_eq!(fs::read_dir(&moved_parent).unwrap().count(), 1, "staging cleaned in the originally locked parent");
    assert_eq!(fs::read_dir(&valid_parent).unwrap().count(), 0, "swapped-in unvalidated directory must remain untouched");
}

/// Carrying the generation observed on `Create` collision into `Replace` refuses to retire a
/// different package published in the unlocked confirmation interval.
#[cfg(target_os = "linux")]
#[test]
fn replace_refuses_stale_observed_generation() {
    let (old, new) = runs();
    let dir = private_parent().unwrap();
    let destination = dir.path().join("fab");
    assert_eq!(publish_package_folder(&destination, &old, PackageMode::Create).unwrap(), PackagePublication::Published);

    let observed_old = match publish_package_folder_checked(&destination, &new, PackageMode::Create, None, None).unwrap_err() {
        PublishError::DestinationExists { generation, .. } => generation,
        other => panic!("expected DestinationExists, got {other:?}"),
    };

    // Another cooperating publisher replaces the package while the first operator is deciding.
    assert_eq!(publish_package_folder(&destination, &new, PackageMode::Replace).unwrap(), PackagePublication::Published);
    assert_eq!(read_package(&destination), expected(&new));

    // Stale confirmation bound to `observed_old` must refuse without touching the newer package.
    let refused = publish_package_folder_checked(&destination, &old, PackageMode::Replace, Some(&observed_old), None).unwrap_err();
    let msg = refused.into_message();
    assert!(msg.contains("changed after confirmation was requested"), "{msg}");
    assert_eq!(read_package(&destination), expected(&new));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    // Re-observing the current generation allows explicit replacement to succeed.
    let fresh = inspect_package_generation(&destination).unwrap();
    assert_ne!(fresh, observed_old);
    assert_eq!(publish_package_folder_checked(&destination, &old, PackageMode::Replace, Some(&fresh), None), Ok(PackagePublication::Published));
    assert_eq!(read_package(&destination), expected(&old));
}

/// `DirMount` relies on Linux `STATX_MNT_ID` when supported so regular files on overlayfs
/// (whose `st_dev` differs from the overlayfs directory's `st_dev`) stay accepted while cross-
/// mount entries and bind mounts are rejected, with `st_dev` fallback when `MNT_ID` is absent.
#[cfg(target_os = "linux")]
#[test]
fn dir_mount_uses_mount_id_across_overlayfs_dev_mismatch_and_rejects_other_mounts() {
    use rustix::fs::{Mode, OFlags, open, openat};

    let dir = private_parent().unwrap();
    let member_path = dir.path().join("member.gbr");
    fs::write(&member_path, b"G04 test*\n").unwrap();
    let dir_fd = File::from(open(dir.path(), OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).unwrap());
    let dir_stat = fstat(&dir_fd).unwrap();
    let member_fd = File::from(openat(&dir_fd, "member.gbr", OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()).unwrap());
    let member_stat = fstat(&member_fd).unwrap();

    let mount = DirMount::from_fd(&dir_fd, &dir_stat).unwrap();
    assert!(mount.matches_entry(&dir_fd, OsStr::new("member.gbr"), member_stat.st_dev).unwrap());
    assert!(mount.matches_fd(&member_fd, member_stat.st_dev).unwrap());

    if let Some(mnt_id) = mount.mnt_id() {
        // On overlayfs, regular files report the underlying layer's st_dev while directories
        // report the overlayfs superblock st_dev; matching mount IDs must still be accepted.
        let different_dev = dir_stat.st_dev.wrapping_add(1);
        assert!(mount.matches_entry(&dir_fd, OsStr::new("member.gbr"), different_dev).unwrap());
        assert!(mount.matches_fd(&member_fd, different_dev).unwrap());

        // A different mount ID must be rejected even if st_dev matches (e.g. same-fs bind mount).
        let other_mount = DirMount::from_raw(Some(mnt_id.wrapping_add(1)), dir_stat.st_dev);
        assert!(!other_mount.matches_entry(&dir_fd, OsStr::new("member.gbr"), dir_stat.st_dev).unwrap());
        assert!(!other_mount.matches_fd(&member_fd, dir_stat.st_dev).unwrap());

        // A genuinely distinct kernel mount (/proc) must be rejected even with a matching st_dev.
        if let Ok(proc_fd) = open("/proc", OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()) {
            let proc_fd = File::from(proc_fd);
            let proc_stat = fstat(&proc_fd).unwrap();
            if DirMount::from_fd(&proc_fd, &proc_stat).unwrap().mnt_id() != Some(mnt_id) {
                assert!(!mount.matches_fd(&proc_fd, dir_stat.st_dev).unwrap());
            }
        }
    }

    let fallback = DirMount::from_raw(None, dir_stat.st_dev);
    assert!(fallback.matches_entry(&dir_fd, OsStr::new("member.gbr"), dir_stat.st_dev).unwrap());
    assert!(fallback.matches_fd(&member_fd, dir_stat.st_dev).unwrap());
    assert!(!fallback.matches_entry(&dir_fd, OsStr::new("member.gbr"), dir_stat.st_dev.wrapping_add(1)).unwrap());
    assert!(!fallback.matches_fd(&member_fd, dir_stat.st_dev.wrapping_add(1)).unwrap());
}

/// Child entry point for a shell-scoped `0002` umask; never mutates the test runner's umask.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "helper for package_tests_hold_under_collaborative_umask"]
fn collaborative_umask_probe() {
    if env::var_os(COLLABORATIVE_UMASK_PROBE).is_none() {
        return;
    }
    // Isolate the umask probe from any owner-only default POSIX ACL inherited from TMPDIR.
    let acl_free = private_parent().unwrap();
    let default_dir = tempfile::tempdir_in(acl_free.path()).unwrap();
    let default_mode = fs::metadata(default_dir.path()).unwrap().permissions().mode() & 0o777;
    assert_ne!(default_mode & 0o022, 0, "expected collaborative umask to leave group/other write bits on default tempdir, got {default_mode:#o}");
    let (old, _) = runs();
    let refused = publish_package_folder(&default_dir.path().join("fab"), &old, PackageMode::Create).unwrap_err();
    assert!(refused.contains("not writable by others"), "{refused}");
    assert_eq!(fs::read_dir(default_dir.path()).unwrap().count(), 0);

    let private = private_parent().unwrap();
    assert_eq!(fs::metadata(private.path()).unwrap().permissions().mode() & 0o777, 0o700);

    captured_recipe_publishes_byte_identical_packages_and_manifests();
    handled_faults_at_every_write_boundary_preserve_the_previous_complete_package();
    staged_verification_failure_never_reaches_rename();
    publish_accepts_user_attributes_on_staged_and_prior_packages().unwrap();
    publish_refuses_posix_acl_on_staged_or_prior_package().unwrap();
    create_never_overwrites_and_replace_never_adopts_unrelated_files();
    publish_distinguishes_rename_refusal_from_post_commit_sync_failure();
    retry_reclaims_only_its_own_interrupted_stage();
    retry_recovers_marker_only_and_post_exchange_slots();
    fifo_parent_is_refused_at_directory_open();
    retry_recovers_empty_setup_directories_without_owner_access();
    retry_preserves_inaccessible_nonempty_setup_directories();
    shared_writable_parent_is_refused_without_staging();
    an_unmarked_slot_is_not_recovered();
    corrupt_prior_provenance_refuses_replacement();
    prior_variant_manifest_is_replaceable_and_validated();
    create_non_collision_rename_error_does_not_classify_as_destination_exists();
    bound_parent_handle_ignores_ancestor_swap_after_open();
    replace_refuses_stale_observed_generation();
    publish_and_replace_packages_across_clean_failed_and_stale_drc();
    exchange_never_widens_the_prior_posix_modes();
    live_writer::terminated_writer_leaves_the_previous_package_and_retry_cleans_staging();
}

/// A target without a qualified transaction writes nothing for either publish mode.
#[cfg(not(target_os = "linux"))]
#[test]
fn unsupported_native_platform_declines_without_writing() {
    let (_, generated) = runs();
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("fab");
    let err = publish_package_folder(&destination, &generated, PackageMode::Create).unwrap_err();
    assert!(err.contains("no supported permission-safe atomic directory publication"), "{err}");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    fs::create_dir(&destination).unwrap();
    fs::write(destination.join("keep.txt"), b"unchanged").unwrap();
    let before = read_package(&destination);
    let err = publish_package_folder(&destination, &generated, PackageMode::Replace).unwrap_err();
    assert!(err.contains("no supported permission-safe atomic directory publication"), "{err}");
    assert_eq!(read_package(&destination), before);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
