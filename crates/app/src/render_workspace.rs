//! Read-only board inspection hosted in an ordinary editor pane.

#[cfg(not(target_arch = "wasm32"))]
mod components;
#[cfg(not(target_arch = "wasm32"))]
mod copper;
#[cfg(not(target_arch = "wasm32"))]
mod gpu;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
mod pours;
#[cfg(not(target_arch = "wasm32"))]
mod raytrace;
#[cfg(not(target_arch = "wasm32"))]
mod scene;
#[cfg(not(target_arch = "wasm32"))]
pub mod snapshot;
#[cfg(not(target_arch = "wasm32"))]
mod surfaces;
#[cfg(not(target_arch = "wasm32"))]
mod thumbnail;
#[cfg(all(feature = "performance-harness", not(target_arch = "wasm32")))]
pub(crate) use native::bench as scene_bench;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) use native::wait_for_preview;
#[cfg(not(target_arch = "wasm32"))]
pub(super) use native::{Browse, State, Worker};
#[cfg(not(target_arch = "wasm32"))]
pub(super) use thumbnail::Thumbnail;

/// The browser build keeps the workspace unavailable until its geometry backend is qualified.
#[cfg(target_arch = "wasm32")]
#[derive(Debug)]
pub(super) struct State;

#[cfg(target_arch = "wasm32")]
impl State {
    /// Preserve the placeholder type in the shared pane lifecycle.
    pub(super) fn fork(&self) -> Self {
        Self
    }
}
