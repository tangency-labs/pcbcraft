//! Native subprocess rendezvous shared by the project and recovery-store tests.

use std::{
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const WORK: &str = "PCBCRAFT_SAVE_KILL_TEST_WORK";
const CUT: &str = "PCBCRAFT_SAVE_KILL_TEST_CUT";
const WINDOW: &str = "PCBCRAFT_SAVE_KILL_TEST_WINDOW";
const REACHED: &str = "pcbcraft:save-kill:reached:";
const PROGRESS: &str = "pcbcraft:save-kill:progress:";
// Each child starts from scratch. Late cuts on the Mac runner can spend more than
// 30 seconds loading the project and publishing earlier sheets under parallel I/O.
const DEADLINE: Duration = Duration::from_secs(if cfg!(target_os = "macos") { 120 } else { 30 });

/// A callback occurrence to stop at, or the start of a timed window that ends at the next one.
#[derive(Clone, Copy)]
pub(super) struct Cut {
    pub index: usize,
    pub window: bool,
}

impl Cut {
    /// Signal at the selected checkpoint. Park there for an exact cut, or proceed as far as
    /// the next callback for a timed cut. Neither path can finish Save before the parent kills it.
    pub fn reached(self, index: usize, phase: &str) {
        if index < self.index {
            // Keep the target handshake separate so progress never extends the deadline.
            writeln!(io::stdout().lock(), "{PROGRESS}{index}: {phase}").unwrap();
        } else if index == self.index {
            let mut stdout = io::stdout().lock();
            writeln!(stdout, "{REACHED}{phase}").unwrap();
            stdout.flush().unwrap();
            drop(stdout);
            if !self.window {
                park();
            }
        } else if self.window && index == self.index + 1 {
            park();
        }
    }
}

/// Park without a time-based race or cleanup. If the parent disappears, its pipe closes and
/// the test child fails instead of outliving it at the checkpoint.
fn park() -> ! {
    let result = io::stdin().read(&mut [0]);
    panic!("save-kill parent's stdin pipe was not held open: {result:?}");
}

/// Return the child-only arguments; the ordinary test invocation is the parent.
pub(super) fn child() -> Option<(PathBuf, Cut)> {
    let work = PathBuf::from(std::env::var_os(WORK)?);
    let index = std::env::var(CUT).unwrap().parse().unwrap();
    let window = std::env::var_os(WINDOW).is_some();
    Some((work, Cut { index, window }))
}

/// Start the same named test on a disposable case, require its phase handshake, kill the child
/// without unwinding, and reap it before any attempt to open its files. On a missing handshake,
/// still kill and reap before reporting the failure; no child can leak into another case.
pub(super) fn kill_at(test: &str, work: &Path, index: usize, phase: &str, delay: Option<Duration>) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([test, "--exact", "--nocapture", "--test-threads=1"]).env(WORK, work).env(CUT, index.to_string());
    if delay.is_some() {
        command.env(WINDOW, "1");
    } else {
        command.env_remove(WINDOW);
    }
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut last = None;
        for line in io::BufReader::new(stdout).lines().map_while(Result::ok) {
            // The test harness can print the test name on the same line as our marker.
            if let Some((_, name)) = line.split_once(REACHED) {
                let _ = send.send(name.to_owned());
                break;
            }
            if let Some((_, progress)) = line.split_once(PROGRESS) {
                last = Some(progress.to_owned());
            }
        }
        last
    });
    let reached = receive.recv_timeout(DEADLINE);
    if let (Ok(actual), Some(delay)) = (&reached, delay)
        && actual == phase
    {
        thread::sleep(delay);
    }
    let before = child.try_wait();
    let killed = child.kill();
    // Close the child's pipe even if the OS rejected termination, so the park can end.
    let status = if killed.is_ok() {
        child.wait()
    } else {
        drop(stdin);
        child.wait()
    };
    let last = reader.join().unwrap();
    assert_eq!(
        reached.as_deref(),
        Ok(phase),
        "cut {index}: wrong or missing checkpoint: {reached:?}, deadline {DEADLINE:?}, last earlier checkpoint: {last:?}"
    );
    assert!(before.unwrap().is_none(), "cut {index}: {phase} exited before termination");
    killed.unwrap();
    let status = status.unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9), "cut {index}: {phase}: {status}");
    }
    #[cfg(not(unix))]
    assert!(!status.success() && status.code() != Some(101), "cut {index}: {phase}: {status}");
}

/// Fixed-seed pseudo-random sub-millisecond offsets make the race reproducible to rerun without
/// pretending the OS scheduler will interrupt the same instruction on every run.
pub(super) fn sample_delay(seed: &mut u32) -> Duration {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    Duration::from_micros(u64::from((*seed >> 16) % 1_000))
}
