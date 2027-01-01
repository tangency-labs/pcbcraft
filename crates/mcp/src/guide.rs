//! The schematic-to-PCB workflow guide, served as the MCP resource [`WORKFLOW_GUIDE_URI`] (#1078).
//!
//! It names the commands of each step from the engine's own command IDs, each with its catalog
//! title, and ends with the `describe_commands` calls that fetch all of their parameters, so an
//! agent can start a small design without browsing the whole catalog. The tests check every
//! named command against the catalog, so a renamed or removed command fails them.

use pcbcraft_engine::{
    ADD_DRAWING, APPLY_UPDATE, ASSIGN_FOOTPRINT, CHECK_DESIGN, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINTS, PLACE_SYMBOL,
    PREVIEW_UPDATE, SET_FOOTPRINT_TRANSFORM, board, command, erc, library, net_labels,
};
use serde_json::json;

use crate::{COMPACT_LIST_BUDGET, MAX_DESCRIBE_COMMANDS};

/// Descriptor characters one of the guide's `describe_commands` calls may hold: the compact list
/// budget less room for the metadata part beside the descriptors.
const BATCH_BUDGET: usize = COMPACT_LIST_BUDGET - 1_000;

/// Where `resources/read` serves the guide.
pub(crate) const WORKFLOW_GUIDE_URI: &str = "pcbcraft://guides/schematic-to-pcb";

/// The guide's steps in order: a name, the commands it uses and how to use them.
const STEPS: &[(&str, &[&str], &str)] = &[
    (
        "Place parts",
        &[library::sources::SEARCH, PLACE_SYMBOL],
        "Search the libraries for a symbol, then place it with the library, revision and digest the search returns. Power symbols are symbols too.",
    ),
    ("Wire", &[CONNECT_PINS, net_labels::ADD], "Connect nearby pins with wires. Use labels where they clarify the signal path."),
    ("Check the schematic", &[erc::RUN], "Run the electrical rules check and fix what it finds."),
    ("Assign footprints", &[ASSIGN_FOOTPRINT], "Pin each part's footprint and its pin-to-pad mapping. No board is needed yet."),
    (
        "Set up the board",
        &[board::identity::CREATE_BOARD, INITIALIZE_BOARD_SETUP, ADD_DRAWING],
        "Create the board, give it copper layers, then draw a closed outline on its Board Outline layer.",
    ),
    (
        "Update the board from the schematic",
        &[PREVIEW_UPDATE, APPLY_UPDATE],
        "Preview the update, then apply it with the preview's plan token. A preview with blockers is applied only in part, and only when Preview or Apply names `exclude_changes` (an empty list is enough); Apply's `board_update_result` says how many changes remain, and `board_update_residual` lists them. When selected removals in `removal_safety` exceed its `limit` (after any `exclude_changes` passed to Preview or Apply), Apply refuses without changing the board and keeps the preview plan available; show the user the remaining removals and obtain their confirmation before retrying with `confirm_removals` set to `true`, or exclude removals with `exclude_changes`.",
    ),
    (
        "Place footprints",
        &[PLACE_ASSIGNED_FOOTPRINTS, SET_FOOTPRINT_TRANSFORM],
        "Place the assigned footprints as a group, then move or turn each one.",
    ),
    ("Route", &[board::route::PLAN_ROUTE, board::track::ADD_TRACKS], "Plan a route between two pads, then add the planned points as tracks."),
    ("Check the board", &[CHECK_DESIGN], "Run the design rules check and fix what it finds."),
];

/// The guide as Markdown: one numbered line per step, then the `describe_commands` calls that
/// fetch every command the steps name, in step order.
pub(crate) fn workflow_guide() -> String {
    let mut text = String::from(
        "# Schematic to PCB\n\nThe usual commands for a small design, from an empty project to a checked board. \
         Read pcbcraft-schematic with skill_reference before drawing. Inspect the project for IDs and the current revision before each edit.\n\n",
    );
    for (number, (name, commands, how)) in STEPS.iter().enumerate() {
        let names: Vec<String> = commands.iter().map(|id| reference(id)).collect();
        text.push_str(&format!("{}. {name}: {}. {how}\n", number + 1, names.join(", ")));
    }
    let ids: Vec<&str> = STEPS.iter().flat_map(|(_, commands, _)| commands.iter().copied()).collect();
    text.push_str("\nFetch the parameters of every command above with these calls; each reply stays within common tool output limits:\n\n");
    for batch in batches(&ids) {
        text.push_str(&format!("describe_commands {}\n", json!({"commands": batch})));
    }
    text
}

/// `ids` in order, split into `describe_commands` batches whose descriptors fit [`BATCH_BUDGET`]
/// characters, so no reply outgrows what clients that cannot open long tool results read (#636).
/// A command larger than the budget alone gets a batch of its own.
fn batches<'a>(ids: &[&'a str]) -> Vec<Vec<&'a str>> {
    let mut batches: Vec<Vec<&str>> = Vec::new();
    let mut used = 0;
    for &id in ids {
        let size = command(id).map_or(0, |found| found.to_json().to_string().chars().count()) + 1;
        match batches.last_mut() {
            Some(batch) if used + size <= BATCH_BUDGET && batch.len() < MAX_DESCRIBE_COMMANDS => {
                batch.push(id);
                used += size;
            }
            _ => {
                batches.push(vec![id]);
                used = size;
            }
        }
    }
    batches
}

/// A command in backticks with its catalog title, or the ID alone if the catalog lacks it.
fn reference(id: &str) -> String {
    command(id).map_or_else(|| format!("`{id}`"), |found| format!("`{id}` ({})", found.title))
}
