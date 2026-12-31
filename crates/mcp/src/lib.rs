//! PCBCraft's MCP server.
//!
//! JSON-RPC 2.0 over stdio (newline-delimited), implementing the MCP lifecycle, tools and resources.
//! Tools are thin wrappers over engine commands, so an agent does what the app's menus do, through
//! the same code. A live editor adds window commands, run by the window's own handlers. Agents
//! never touch project files.
//!
//! Adapted from SolidCraft's `crates/mcp` (see `ATTRIBUTION.md`).

mod backend;
mod compact;
#[cfg(not(target_arch = "wasm32"))]
pub mod design_check;
mod failure;
mod guide;
pub mod live;
mod server;
mod skills;
pub mod timing;
mod tools;

pub use backend::{
    Backend, COMPARE_BOARD, COMPARE_DESIGN, Catalog, Headless, IMPORT_KICAD, ImportKicad, LOCAL_VERSIONS, LocalVersions, ProjectVersions,
    RESTORE_LOCAL_VERSION, RESTORE_VERSION, ReadCopy, SAVE, SAVE_AS, Save, SaveAs, SavedProject, VERSIONS, WINDOW_NAMESPACES, is_window_command,
};
pub use compact::{COMPACT_LIST_BUDGET, compact_list_commands};
pub use failure::Failure;
pub use server::{PROTOCOL_VERSION, SUPPORTED_VERSIONS, Server};
pub use timing::{TIMING_ENV, TimingSink};
pub use tools::{EXECUTE_BATCH, MAX_BATCH_STEPS, MAX_DESCRIBE_COMMANDS, call_tool, tool_definitions};

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod net_registry_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod timing_tests;
