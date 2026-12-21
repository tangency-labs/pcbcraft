//! Static usage ranks for the command catalog.
//!
//! Rank metadata sits beside the catalog, keyed by command ID, rather than inside the described
//! commands: descriptors, their contracts in `docs/schemas/command-contracts.json`,
//! `COMMAND_API_VERSION` and `catalog_revision` stay exactly as they are. MCP `list_commands`
//! reads it to decide which commands its compact list (`detail: false`) shows in full and which it
//! shortens or folds into one line per namespace when the catalog outgrows the response budget.
//!
//! [`SEEDED_USAGE_ORDER`] is hand-seeded around common schematic capture and board layout
//! workflows. To tune it from recorded command usage, feed per-command counts (from any log of
//! executed command IDs) to [`usage_order_from_counts`] and paste the IDs it returns over the
//! seed. A rank only orders discovery; it never changes what a command accepts or does.
//!
//! Pure Rust, without I/O, so it builds on `wasm32` like [`crate::command_search`].

use std::cmp::Reverse;

/// Engine and window command IDs from most to least used: rank 1 is the first entry. Commands
/// not listed are unranked and follow every ranked command, in discovery order. An ID the
/// serving catalog does not describe (a headless-only command in a live editor, say) is skipped.
pub const SEEDED_USAGE_ORDER: &[&str] = &[
    // Everyday schematic capture: place, wire, label, edit and check.
    "edit.undo",
    "schematic.place_part",
    "schematic.draw_wire",
    "schematic.connect_pins",
    "schematic.place_net_label",
    "schematic.move_symbol",
    "schematic.set_symbol_fields",
    "schematic.rotate_symbol",
    "schematic.move_items",
    "schematic.delete_items",
    "schematic.run_erc",
    "schematic.erc_report",
    "annotate.apply",
    "library.search",
    "library.resolve_part",
    "schematic.place_symbol",
    "schematic.place_resistor",
    "schematic.set_no_connect",
    "schematic.delete_wire",
    "schematic.place_text",
    "edit.redo",
    "annotate.preview",
    "schematic.add_hierarchical_label",
    "schematic.place_sheet",
    "sheet.create",
    "schematic.join_wires",
    "schematic.clean_up_wires",
    "schematic.check_no_connects",
    "schematic.place_unit",
    // Project hand-off from schematic to board.
    "project.new",
    "project.bom",
    "project.export_netlist",
    "app.update_pcb",
    "pcb.preview_update",
    "pcb.apply_update",
    // Board setup, placement, routing, pours, rules and outputs.
    "pcb.create_board",
    "pcb.set_board_setup",
    "pcb.assign_footprint",
    "pcb.place_assigned_footprints",
    "pcb.place_footprint",
    "pcb.set_footprint_transform",
    "pcb.move_items",
    "pcb.align_footprints",
    "pcb.placement_report",
    "pcb.board_statistics",
    "pcb.board_mass",
    "pcb.plan_route",
    "pcb.add_tracks",
    "pcb.add_via",
    "pcb.move_tracks",
    "pcb.delete_tracks",
    "pcb.unroute_connection",
    "pcb.set_track_width",
    "pcb.add_zone",
    "pcb.refill_zones",
    "pcb.set_zone",
    "pcb.set_rules",
    "pcb.route_rules",
    "pcb.check_design",
    "pcb.inspect_region",
    "pcb.find_matching_objects",
    "pcb.delete_items",
    "pcb.measure_routes",
    "pcb.route_quality_report",
    "pcb.export_fabrication",
    "pcb.export_assembly",
    "pcb.check_assembly",
    // Live editor navigation, inspection and files.
    "view.fit",
    "view.zoom",
    "view.select",
    "view.center",
    "view.highlight_net",
    "view.open_sheet",
    "view.set_layer",
    "view.zoom_to_selection",
    "ui.screenshot",
    "ui.inspect",
    "ui.click",
    "file.save",
    "file.open",
    "file.save_as",
    // Nets, clipboard, project and library upkeep.
    "nets.set_properties",
    "nets.inspect_classes",
    "net_classes.create",
    "net_classes.inspect",
    "schematic.copy",
    "schematic.paste",
    "pcb.copy",
    "pcb.paste",
    "project.rename",
    "project.compare_netlist",
    "part.set_fields",
    "parameter.set",
    "library.where_used",
    "library.read_symbol",
    "sheet.rename",
    "view.split",
];

/// The static usage rank of `id`, from 1 (most used), or `None` for an unranked command.
#[must_use]
pub fn usage_rank(id: &str) -> Option<u32> {
    SEEDED_USAGE_ORDER.iter().position(|ranked| *ranked == id).and_then(|position| u32::try_from(position + 1).ok())
}

/// A tuned usage order from recorded `(command ID, uses)` counts, most used first, for pasting
/// over [`SEEDED_USAGE_ORDER`]. Equal counts, including commands never recorded, keep their
/// seeded order; IDs that are neither recorded nor seeded are left out (they stay unranked), and
/// repeated IDs in `counts` add up.
#[must_use]
pub fn usage_order_from_counts(counts: &[(&str, u64)]) -> Vec<String> {
    let mut totals: Vec<(String, u64)> = SEEDED_USAGE_ORDER.iter().map(|id| ((*id).to_owned(), 0)).collect();
    for &(id, uses) in counts {
        match totals.iter_mut().find(|(known, _)| known == id) {
            Some((_, total)) => *total = total.saturating_add(uses),
            None => totals.push((id.to_owned(), uses)),
        }
    }
    totals.sort_by_key(|(id, uses)| (Reverse(*uses), usage_rank(id).unwrap_or(u32::MAX), id.clone()));
    totals.into_iter().map(|(id, _)| id).collect()
}

#[cfg(test)]
mod tests;
