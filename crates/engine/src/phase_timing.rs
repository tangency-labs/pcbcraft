//! Opt-in nested phase timers for engine command diagnostics (#646).
//!
//! Instrumented code wraps a step in [`timed`]. With the `command-phase-timing` feature, each
//! completed step is recorded on the current thread under the `/`-joined names of the steps
//! enclosing it, so the same helper reached from two callers is reported separately. Without the
//! feature, [`timed`] only runs its closure and [`take`] always returns an empty list, so normal
//! builds pay nothing. Work on other threads is not attributed to the calling command.

use std::time::Duration;

/// Whether this build records phases; diagnostics state it in their reports.
pub const ENABLED: bool = cfg!(feature = "command-phase-timing");

/// One completed phase: its path from the outermost open phase, nesting depth (0 for an
/// outermost phase) and elapsed wall time, including every phase nested inside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phase {
    /// Enclosing phase names and this phase's name, joined by `/`.
    pub path: String,
    /// Number of phases that were open when this one started.
    pub depth: usize,
    /// Elapsed time from entering to leaving the phase.
    pub elapsed: Duration,
}

/// Completed phases retained per thread before further ones are counted as dropped.
#[cfg(feature = "command-phase-timing")]
const MAX_RECORDED: usize = 65_536;

#[cfg(feature = "command-phase-timing")]
std::thread_local! {
    static OPEN: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
    static DONE: std::cell::RefCell<(Vec<Phase>, usize)> = const { std::cell::RefCell::new((Vec::new(), 0)) };
}

/// Closes the innermost open phase even when its work returns early or unwinds.
#[cfg(feature = "command-phase-timing")]
struct Open {
    start: web_time::Instant,
}

#[cfg(feature = "command-phase-timing")]
impl Drop for Open {
    /// Record the phase under its enclosing path, then pop it. Recording stops at
    /// [`MAX_RECORDED`] retained phases; later ones only increment the dropped count.
    fn drop(&mut self) {
        let elapsed = self.start.elapsed();
        let (path, depth) = OPEN.with(|open| {
            let mut open = open.borrow_mut();
            let path = open.join("/");
            open.pop();
            (path, open.len())
        });
        DONE.with(|done| {
            let (phases, dropped) = &mut *done.borrow_mut();
            if phases.len() < MAX_RECORDED {
                phases.push(Phase { path, depth, elapsed });
            } else {
                *dropped += 1;
            }
        });
    }
}

/// Run `work` as the named phase and return its result. Records only with the
/// `command-phase-timing` feature; otherwise this is a plain call.
#[inline(always)]
pub(crate) fn timed<T>(phase: &'static str, work: impl FnOnce() -> T) -> T {
    #[cfg(feature = "command-phase-timing")]
    {
        OPEN.with(|open| open.borrow_mut().push(phase));
        let _open = Open { start: web_time::Instant::now() };
        work()
    }
    #[cfg(not(feature = "command-phase-timing"))]
    {
        let _ = phase;
        work()
    }
}

/// Return and clear this thread's completed phases in completion order (inner phases before the
/// phase enclosing them), with the number dropped past the retention limit since the last call.
/// Always empty without the `command-phase-timing` feature.
pub fn take() -> (Vec<Phase>, usize) {
    #[cfg(feature = "command-phase-timing")]
    {
        DONE.with(|done| std::mem::take(&mut *done.borrow_mut()))
    }
    #[cfg(not(feature = "command-phase-timing"))]
    {
        (Vec::new(), 0)
    }
}

#[cfg(all(test, feature = "command-phase-timing"))]
mod tests {
    use super::*;

    /// Nested phases carry their enclosing path and depth, an early error still closes its
    /// phase, and `take` clears the record.
    #[test]
    fn nested_phases_record_paths_and_close_on_error() {
        take();
        let result: Result<(), &str> = timed("outer", || {
            timed("inner", || ());
            timed("failing", || Err::<(), _>("refused"))?;
            timed("unreached", || ());
            Ok(())
        });
        assert_eq!(result, Err("refused"));
        timed("after", || ());
        let (phases, dropped) = take();
        let paths: Vec<_> = phases.iter().map(|phase| (phase.path.as_str(), phase.depth)).collect();
        assert_eq!(paths, [("outer/inner", 1), ("outer/failing", 1), ("outer", 0), ("after", 0)]);
        assert_eq!(dropped, 0);
        assert!(phases[2].elapsed >= phases[0].elapsed + phases[1].elapsed);
        assert_eq!(take(), (Vec::new(), 0));
    }
}
