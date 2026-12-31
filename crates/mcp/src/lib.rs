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

/// Recognize the explicit native I/O mode so editor hosts can defer it off the UI thread and
/// apply their endpoint's permission and cancellation policy before any path is read.
#[cfg(not(target_arch = "wasm32"))]
pub fn is_saved_where_used(request: &serde_json::Value) -> bool {
    request["method"] == "engine.execute"
        && request["params"]["command"] == pcbcraft_engine::library::sources::WHERE_USED
        && request["params"]["params"].get("project_paths").is_some()
}

/// Run and serialize the same storage query as Library Preview, with caller-owned cancellation.
#[cfg(not(target_arch = "wasm32"))]
pub fn search_saved_where_used(params: &serde_json::Value, cancelled: impl Fn() -> bool) -> Result<serde_json::Value, Failure> {
    let report = pcbcraft_storage::where_used::Query::from_params(params)?.search(cancelled)?;
    serde_json::to_value(report).map_err(|error| Failure::new(pcbcraft_engine::error_codes::ErrorCode::Unavailable, error.to_string()))
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod net_registry_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod timing_tests;
