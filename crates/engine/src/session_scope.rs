//! Runtime authority for command dispatch. Project snapshots do not carry permission to edit.

use crate::{
    CANCEL_BOARD_SETUP_PREVIEW, CANCEL_UPDATE, CHECK_ASSEMBLY, CHECK_DESIGN, CommandError, EXPORT_ASSEMBLY, EXPORT_FABRICATION,
    EXPORT_STACKUP_IPC2581, EXPORT_TEST_POINTS, INSPECT_JUNCTION, INSPECT_LAYER_GROUPS, INSPECT_PAD_OPENINGS, PREVIEW_ASSEMBLY_PROFILE,
    PREVIEW_BOARD_SETUP, PREVIEW_STACKUP_IPC2581, PREVIEW_UPDATE, Session, annotation, board, clipboard, clipboard_text, command, design_rules, erc,
    library::{check, sources},
    net_classes, netlist, nets, no_connect, parameters, part_groups, part_instances, sheet_split, sheets,
};

/// Command access set by the host when a session is created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionScope {
    /// Inspect documents and run non-authoring commands, including session-local previews.
    ReadOnly,
    /// Run the normal command set, subject to each command's validation.
    #[default]
    Edit,
}

impl SessionScope {
    /// Stable spelling used in session discovery and inspection.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Edit => "edit",
        }
    }

    /// Whether a session with this scope admits command `id`: an edit session admits every
    /// command, and a read-only session only the reviewed reads of [`is_read_command`]. This
    /// is the check dispatch applies before refusing with `out_of_scope`, so discovery can
    /// report the same answer. Unknown ids are still refused by dispatch as unknown commands.
    pub fn admits(self, id: &str) -> bool {
        self == Self::Edit || is_read_command(id)
    }
}

impl Session {
    /// Start an empty session with a fixed command scope. Trusted hosts may load a snapshot;
    /// protocol requests cannot change the scope or use host lifecycle methods.
    pub fn with_scope(scope: SessionScope) -> Self {
        Self { scope, ..Self::default() }
    }

    /// The access scope this session was created with, independent of its open project.
    pub const fn scope(&self) -> SessionScope {
        self.scope
    }

    /// Allow reviewed read commands; new commands require explicit review before they are
    /// admitted to read-only sessions. Refuse before interpreting user-supplied edit parameters.
    pub(crate) fn authorize_command(&self, id: &str) -> Result<(), CommandError> {
        if self.scope.admits(id) {
            return Ok(());
        }
        let known = command(id).ok_or_else(|| CommandError::Unknown(id.to_owned()))?;
        Err(CommandError::OutOfScope { command: known.id })
    }
}

