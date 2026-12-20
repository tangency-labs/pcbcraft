//! Test-only control of desktop file jobs: saves wait for the test instead of a native picker.

use std::sync::mpsc;

use super::{Job, Outcome, ProjectFiles, StandIn, StandInSave, native};

impl ProjectFiles {
    /// Whether any abandoned open's worker or late result is still held.
    pub(crate) fn holds_stalled(&self) -> bool {
        !self.stalled.is_empty()
    }

    /// Leave a job running that only the test ends, as a worker stalled on an unresponsive disk
    /// would. The returned closure delivers a late result, the project opened from the given path
    /// or else a failure. It reports whether anyone received it, and false when the given project
    /// doesn't load.
    pub(crate) fn stall(
        &mut self,
        operation: &'static str,
        destination: Option<&str>,
        revision: u64,
    ) -> impl FnOnce(Option<&std::path::Path>) -> bool + use<> {
        let (send, receiver) = mpsc::channel();
        self.job = Some(Job { receiver, revision, operation, destination: destination.map(str::to_owned) });
        move |opened| {
            let late = opened.map_or(Err("late result".to_owned()), |path| native::load(path).map(Outcome::Opened));
            // A supplied project that fails to load must fail the test, not pass as a late failure.
            let loaded = opened.is_none() || late.is_ok();
            send.send(late).is_ok() && loaded
        }
    }

    /// Hold an open-picker job pending until the test cancels it, without starting an OS dialog.
    pub(crate) fn stall_open_picker(&mut self, ctx: &egui::Context, revision: u64) -> impl FnOnce() -> bool + use<> {
        let (send, receiver) = mpsc::channel();
        self.job = Some(Job { receiver, revision, operation: "open", destination: None });
        let picker = crate::native_picker::NativePicker::start(ctx);
        move || {
            drop(picker);
            send.send(Ok(Outcome::Cancelled)).is_ok()
        }
    }

    /// Send later saves to a stand-in the test finishes, instead of a worker with a native picker.
    pub(crate) fn use_stand_in(&mut self) {
        self.stand_in = Some(StandIn::default());
    }

    /// Deliver the real loader's result through the ordinary completion path without an OS picker.
    pub(crate) fn open_path_for_test(&mut self, path: &std::path::Path, revision: u64) {
        let (send, receiver) = mpsc::channel();
        let _ = send.send(native::load(path).map(Outcome::Opened));
        self.job = Some(Job { receiver, revision, operation: "open", destination: Some(path.display().to_string()) });
    }

    /// Whether a save is waiting for the test to finish it.
    pub(crate) fn stand_in_waiting(&self) -> bool {
        self.stand_in.as_ref().is_some_and(|stand_in| stand_in.pending.is_some())
    }

    /// Finish the waiting save as the worker would: in place when it has a destination, otherwise
    /// as though the person picked `path` as a new project folder.
    pub(crate) fn finish_stand_in(&mut self, path: std::path::PathBuf) {
        let Some(StandInSave { snapshot, previous, format, send }) = self.stand_in.as_mut().and_then(|stand_in| stand_in.pending.take()) else {
            return;
        };
        if previous.is_some() && format.is_none() {
            native::history::save_and_report(snapshot, previous, None, send, || {});
        } else {
            let result = native::save_new(snapshot, previous.as_ref(), format.unwrap_or_default(), path);
            let _ = send.send(result);
        }
    }

    /// End the waiting save as a dismissed picker (`None`) or a failure with that message.
    pub(crate) fn end_stand_in(&mut self, error: Option<&str>) {
        let Some(StandInSave { send, .. }) = self.stand_in.as_mut().and_then(|stand_in| stand_in.pending.take()) else { return };
        let _ = send.send(error.map_or(Ok(Outcome::Cancelled), |error| Err(error.to_owned())));
    }
}
