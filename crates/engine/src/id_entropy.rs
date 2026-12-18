//! Entropy for new persistent identities: project, sheet, board, layer, record and field IDs.
//!
//! Every engine site that invents a random identity fills its bytes through [`fill`]. By
//! default that is the operating system's generator, so interactive edits keep receiving
//! unpredictable IDs. An import that must give the same output for the same source installs a
//! [`SeededScope`] for its duration; while it is alive, [`fill`] on that thread instead draws
//! from a SHA-256 counter stream seeded by the source content.
//!
//! The override is thread-local: other sessions, worker threads and concurrent imports keep
//! their own state and are never affected. Scopes nest; dropping one restores the stream (and
//! position) that was active when it was installed. Seeded IDs are only as unique as their
//! seeds, so a scope must be seeded with everything that distinguishes its source.

use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::marker::PhantomData;

/// Domain separation so seeds from this module cannot collide with other SHA-256 uses.
const SEED_DOMAIN: &[u8] = b"pcbcraft-id-entropy/1";

thread_local! {
    static SEEDED: RefCell<Option<Stream>> = const { RefCell::new(None) };
}

/// A deterministic counter-mode SHA-256 byte stream.
struct Stream {
    seed: [u8; 32],
    counter: u64,
}

impl Stream {
    /// Fill `out` with the next blocks of `SHA-256(seed || counter)`, advancing one counter
    /// step per 32-byte block so later requests never reuse earlier output.
    fn fill(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(32) {
            let block = Sha256::new().chain_update(self.seed).chain_update(self.counter.to_le_bytes()).finalize();
            chunk.copy_from_slice(&block[..chunk.len()]);
            self.counter = self.counter.wrapping_add(1);
        }
    }
}

/// Fill `bytes` with entropy for a new identity: the current thread's seeded stream when a
/// [`SeededScope`] is active, otherwise the operating system's generator. Only the system
/// generator can fail.
pub fn fill(bytes: &mut [u8]) -> Result<(), getrandom::Error> {
    let seeded = SEEDED.with(|cell| cell.borrow_mut().as_mut().map(|stream| stream.fill(bytes)).is_some());
    if seeded { Ok(()) } else { getrandom::fill(bytes) }
}

/// While alive, makes [`fill`] on the creating thread deterministic. Dropping it restores the
/// previous state, including an enclosing scope's stream position. The guard cannot be sent
/// to another thread, because the override it restores belongs to the thread that made it.
#[must_use = "the seeded stream is removed as soon as the scope is dropped"]
pub struct SeededScope {
    previous: Option<Stream>,
    _thread_bound: PhantomData<*const ()>,
}

impl SeededScope {
    /// Install a stream seeded by `parts`. Each part is length-prefixed before hashing, so
    /// `["ab", "c"]` and `["a", "bc"]` give different streams.
    pub fn new(parts: &[&[u8]]) -> Self {
        let mut hash = Sha256::new().chain_update(SEED_DOMAIN);
        for part in parts {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part);
        }
        let stream = Stream { seed: hash.finalize().into(), counter: 0 };
        let previous = SEEDED.with(|cell| cell.replace(Some(stream)));
        Self { previous, _thread_bound: PhantomData }
    }
}

impl Drop for SeededScope {
    fn drop(&mut self) {
        let previous = self.previous.take();
        SEEDED.with(|cell| *cell.borrow_mut() = previous);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw() -> [u8; 16] {
        let mut bytes = [0; 16];
        fill(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn unseeded_ids_stay_random_and_a_dropped_scope_restores_that() {
        assert_ne!(draw(), draw());
        let seeded = {
            let _scope = SeededScope::new(&[b"source"]);
            [draw(), draw()]
        };
        assert_ne!(seeded[0], seeded[1]);
        let again = {
            let _scope = SeededScope::new(&[b"source"]);
            [draw(), draw()]
        };
        assert_eq!(seeded, again);
        let other = {
            let _scope = SeededScope::new(&[b"other source"]);
            draw()
        };
        assert_ne!(seeded[0], other);
        // After the scopes end, the system generator is back: neither repeats the seeded stream.
        let (a, b) = (draw(), draw());
        assert_ne!(a, b);
        assert!(!seeded.contains(&a) && !seeded.contains(&b));
        assert_ne!(crate::fresh_id().unwrap(), crate::fresh_id().unwrap());
    }

    #[test]
    fn nested_scope_resumes_the_outer_stream_and_other_threads_are_unaffected() {
        let reference = {
            let _outer = SeededScope::new(&[b"outer"]);
            [draw(), draw()]
        };
        let _outer = SeededScope::new(&[b"outer"]);
        let first = draw();
        {
            let _inner = SeededScope::new(&[b"inner"]);
            draw();
        }
        assert_eq!([first, draw()], reference);
        let elsewhere = std::thread::spawn(|| [draw(), draw()]).join().unwrap();
        assert_ne!(elsewhere[0], elsewhere[1]);
        assert!(!reference.contains(&elsewhere[0]));
    }

    #[test]
    fn seed_parts_are_length_delimited() {
        let joined = {
            let _scope = SeededScope::new(&[b"ab", b"c"]);
            draw()
        };
        let split = {
            let _scope = SeededScope::new(&[b"a", b"bc"]);
            draw()
        };
        assert_ne!(joined, split);
    }
}