/// These commands return data or manage only ephemeral review state. In particular, Copy
/// returns data without setting a system clipboard. Export/publication preparation does
/// not write files, and netlist comparison only reads the text it is given. Annotation
/// preview keeps its proposal and Apply token only in the session. Running ERC replaces only
/// the session's runtime report. Sheet split, wire cleanup previews, and differential pair
/// suggestions cache no proposal. Junction inspection previews a detach on a disposable
/// candidate, and zone fill inspection starts no pour. The symbol
/// overlap check only measures drawings in the open snapshot, and sheet inspection only reads
/// one sheet of it. The fabrication connectivity check only reads the package it is given.
/// Library checks only report findings. Lifecycle lookup and inspection, and symbol definition reads, only read exact pinned or loaded content.
/// IPC-2581 stack review only replaces the session-local setup preview; adopting it through `pcb.set_board_setup` is an edit.
/// Relation listing and the reference feature catalog only resolve the open board's relations and native
/// features; relation previews, Apply and Cancel stay edit-only because they hold or spend a review token.
/// Applying annotation, splitting a sheet, cleaning up wires, loading or removing library
/// sources, adopting lifecycle assertions, pouring or removing zone fill, and Cut mutate state.
/// MCP also returns these read commands' own replies when a caller suppresses inspection.
pub fn is_read_command(id: &str) -> bool {
    matches!(
        id,
        no_connect::CHECK
            | erc::RUN
            | erc::REPORT
            | erc::power_tree::POWER_TREE
            | crate::schematic::overlaps::CHECK
            | clipboard_text::LABELS
            | clipboard_text::OUTLINE
            | clipboard::COPY
            | clipboard::blocks::CAPTURE
            | board::clipboard::COPY
            | sheets::page::LIST_TEMPLATES
            | crate::decoupling::INSPECT
            | crate::erc::voltage_rating::INSPECT
            | crate::review_comments::LIST
            | parameters::LIST
            | parameters::RESOLVE
            | annotation::PREVIEW
            | sheet_split::PREVIEW
            | sheet_split::PREVIEW_MERGE
            | crate::wire::cleanup::PREVIEW
            | INSPECT_JUNCTION
            | netlist::EXPORT_NETLIST
            | netlist::COMPARE_NETLIST
            | netlist::EXPORT_BOARD_NETLIST
            | PREVIEW_UPDATE
            | CANCEL_UPDATE
            | board::back_annotation::PREVIEW_REFERENCE_RENAME
            | board::back_annotation::PREVIEW_REFERENCE_RENUMBER
            | PREVIEW_BOARD_SETUP
            | CANCEL_BOARD_SETUP_PREVIEW
            | INSPECT_LAYER_GROUPS
            | EXPORT_STACKUP_IPC2581
            | PREVIEW_STACKUP_IPC2581
            | board::impedance::CALCULATE_IMPEDANCE
            | PREVIEW_ASSEMBLY_PROFILE
            | board::class_rules::ROUTE_RULES
            | board::preroute::PREROUTE_CHECK
            | board::census::CENSUS
            | board::circular_guide::INSPECT_GUIDES
            | board::replication::MATCH_BLOCK_TARGETS
            | board::region::INSPECT_REGION
            | board::matching_objects::FIND_MATCHING
            | board::connectivity_selection::RESOLVE
            | board::bus_selection::RESOLVE_BUS
            | board::via_nets::INSPECT_VIA_CONTACTS
            | board::power::TRACK_CAPACITY
            | board::power::CURRENT_NECKS
            | board::power::VOLTAGE_DROP
            | board::power::VOLTAGE_DROP_CONTEXT
            | board::placement_forces::PLACEMENT_FORCES
            | board::placement_report::PLACEMENT_REPORT
            | board::statistics::STATISTICS
            | board::swap_proposal::PROPOSE_SWAPS
            | board::mass::BOARD_MASS
            | board::model_states::INSPECT_MODEL_STATES
            | board::route_length::MEASURE_ROUTES
            | board::route_length::MEASURE_SIGNAL_PATH
            | board::impedance::ESTIMATE_IMPEDANCE
            | board::impedance::SOLVE_ROUTED_NET
            | board::route::PLAN_ROUTE
            | board::route_quality::ROUTE_QUALITY
            | board::fill::INSPECT_FILL
            | CHECK_DESIGN
            | board::reference_check::CHECK
            | board::plane_zone::PREVIEW_PLANE_ZONE
            | CHECK_ASSEMBLY
            | board::height::CHECK_HEIGHTS
            | board::drc::capability::CHECK_CAPABILITY
            | EXPORT_FABRICATION
            | crate::EXPORT_TEST_POINT_PLOT
            | EXPORT_TEST_POINTS
            | INSPECT_PAD_OPENINGS
            | EXPORT_ASSEMBLY
            | board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING
            | board::print_set::EXPORT_PRINT_SET
            | board::dxf::EXPORT_DXF
            | board::fabrication::drawing::EXPORT_FABRICATION_DRAWING
            | board::specctra::EXPORT_SPECCTRA_DSN
            | board::easyeda_export::EXPORT_EASYEDA_PRO
            | board::idf::EXPORT_IDF
            | board::fabrication::ipc2581::EXPORT_IPC2581
            | board::fabrication::review::connectivity::CHECK_CONNECTIVITY
            | crate::CHECK_OUTPUT_ORIGINS
            | crate::INSPECT_VARIANTS
            | crate::BOM
            | crate::EXPORT_BOM
            | crate::EXPORT_VARIANT_MATRIX
            | crate::CHECK_BOM
            | crate::COMPARE_BOM
            | net_classes::INSPECT
            | design_rules::INSPECT
            | design_rules::KINDS
            | crate::rule_set::EXPORT
            | crate::rule_set::EXPORT_TEMPLATE
            | crate::rule_set::PREVIEW
            | crate::rule_set::DIFF
            | crate::rule_set::EXPORT_CSV
            | crate::rule_set::PREVIEW_CSV
            | net_classes::RESOLVE
            | nets::INSPECT_CLASSES
            | nets::FIND_CLASS_CANDIDATES
            | nets::intent::INSPECT
            | nets::SHEET_OVERVIEW
            | crate::page_references::LIST
            | crate::schematic_pdf::EXPORT_PDF
            | crate::easyeda_export::EXPORT_SCHEMATIC
            | crate::net_labels::bus::INSPECT
            | crate::buses::INSPECT
            | crate::schematic::sheet_inspect::INSPECT_SHEET
            | nets::INSPECT_APPEARANCE
            | nets::PROPOSE_PAIRS
            | part_groups::INSPECT
            | part_groups::INSPECT_GROUPS
            | board::matching_groups::INSPECT
            | board::matching_groups::report::REPORT
            | part_instances::INSPECT_FIELDS
            | part_groups::FIND_GROUP_CANDIDATES
            | sources::LIST
            | sources::SEARCH
            | sources::AVAILABLE_REVISIONS
            | sources::PREVIEW_ADOPTION
            | sources::WHERE_USED
            | sources::RESOLVE_PART
            | sources::PART_PIN_MAP
            | sources::REVIEW_PACKAGE_MAP
            | sources::READ_SYMBOL
            | sources::PARSE_QUANTITY
            | sources::COMPARE_PARTS
            | sources::PREVIEW_PIN_REMAP
            | sources::PREVIEW_PIN_TABLE
            | sources::GENERATE_SYMBOL_FROM_PIN_TABLE
            | sources::CHECK_LAND_PATTERN_DEVIATION
            | sources::GENERATE_LAND_PATTERN_FOOTPRINT
            | sources::PREVIEW_BSDL
            | sources::LAND_PATTERN_PRESETS
            | sources::PREVIEW_FOOTPRINT_REVISION
            | sources::PREVIEW_LOCAL_FOOTPRINT
            | sources::PREVIEW_LOCAL_SYMBOL
            | sources::PREPARE_PART_PUBLICATION
            | sources::PREPARE_PUBLICATION
            | sources::PREPARE_CATEGORY_PUBLICATION
            | sources::PREPARE_MODEL_IMPORT
            | check::CHECK
            | sources::lifecycle::LOOKUP
            | sources::lifecycle::INSPECT
            | board::relations::commands::LIST
            | board::relations::commands::FEATURES
    )
}

#[cfg(test)]
mod tests;
