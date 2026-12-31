//! Publish an independent archive for the local CraftX adapter without saving the guest project.
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

use pcbcraft_engine::{Session, persistence::encode_packed};

pub(super) struct Publisher {
    path: PathBuf,
    submitted_revision: Option<u64>,
    pending: Option<Receiver<Result<(), String>>>,
}

impl Publisher {
    /// The launcher alone selects a new, dedicated snapshot path for this process.
    pub(super) fn new(path: impl Into<PathBuf>) -> Result<Self, String> {
        let path = path.into();
        if !path.is_absolute() || path.extension().and_then(|extension| extension.to_str()) != Some("pc") || path.exists() {
            return Err("Choose a new absolute .pc path in the dedicated CraftX directory.".into());
        }
        Ok(Self { path, submitted_revision: None, pending: None })
    }

    /// Keep one immutable snapshot in flight. New edits coalesce into the next submission.
    pub(super) fn poll(&mut self, ctx: &egui::Context, session: &Session) {
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(75));
                    return;
                }
                Ok(Err(message)) => eprintln!("PCBcraft CraftX snapshot: {message}"),
                Err(TryRecvError::Disconnected) => eprintln!("PCBcraft CraftX snapshot worker exited"),
                Ok(Ok(())) => {}
            }
            self.pending = None;
        }
        let revision = session.revision();
        if self.submitted_revision == Some(revision) {
            return;
        }
        let Some(project) = session.snapshot() else { return };
        let path = self.path.clone();
        let (send, receive) = mpsc::channel();
        self.submitted_revision = Some(revision);
        match std::thread::Builder::new().name("craftx-snapshot".into()).spawn(move || {
            let result = encode_packed(project).and_then(|archive| replace(&path, &archive).map_err(|error| error.to_string()));
            let _ = send.send(result);
        }) {
            Ok(_) => {
                self.pending = Some(receive);
                ctx.request_repaint_after(Duration::from_millis(75));
            }
            Err(error) => eprintln!("PCBcraft CraftX snapshot worker: {error}"),
        }
    }
}

/// A publisher can read either revision, never a partly written project.
fn replace(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let directory = path.parent().ok_or_else(|| std::io::Error::other("Snapshot path needs a parent"))?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    staged.write_all(bytes)?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}
