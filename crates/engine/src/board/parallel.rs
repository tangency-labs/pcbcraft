//! Bounded multi-threaded fan-out for read-only board checks and copper connectivity.
//!
//! Native targets use scoped standard-library threads (`std::thread::scope`) with dynamic
//! chunk claiming and deterministic chunk-order collection so results match single-threaded
//! execution regardless of worker count. WebAssembly targets (`wasm32`) always fall back to
//! single-threaded execution so browser and WASI builds require no thread support.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicUsize, Ordering};

/// Bound thread fan-out and per-worker scratch even for oversized public requests.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const MAX_WORKERS: usize = 16;

/// Default worker request: available parallelism on native targets, `1` on WebAssembly.
/// Each pass further limits this request to at most 16 workers.
pub fn default_worker_count() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::thread::available_parallelism().map(std::num::NonZeroUsize::get).unwrap_or(1)
    }
    #[cfg(target_arch = "wasm32")]
    {
        1
    }
}

/// Clamp a requested worker count to a useful value for `item_count` items.
/// `requested == 0` selects [`default_worker_count`]. Always returns `1` on `wasm32` or when
/// the workload is smaller than two minimum-sized chunks.
pub(crate) fn effective_workers(requested: usize, item_count: usize, min_items_per_worker: usize) -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (requested, item_count, min_items_per_worker);
        1
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let requested = if requested == 0 { default_worker_count() } else { requested };
        let floor = min_items_per_worker.max(1);
        if requested <= 1 || item_count < floor.saturating_mul(2) {
            return 1;
        }
        requested.min(item_count / floor).clamp(1, MAX_WORKERS)
    }
}

/// Process `0..total` in chunks of `chunk_size` and return one value per chunk in ascending
/// chunk order. Uses scoped threads on native targets when `workers > 1` and there are at
/// least two chunks; otherwise runs sequentially on the calling thread.
pub(crate) fn map_chunks<T: Send>(workers: usize, total: usize, chunk_size: usize, run: impl Fn(usize, usize) -> T + Sync) -> Vec<T> {
    if total == 0 {
        return Vec::new();
    }
    let chunk_size = chunk_size.max(1);
    let num_chunks = total.div_ceil(chunk_size);
    #[cfg(not(target_arch = "wasm32"))]
    if workers > 1 && num_chunks > 1 {
        let worker_count = workers.min(num_chunks).min(MAX_WORKERS);
        let next_chunk = AtomicUsize::new(0);
        let mut per_worker: Vec<Vec<(usize, T)>> = (0..worker_count).map(|_| Vec::new()).collect();
        std::thread::scope(|scope| {
            let next_chunk = &next_chunk;
            let run = &run;
            for slot in &mut per_worker {
                scope.spawn(move || {
                    loop {
                        let chunk = next_chunk.fetch_add(1, Ordering::Relaxed);
                        if chunk >= num_chunks {
                            break;
                        }
                        let start = chunk * chunk_size;
                        let end = (start + chunk_size).min(total);
                        slot.push((chunk, run(start, end)));
                    }
                });
            }
        });
        let mut all: Vec<(usize, T)> = per_worker.into_iter().flatten().collect();
        all.sort_unstable_by_key(|(chunk, _)| *chunk);
        return all.into_iter().map(|(_, value)| value).collect();
    }
    #[cfg(target_arch = "wasm32")]
    let _ = workers;
    (0..num_chunks)
        .map(|chunk| {
            let start = chunk * chunk_size;
            let end = (start + chunk_size).min(total);
            run(start, end)
        })
        .collect()
}

/// Process `0..total` in chunks of `chunk_size`, accumulating into one `T` per worker without
/// locks. Callers merge the returned worker accumulators in a deterministic order.
pub(crate) fn fold_workers<T: Send + Default>(workers: usize, total: usize, chunk_size: usize, run: impl Fn(usize, usize, &mut T) + Sync) -> Vec<T> {
    if total == 0 {
        return Vec::new();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let chunk_size = chunk_size.max(1);
        let num_chunks = total.div_ceil(chunk_size);
        if workers > 1 && num_chunks > 1 {
            let worker_count = workers.min(num_chunks).min(MAX_WORKERS);
            let next_chunk = AtomicUsize::new(0);
            let mut per_worker: Vec<T> = (0..worker_count).map(|_| T::default()).collect();
            std::thread::scope(|scope| {
                let next_chunk = &next_chunk;
                let run = &run;
                for slot in &mut per_worker {
                    scope.spawn(move || {
                        loop {
                            let chunk = next_chunk.fetch_add(1, Ordering::Relaxed);
                            if chunk >= num_chunks {
                                break;
                            }
                            let start = chunk * chunk_size;
                            let end = (start + chunk_size).min(total);
                            run(start, end, slot);
                        }
                    });
                }
            });
            return per_worker;
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (workers, chunk_size);
    let mut acc = T::default();
    run(0, total, &mut acc);
    vec![acc]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that small workloads stay serial and that WebAssembly never starts extra workers.
    #[test]
    fn effective_workers_bounds_and_wasm_fallback() {
        assert!(default_worker_count() >= 1);
        assert_eq!(effective_workers(1, 10_000, 64), 1);
        assert_eq!(effective_workers(8, 0, 64), 1);
        assert_eq!(effective_workers(8, 100, 64), 1);
        #[cfg(target_arch = "wasm32")]
        {
            assert_eq!(default_worker_count(), 1);
            assert_eq!(effective_workers(8, 10_000, 64), 1);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            assert_eq!(effective_workers(8, 10_000, 64), 8);
            assert_eq!(effective_workers(8, 200, 64), 3);
            assert_eq!(effective_workers(10_000, 10_000_000, 1), MAX_WORKERS);
            assert!(effective_workers(0, usize::MAX, 1) <= MAX_WORKERS);
        }
    }

    /// Compares each worker count with an independently chunked result in input order.
    #[test]
    fn map_chunks_preserves_chunk_order_across_worker_counts() {
        let expected: Vec<Vec<usize>> =
            (0..500usize).collect::<Vec<_>>().chunks(17).map(|slice| slice.iter().map(|&x| x * 3 + 1).collect()).collect();
        for workers in [1, 2, 4, 8] {
            let actual = map_chunks(workers, 500, 17, |start, end| (start..end).map(|x| x * 3 + 1).collect::<Vec<_>>());
            assert_eq!(actual, expected, "workers={workers}");
        }
        assert!(map_chunks(8, 0, 17, |start, end| start..end).is_empty());
    }

    /// Checks that worker-local folds cover every input exactly once.
    #[test]
    fn fold_workers_visits_every_index_exactly_once() {
        let expected: Vec<usize> = (0..1_000).collect();
        for workers in [1, 2, 4, 8] {
            let mut visited: Vec<usize> = fold_workers(workers, 1_000, 29, |start, end, acc: &mut Vec<usize>| {
                acc.extend(start..end);
            })
            .into_iter()
            .flatten()
            .collect();
            visited.sort_unstable();
            assert_eq!(visited, expected, "workers={workers}");
        }
        assert!(fold_workers(8, 0, 29, |_, _, _: &mut Vec<usize>| {}).is_empty());
    }
}
