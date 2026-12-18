//! Shared Craft plugin host boundary (`docs/RFC/plugin-host.md`).
//!
//! This module exercises the optional `craft-plugin` and native `craft-plugin-wasm` dependencies
//! behind the `plugins` feature without adding runtime behavior.

pub use craft_plugin::PluginHost;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub use craft_plugin_wasm::RuntimeOptions;
