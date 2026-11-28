//! Cooperative browser transport for a zoned editor DRC, owned by its existing queue entry.
use pcbcraft_engine::{
    board::{
        drc::{
            CheckProgress,
            browser::{self, Card},
        },
        view::BoardTarget,
    },
    persistence::DocumentsEncoder,
};
use std::collections::btree_map;

#[cfg(target_arch = "wasm32")]
use super::browser_worker as wire;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) use test_wire as wire;

const RECORDS: usize = 256;

pub(super) struct Transfer {
    target: BoardTarget,
    encoder: Option<DocumentsEncoder>,
    files: Option<btree_map::IntoIter<String, Vec<u8>>>,
    file: Option<(String, Vec<u8>, usize)>,
    worker: Option<u32>,
    bytes: usize,
    reader: browser::Reader,
}

impl Transfer {
    /// Retain the captured encoder but do not walk it or start a worker from the input handler.
    pub fn new(encoder: DocumentsEncoder, target: BoardTarget) -> Self {
        Self { target, encoder: Some(encoder), files: None, file: None, worker: None, bytes: 0, reader: browser::Reader::default() }
    }

    /// The worker computes a complete report, so no estimated percent is presented as progress.
    pub fn progress(&self) -> CheckProgress {
        let stage = if self.encoder.is_some() || self.files.is_some() { "Sending check snapshot" } else { "Checking captured board" };
        CheckProgress { stage, completed: 0, total: 1 }
    }

    /// Service one transport unit. The owning queue drops this state on cancel or revocation.
    pub fn poll(&mut self) -> Option<Result<Card, String>> {
        match self.step() {
            Ok(Some(card)) => Some(Ok(card)),
            Err(error) => Some(Err(error)),
            Ok(None) => None,
        }
    }

    /// Encode at most a record batch or copy one small slice, then return control. Receive
    /// a limited number of small frames, never a full JSON/project/result validation pass.
    fn step(&mut self) -> Result<Option<Card>, String> {
        if let Some(encoder) = &mut self.encoder {
            if let Some(files) = encoder.step(RECORDS)? {
                self.encoder = None;
                self.files = Some(files.into_iter());
            }
            return Ok(None);
        }
        let id = match self.worker {
            Some(id) => id,
            None => {
                let id = wire::start_check(self.target)?;
                self.worker = Some(id);
                id
            }
        };
        if let Some(files) = &mut self.files {
            if self.file.is_none()
                && let Some((path, bytes)) = files.next()
            {
                self.bytes = self.bytes.saturating_add(bytes.len());
                if self.bytes > browser::MAX_BYTES {
                    return Err("Isolated checker request exceeds its transport bound.".into());
                }
                self.file = Some((path, bytes, 0));
            }
            if let Some((path, bytes, offset)) = &mut self.file {
                let end = (*offset + browser::CHUNK_BYTES).min(bytes.len());
                wire::send(id, path, bytes.len(), *offset, &bytes[*offset..end])?;
                *offset = end;
                if end == bytes.len() {
                    self.file = None;
                }
            } else {
                wire::run(id)?;
                self.files = None;
            }
            return Ok(None);
        }
        for _ in 0..8 {
            let Some(frame) = wire::next(id) else { break };
            if let Some(text) = frame.strip_prefix('F') {
                self.reader.push(text)?;
            } else if frame == "O" {
                return self.reader.finish().map(Some);
            } else {
                return Err(frame.strip_prefix('E').unwrap_or(&frame).to_owned());
            }
        }
        Ok(None)
    }
}

impl Drop for Transfer {
    /// Closing or replacing a request retires its worker even during a partial send or reply.
    fn drop(&mut self) {
        if let Some(id) = self.worker.take() {
            wire::cancel(id);
        }
    }
}

// Native tests drive the same Transfer and queue; calculation is released explicitly outside poll.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(in crate::board_drc) mod test_wire {
    use super::*;
    use pcbcraft_engine::persistence::Documents;
    use std::{
        cell::RefCell,
        collections::{BTreeMap, VecDeque},
    };

    struct Worker {
        target: BoardTarget,
        docs: Documents,
        running: bool,
        output: VecDeque<String>,
    }

    thread_local! {
        static WORKERS: RefCell<BTreeMap<u32, Worker>> = const { RefCell::new(BTreeMap::new()) };
    }

    pub fn start_check(target: BoardTarget) -> Result<u32, String> {
        WORKERS.with_borrow_mut(|workers| {
            let id = workers.last_key_value().map_or(1, |(id, _)| id + 1);
            workers.insert(id, Worker { target, docs: Documents::new(), running: false, output: VecDeque::new() });
            Ok(id)
        })
    }

    pub fn send(id: u32, path: &str, size: usize, offset: usize, bytes: &[u8]) -> Result<(), String> {
        WORKERS.with_borrow_mut(|workers| {
            let worker = workers.get_mut(&id).ok_or("test worker retired")?;
            let doc = worker.docs.entry(path.into()).or_insert_with(|| Vec::with_capacity(size));
            assert_eq!(doc.len(), offset);
            assert!(bytes.len() <= browser::CHUNK_BYTES);
            doc.extend_from_slice(bytes);
            Ok(())
        })
    }

    pub fn run(id: u32) -> Result<(), String> {
        WORKERS.with_borrow_mut(|workers| {
            workers.get_mut(&id).ok_or("test worker retired")?.running = true;
            Ok(())
        })
    }

    pub fn next(id: u32) -> Option<String> {
        WORKERS.with_borrow_mut(|workers| workers.get_mut(&id)?.output.pop_front())
    }

    pub fn cancel(id: u32) {
        WORKERS.with_borrow_mut(|workers| {
            workers.remove(&id);
        });
    }

    /// Distinguish encoding/chunk transfer from the isolated work and terminal delivery.
    pub fn running() -> bool {
        WORKERS.with_borrow(|workers| workers.values().any(|worker| worker.running))
    }

    /// Complete the same worker computation as the web entry point, without publishing it.
    pub fn complete() -> Result<(), String> {
        WORKERS.with_borrow_mut(|workers| {
            let worker = workers.values_mut().find(|worker| worker.running).ok_or("no captured worker request")?;
            let address = serde_json::to_string(&worker.target).map_err(|e| e.to_string())?;
            browser::execute(&worker.docs, &address, &mut |frame| {
                worker.output.push_back(format!("F{frame}"));
                Ok(())
            })?;
            worker.output.push_back("O".into());
            Ok(())
        })
    }
}
