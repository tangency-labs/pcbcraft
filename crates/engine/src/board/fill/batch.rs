//! Ordered independent work within one priority or thermal pass.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) const LIMIT: usize = 8;

/// Effective worker count for `item_count` independent fill tasks: `0` requests available
/// cores, capped at 16 and the shared native pool size.
/// Returns `1` on `wasm32`, for empty/single-item batches, when `workers == 1`, or when no
/// native pool is available.
pub(super) fn active_workers(workers: usize, item_count: usize) -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (workers, item_count);
        1
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let active = super::super::parallel::effective_workers(workers, item_count, 1);
        if active <= 1 {
            return 1;
        }
        let Some(pool) = pool() else { return 1 };
        let threads = pool.current_num_threads();
        if threads < 2 { 1 } else { active.min(threads) }
    }
}

/// Publish each completed zone immediately when work runs sequentially.
/// Only group peers when the native pool can actually run them together.
pub(super) fn zone_groups<T>(peers: &[T], workers: usize) -> std::slice::Chunks<'_, T> {
    #[cfg(not(target_arch = "wasm32"))]
    if active_workers(workers, peers.len()) > 1 {
        return peers.chunks(LIMIT);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = workers;
    peers.chunks(1)
}

/// Each task owns its output. Collect in input order, including errors, so
/// completion order cannot change the graph, diagnostics or first failure.
/// Uses at most `workers` threads from the bounded native pool (`0` requests
/// available cores, capped at 16). Browser workers, single-worker requests,
/// and hosts without spare threads process the same inputs sequentially on
/// the calling thread.
pub(super) fn ordered<T, U>(items: &[T], workers: usize, compute: impl Fn(&T) -> U + Sync) -> Vec<U>
where
    T: Sync,
    U: Send,
{
    #[cfg(not(target_arch = "wasm32"))]
    {
        let worker_count = active_workers(workers, items.len());
        if worker_count > 1
            && let Some(pool) = pool()
        {
            let next = AtomicUsize::new(0);
            let mut per_worker: Vec<Vec<(usize, U)>> = (0..worker_count).map(|_| Vec::new()).collect();
            let next_ref = &next;
            let compute_ref = &compute;
            let slots = per_worker.as_mut_slice();
            pool.scope(|scope| {
                for slot in slots {
                    scope.spawn(move |_| {
                        loop {
                            let index = next_ref.fetch_add(1, Ordering::Relaxed);
                            let Some(item) = items.get(index) else { break };
                            slot.push((index, compute_ref(item)));
                        }
                    });
                }
            });
            let mut all: Vec<(usize, U)> = per_worker.into_iter().flatten().collect();
            all.sort_unstable_by_key(|(index, _)| *index);
            return all.into_iter().map(|(_, value)| value).collect();
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = workers;
    items.iter().map(compute).collect()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    static TEST_FORCE_NO_POOL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run `f` with the shared native fill thread pool forced unavailable on the current test thread,
/// restoring the previous override on return or panic.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) fn with_unavailable_pool<R>(f: impl FnOnce() -> R) -> R {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_FORCE_NO_POOL.with(|flag| flag.set(self.0));
        }
    }
    let prev = TEST_FORCE_NO_POOL.with(|flag| flag.replace(true));
    let _reset = Reset(prev);
    f()
}

/// Bound simultaneous kernel copies across all open boards. Thread creation
/// failures leave the sequential path available even on restricted hosts.
#[cfg(not(target_arch = "wasm32"))]
fn pool() -> Option<&'static rayon::ThreadPool> {
    #[cfg(test)]
    if TEST_FORCE_NO_POOL.with(std::cell::Cell::get) {
        return None;
    }
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        let count = super::super::parallel::default_worker_count().min(super::super::parallel::MAX_WORKERS);
        if count < 2 {
            return None;
        }
        rayon::ThreadPoolBuilder::new().num_threads(count).thread_name(|i| format!("copper-fill-{i}")).build().ok()
    })
    .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequential_progress_precedes_the_next_peer() {
        let caller = std::thread::current().id();
        let mut reported = 0;
        for group in zone_groups(&[0, 1, 2], 1) {
            assert_eq!(group.len(), 1);
            let results = ordered(group, 1, |&zone| {
                assert_eq!(std::thread::current().id(), caller);
                assert_eq!(reported, zone);
                zone
            });
            reported += results.len();
        }
        assert_eq!(reported, 3);
    }

    #[test]
    fn ordered_honors_worker_cap_and_preserves_input_order() {
        assert_eq!(active_workers(1, 100), 1);
        assert_eq!(active_workers(8, 0), 1);
        assert_eq!(active_workers(8, 1), 1);
        #[cfg(target_arch = "wasm32")]
        {
            assert_eq!(active_workers(8, 100), 1);
            assert_eq!(active_workers(0, 100), 1);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            assert!(active_workers(0, 100) <= crate::board::parallel::MAX_WORKERS);
            assert!(active_workers(usize::MAX, 100) <= crate::board::parallel::MAX_WORKERS);
            assert!(active_workers(2, 100) <= 2);
        }

        let items: Vec<usize> = (0..40).collect();
        let expected: Vec<usize> = items.iter().map(|&x| x * 3 + 1).collect();
        for workers in [0, 1, 2, 4, 8, usize::MAX] {
            let actual = ordered(&items, workers, |&x| x * 3 + 1);
            assert_eq!(actual, expected, "workers={workers}");
        }

        let caller = std::thread::current().id();
        let serial = ordered(&items, 1, |&x| {
            assert_eq!(std::thread::current().id(), caller);
            x * 3 + 1
        });
        assert_eq!(serial, expected);

        let current = std::sync::atomic::AtomicUsize::new(0);
        let peak = std::sync::atomic::AtomicUsize::new(0);
        let actual = ordered(&items, 2, |&x| {
            let now = current.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            peak.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
            #[cfg(not(target_arch = "wasm32"))]
            std::thread::yield_now();
            current.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            x * 3 + 1
        });
        assert_eq!(actual, expected);
        assert!(peak.load(std::sync::atomic::Ordering::SeqCst) <= 2);
    }
}
