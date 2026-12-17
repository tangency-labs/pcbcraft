//! Ordered independent work within one priority or thermal pass.

pub(super) const LIMIT: usize = 8;

/// Each task owns its output. Collect in input order, including errors, so
/// completion order cannot change the graph, diagnostics or first failure.
/// Nested work shares the same bounded native pool. Browser workers and
/// hosts without spare threads process the same inputs sequentially.
pub(super) fn ordered<T: Sync, U: Send>(items: &[T], compute: impl Fn(&T) -> U + Sync + Send) -> Vec<U> {
    #[cfg(not(target_arch = "wasm32"))]
    if items.len() > 1 {
        use rayon::prelude::*;
        if let Some(pool) = pool() {
            return pool.install(|| items.par_iter().map(compute).collect());
        }
    }
    items.iter().map(compute).collect()
}

/// Bound simultaneous kernel copies across all open boards. Thread creation
/// failures leave the sequential path available even on restricted hosts.
#[cfg(not(target_arch = "wasm32"))]
fn pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        let count = std::thread::available_parallelism().ok()?.get().min(32);
        if count < 2 {
            return None;
        }
        rayon::ThreadPoolBuilder::new().num_threads(count).thread_name(|i| format!("copper-fill-{i}")).build().ok()
    })
    .as_ref()
}
