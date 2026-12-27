//! Read-only board inspection hosted in an ordinary editor pane.

mod components;
mod copper;
#[cfg(not(target_arch = "wasm32"))]
mod enclosure;
mod gpu;
mod inspection;
#[cfg(not(target_arch = "wasm32"))]
mod models;
mod native;
#[cfg(not(target_arch = "wasm32"))]
mod pick;
mod pours;
#[cfg(not(target_arch = "wasm32"))]
mod raytrace;
mod scene;
#[cfg(not(target_arch = "wasm32"))]
pub mod snapshot;
#[cfg(not(target_arch = "wasm32"))]
pub mod step_export;
mod surfaces;
#[cfg(not(target_arch = "wasm32"))]
mod thumbnail;
#[cfg(not(target_arch = "wasm32"))]
pub(super) use models::Models;
#[cfg(all(feature = "performance-harness", not(target_arch = "wasm32")))]
pub(crate) use native::bench as scene_bench;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) use native::wait_for_preview;
pub(super) use native::{Browse, State, Worker};
#[cfg(not(target_arch = "wasm32"))]
pub(super) use thumbnail::Thumbnail;
