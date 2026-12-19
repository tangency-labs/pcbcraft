//! Drive the real staging writer in a private child, with no production test hook.

use super::{PackageMode, PackagePublication, Stage, expected, populate, private_parent, publish_package_folder, read_package, runs};
use rustix::process::Signal;
use std::{
    env, fs,
    io::{self, Read, Write},
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::ExitStatusExt},
    },
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

const CHILD_TEST: &str = "board_outputs::package::tests::live_writer::isolated_writer";
const BOUNDARY: &str = "PCBCRAFT_FAB_TEST_WRITE_BOUNDARY";
const READY: u8 = 0xa5;

/// Interrupt before the first member, after each member, and after the manifest.
#[test]
pub(super) fn terminated_writer_leaves_the_previous_package_and_retry_cleans_staging() {
    let (old, new) = runs();
    let old_bytes = expected(&old);
    let new_bytes = expected(&new);
    assert!(new.files().len() >= 2);
    assert_ne!(old_bytes, new_bytes);
    for boundary in 0..=new.files().len() + 1 {
        let scratch = private_parent().unwrap();
        let root = scratch.path().to_owned();
        let checked = catch_unwind(|| {
            let destination = root.join("fab");
            assert_eq!(publish_package_folder(&destination, &old, PackageMode::Create).unwrap(), PackagePublication::Published);
            interrupt_at(&root, boundary, || {
                assert_eq!(read_package(&destination), old_bytes);
                let staged: Vec<_> =
                    fs::read_dir(&root).unwrap().map(|entry| entry.unwrap().path().join("package")).filter(|path| path.is_dir()).collect();
                assert_eq!(staged.len(), 1);
                assert_eq!(read_package(&staged[0]).len(), boundary);
                let busy = Stage::begin(&root, &destination).err().expect("the writer must still hold the staging lock");
                assert!(busy.to_string().contains("Could not lock"), "{busy}");
            });
            assert_eq!(read_package(&destination), old_bytes, "old package changed at boundary {boundary}");
            assert_eq!(fs::read_dir(&root).unwrap().count(), 3, "the abrupt stop must leave the slot and marker for retry");
            assert_eq!(publish_package_folder(&destination, &new, PackageMode::Replace).unwrap(), PackagePublication::Published);
            assert_eq!(read_package(&destination), new_bytes);
            assert_eq!(fs::read_dir(&root).unwrap().count(), 1, "the retry must remove the slot and marker");
        });
        // Check scratch removal even if a boundary assertion or the handshake failed.
        scratch.close().expect("remove private fabrication test scratch");
        assert!(!root.try_exists().unwrap());
        if let Err(failure) = checked {
            resume_unwind(failure);
        }
    }
}

/// The child gives one ready byte on stderr, then reads from the same socket on stdin.
/// Keep the peer open during inspection and reap the child before propagating test failures.
fn interrupt_at(root: &Path, boundary: usize, inspect: impl FnOnce()) {
    let (mut control, peer) = UnixStream::pair().unwrap();
    control.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let peer_read = peer.try_clone().unwrap();
    let mut child = Command::new(env::current_exe().unwrap())
        .args(["--ignored", "--exact", CHILD_TEST, "--nocapture"])
        .current_dir(root)
        .env(BOUNDARY, boundary.to_string())
        .stdin(Stdio::from(OwnedFd::from(peer_read)))
        .stderr(Stdio::from(OwnedFd::from(peer)))
        .stdout(Stdio::null())
        .spawn()
        .expect("spawn isolated fabrication writer");
    let observed = catch_unwind(AssertUnwindSafe(|| {
        let mut byte = [0];
        control.read_exact(&mut byte).unwrap_or_else(|error| panic!("writer did not reach boundary {boundary}: {error}"));
        assert_eq!(byte, [READY], "writer failed before signalling boundary {boundary}");
        inspect();
    }));
    // Always terminate only the returned child handle, including on handshake or assertion
    // failure. Closing the socket also releases the child's read if termination fails.
    let terminated = child.kill();
    drop(control);
    let status = reap(&mut child).expect("reap isolated fabrication writer");
    terminated.expect("terminate isolated fabrication writer");
    if let Err(failure) = observed {
        resume_unwind(failure);
    }
    assert_eq!(status.signal(), Some(Signal::KILL.as_raw()), "writer exited without abrupt termination at boundary {boundary}: {status}");
}

/// Collect the exit status without an unbounded wait if the child cannot be stopped.
fn reap(child: &mut Child) -> io::Result<ExitStatus> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "writer did not exit after termination"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Only the parent regression runs this ignored peer, in its private scratch directory.
#[test]
#[ignore = "requires the parent test's private scratch and control socket"]
fn isolated_writer() {
    let boundary: usize = env::var(BOUNDARY).unwrap().parse().unwrap();
    let root = env::current_dir().unwrap();
    let (_, new) = runs();
    assert!(boundary <= new.files().len() + 1);
    let stage = Stage::begin(&root, &root.join("fab")).unwrap();
    populate(stage.slot_fd(), &stage.package_display_path(), &new, 0o600, |written, _| {
        if written == boundary {
            // This hook runs after the staged write. Stay inside it, holding the staging
            // lock, until the parent kills this child, disconnects, or the socket times out.
            io::stderr().write_all(&[READY])?;
            io::stdin().read_exact(&mut [0])?;
            return Err(io::Error::other("writer released without interruption"));
        }
        Ok(())
    })
    .expect("writer unexpectedly returned from its interruption hook");
}
