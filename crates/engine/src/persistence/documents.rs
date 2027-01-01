//! The Git working format: an entry point and independently editable documents.

use super::part_group_storage::{CompactMemberships, CompactPartInstance, StoredInstances};
use super::*;

/// The fixed, plain-text entry point inside a project folder.
pub const ENTRY_POINT: &str = "project.json";

/// Convert the previous entry-point name and board placement into the current folder layout.
/// Upgrade retired power markers too; unaffected board, sheet and library bytes survive.
/// Mixed layouts, standalone JSON and unsupported schemas are refused before adoption.
pub fn convert_legacy_documents(mut documents: Documents) -> Result<Documents, String> {
    if documents.contains_key(ENTRY_POINT) {
        return Err("Conversion requires the previous project.pc layout, without project.json.".to_owned());
    }
    let entry = documents.remove("project.pc").ok_or("project.pc: missing previous split entry point")?;
    documents.insert(ENTRY_POINT.to_owned(), entry);
    migrate_board_layout(super::migrate_power_markers(documents)?, ".")
}

/// Adopt board-folder and occurrence metadata, moving physical bytes without re-encoding them.
/// Validation covers both document sets; compatibility IDs depend on UUIDs, never storage paths.
pub fn migrate_board_layout(mut documents: Documents, root: &str) -> Result<Documents, String> {
    let original = decode_documents(&documents)?;
    let migrated = Arc::new(original.with_board_folders(root)?.with_sheet_occurrences()?);
    let mut canonical = encode_documents(migrated.clone())?;
    documents.insert(ENTRY_POINT.to_owned(), canonical.remove(ENTRY_POINT).ok_or("missing encoded entry point")?);
    if let (Some(before), Some(after)) = (original.board_document_path(), migrated.board_document_path())
        && before != after
    {
        let board = documents.remove(&before).ok_or("missing original board document")?;
        documents.insert(after, board);
    }
    if let Some(path) = migrated.instances_document_path() {
        documents.insert(path.clone(), canonical.remove(&path).ok_or("missing encoded instance document")?);
    }
    decode_documents(&documents)?;
    Ok(documents)
}
/// Each JSON document is bounded independently; large projects need not fit in one legacy file.
pub const MAX_DOCUMENT_BYTES: usize = 18 * 1024 * 1024;
/// Bound total decoded documents below the packed-file limit, leaving room for ZIP metadata.
pub const MAX_DOCUMENTS_BYTES: usize = 48 * 1024 * 1024;
/// Bound directory metadata as well as payload allocation.
pub const MAX_DOCUMENTS: usize = 4096;
/// The base project entry-point version emitted by the native writer.
pub const CURRENT_PROJECT_FORMAT: &str = "pcbcraft-project/68";
/// The current vocabulary plus registered project assembly variants. Written only when a variant
/// exists without pinned 3D model records, so projects without variants keep project/68 and their bytes.
pub const VARIANT_PROJECT_FORMAT: &str = "pcbcraft-project/69";
/// The current vocabulary (with assembly variants optional) plus pinned 3D model records under
/// `library/models/<library>/<model>.r<revision>.json`. Written only when at least one placed
/// part pins a model record, so projects without pinned models keep project/68 or project/69.
pub const MODEL_PROJECT_FORMAT: &str = "pcbcraft-project/70";
/// The project vocabulary with optional variants/models plus instance-owned simulation source settings.
pub const SIMULATION_PROJECT_FORMAT: &str = "pcbcraft-project/71";
/// Project/71 plus a required `model_storage` setting: an Embed default or per-model choices,
/// keyed by exact model identity, and the embedded model assets `assets/<sha256>.step`. Written
/// only while the setting is not all-Link, so other projects keep project/68 to /71.
pub const STORAGE_PROJECT_FORMAT: &str = "pcbcraft-project/72";
/// Current optional records plus variable substitution in scalar electrical names. Earlier
/// readers must refuse this envelope instead of silently treating those names as literals.
const VARIABLE_NET_PROJECT_FORMAT: &str = "pcbcraft-project/73";
/// All files of a project together: the JSON document set plus its embedded model assets.
pub const MAX_STORED_BYTES: usize = MAX_DOCUMENTS_BYTES + super::assets::MAX_MODEL_ASSETS_BYTES;

/// The size limit of one project file: an embedded model asset, or any other document or asset.
pub fn document_limit(path: &str) -> usize {
    if super::assets::is_model_asset_path(path) {
        super::assets::MAX_MODEL_ASSET_BYTES
    } else if super::assets::is_asset_path(path) {
        super::assets::MAX_ASSET_BYTES
    } else {
        MAX_DOCUMENT_BYTES
    }
}
/// Adds the required authored Simulation setup document to the native project.
pub(super) const SIMULATION_SETUP_PROJECT_FORMAT: &str = "pcbcraft-project/74";
/// Project/74 (each of its optional records still optional) plus net classes with thermal
/// settings, which it requires. Written only while a class has them, so earlier readers report a
/// newer file instead of an unknown class field, and other projects keep their header.
pub(crate) const CLASS_THERMAL_PROJECT_FORMAT: &str = "pcbcraft-project/75";
/// Project/75 (each of its optional records still optional, class thermal settings included) plus
/// ranked alternate parts on components, which it requires. Written only while a component has
/// alternates, so earlier readers report a newer file and other projects keep their header.
pub(crate) const ALTERNATES_PROJECT_FORMAT: &str = "pcbcraft-project/76";
/// Project/76 with every one of its records optional, alternate parts included, plus the required
/// `page_references` setting. Written only while page references are shown, so other projects keep their header.
pub const PAGE_REFERENCE_PROJECT_FORMAT: &str = "pcbcraft-project/78";
/// Project/78 with `page_references` optional as well, plus review comments. Written from the first
/// comment on, also after the last one is deleted, because the project then still owns its
/// `comments` folder. Earlier readers report a newer file instead of dropping the comments.
pub(crate) const COMMENT_PROJECT_FORMAT: &str = "pcbcraft-project/79";
/// Project/79 with every one of its records optional, plus the required `decoupling` ties. Written
/// only while the project has ties or a default distance.
pub const DECOUPLING_PROJECT_FORMAT: &str = "pcbcraft-project/80";
/// Project/80 with every one of its records optional, plus the required `rating_rules` list. Written
/// only while the project has rating rules.
pub const RATING_PROJECT_FORMAT: &str = "pcbcraft-project/81";
/// Project/81 with every one of its records optional, rating rules included, plus the required
/// `erc_waivers` list. Written only while the project has ERC waivers.
pub const WAIVER_PROJECT_FORMAT: &str = "pcbcraft-project/82";
/// Project/82 with optional ERC waivers and at least one custom recipe placement layout.
pub(crate) const PLACEMENT_COLUMNS_PROJECT_FORMAT: &str = "pcbcraft-project/83";
/// Project/83 with optional custom placement columns and a required plated drill or slot override on a net class.
pub(crate) const CLASS_HOLE_PROJECT_FORMAT: &str = "pcbcraft-project/84";
/// Project/84 with every one of its records optional, class drill and slot limits included, plus the
/// required `matching_groups` list. Written only while a project without a board has matching
/// groups; a registered board saves them in its own document.
pub const MATCHING_PROJECT_FORMAT: &str = "pcbcraft-project/85";
/// Project/85 with every one of its records optional, matching groups included, plus a maximum
/// continuous current or allowed temperature rise on at least one net or net class, which it
/// requires. Written only while such a target exists, so earlier readers report a newer file
/// instead of an unknown intent field, and voltage-only projects keep their header.
pub(crate) const SIZING_PROJECT_FORMAT: &str = "pcbcraft-project/86";
/// Project/86 with every one of its records optional, sizing targets included, and at least one
/// repeated-board recipe.
pub const PANEL_PROJECT_FORMAT: &str = "pcbcraft-project/87";
/// Project/87 with every one of its records optional, panel recipes included, plus required
/// BOM-only parts on at least one component.
pub const BOM_PARTS_PROJECT_FORMAT: &str = "pcbcraft-project/88";
/// Project/88 with every one of its records optional, BOM-only parts included, plus the
/// required `schematic_directives` list. Written only while the project has
/// schematic directives, so earlier readers report a newer file instead of an unknown field,
/// and projects without directives keep their header.
pub(crate) const DIRECTIVES_PROJECT_FORMAT: &str = "pcbcraft-project/89";
/// Project/89 with every one of its records optional, schematic directives included, plus embedded
/// 3D model assets retained only by assembly-variant substitutions. Written only while such an asset
/// is carried, so earlier readers report a newer file instead of silently dropping those bytes on
/// save, and projects without substitution-only embedded assets keep their header.
pub const VARIANT_MODEL_STORAGE_PROJECT_FORMAT: &str = "pcbcraft-project/90";
/// Project/91 with an explicitly stored non-default clearance in the earlier percentage unit.
pub(crate) const PERCENT_CLEARANCE_PROJECT_FORMAT: &str = "pcbcraft-project/91";
/// Project/92 with a non-default physical label clearance and all earlier records.
pub(crate) const CLEARANCE_PROJECT_FORMAT: &str = "pcbcraft-project/92";
/// Formats after project/79. They own the `comments` folder only when their `comments` field is true.
pub(crate) const COMMENT_FLAG_FORMATS: &[&str] = &[
    DECOUPLING_PROJECT_FORMAT,
    RATING_PROJECT_FORMAT,
    WAIVER_PROJECT_FORMAT,
    PLACEMENT_COLUMNS_PROJECT_FORMAT,
    CLASS_HOLE_PROJECT_FORMAT,
    MATCHING_PROJECT_FORMAT,
    SIZING_PROJECT_FORMAT,
    PANEL_PROJECT_FORMAT,
    BOM_PARTS_PROJECT_FORMAT,
    DIRECTIVES_PROJECT_FORMAT,
    VARIANT_MODEL_STORAGE_PROJECT_FORMAT,
    PERCENT_CLEARANCE_PROJECT_FORMAT,
    CLEARANCE_PROJECT_FORMAT,
];
/// Project-relative file owned by an entry point with authored Simulation settings.
pub const SIMULATION_SETUP_PATH: &str = "simulation.json";
const SIMULATION_SETUP_FORMAT: &str = "pcbcraft-project-simulation/1";
const PRE_INTENT_PROJECT_FORMAT: &str = "pcbcraft-project/63";
const PRE_RECIPE_PROJECT_FORMAT: &str = "pcbcraft-project/61";
const PRE_APPEARANCE_PROJECT_FORMAT: &str = "pcbcraft-project/62";
const LEGACY_APPEARANCE_PROJECT_FORMAT: &str = "pcbcraft-project/52";
const FOLDER_PROJECT_FORMAT: &str = "pcbcraft-project/14";
const OCCURRENCE_PROJECT_FORMAT: &str = "pcbcraft-project/16";
const NET_PROJECT_FORMAT: &str = "pcbcraft-project/17";
const CLASS_PROJECT_FORMAT: &str = "pcbcraft-project/20";
const BINDING_PROJECT_FORMAT: &str = "pcbcraft-project/21";
const PARAMETER_PROJECT_FORMAT: &str = "pcbcraft-project/22";
const GENERATED_NET_PROJECT_FORMAT: &str = "pcbcraft-project/23";
const DESIGNATOR_LOCK_PROJECT_FORMAT: &str = "pcbcraft-project/51";
const PART_GROUP_PROJECT_FORMAT: &str = "pcbcraft-project/24";
const ASSEMBLY_PROFILE_PROJECT_FORMAT: &str = "pcbcraft-project/36";
const COMPACT_PART_GROUP_PROJECT_FORMAT: &str = "pcbcraft-project/39";
const PAIR_PROJECT_FORMAT: &str = "pcbcraft-project/45";
/// Optional project-owned lifecycle assessments; only the current project format carries them.
const LOCAL_LIBRARY_PATH: &str = "library/project-items.json";
const LIFECYCLE_PATH: &str = "library/lifecycle.json";
// Read-only recipe envelopes from earlier builds.
const OUTPUT_RECIPE_PROJECT_FORMAT: &str = "pcbcraft-project/47";
const RECIPE_LOCK_PROJECT_FORMAT: &str = "pcbcraft-project/57";
const RECIPE_PIN_FUNCTION_PROJECT_FORMAT: &str = "pcbcraft-project/60";
const PIN_FUNCTION_PROJECT_FORMAT: &str = "pcbcraft-project/48";
const PIN_FUNCTION_LOCK_PROJECT_FORMAT: &str = "pcbcraft-project/56";
const NO_CONNECT_PROJECT_FORMAT: &str = "pcbcraft-project/19";
const INSTANCES_FORMAT: &str = "pcbcraft-instances/1";
const NET_INSTANCES_FORMAT: &str = "pcbcraft-instances/2";
const BINDING_INSTANCES_FORMAT: &str = "pcbcraft-instances/3";
const GENERATED_NET_INSTANCES_FORMAT: &str = "pcbcraft-instances/4";
const PART_GROUP_INSTANCES_FORMAT: &str = "pcbcraft-instances/5";
const COMPACT_PART_GROUP_INSTANCES_FORMAT: &str = "pcbcraft-instances/7";
const PAIR_INSTANCES_FORMAT: &str = "pcbcraft-instances/8";
const PRE_APPEARANCE_INSTANCES_FORMAT: &str = "pcbcraft-instances/9";
const PRE_INTENT_INSTANCES_FORMAT: &str = "pcbcraft-instances/10";
/// Current board-owned instance format, including optional net wire appearance and authored electrical intent.
pub const CURRENT_INSTANCES_FORMAT: &str = "pcbcraft-instances/12";
const FIELDS_PROJECT_FORMAT: &str = "pcbcraft-project/11";
const OPTIONAL_BOARD_FIELDS_PROJECT_FORMAT: &str = "pcbcraft-project/12";
const PART_PROJECT_FORMAT: &str = "pcbcraft-project/15";
const SCHEMATIC_PACKAGES_PROJECT_FORMAT: &str = "pcbcraft-project/13";
const GENERATED_SHEET_FORMAT: &str = "pcbcraft-sheet/7";
const WIRE_END_SHEET_FORMAT: &str = "pcbcraft-sheet/8";
const PAGE_SHEET_FORMAT: &str = "pcbcraft-sheet/9";
/// Current sheet write format. Raw snapshots may omit paper until opened for editing.
pub const CURRENT_SHEET_FORMAT: &str = "pcbcraft-sheet/10";
pub(super) const SHEET_PIN_FORMAT: &str = "pcbcraft-sheet/11";
/// Sheet format 12: format 11's vocabulary (optional parent-pin positions) plus wire locks.
/// Written when a sheet has a locked wire and no multi-line note, bus record or drawing, so
/// sheets without locks keep format 10, 11, 14 or 15 and stay readable by builds that know only
/// those; format 12 requires at least one locked wire and refuses a multi-line note, bus records
/// and drawings. A locked sheet with a multi-line note is written as format 16, one with a bus
/// record as format 17, and one with a drawing as format 20.
pub(super) const LOCKED_WIRE_SHEET_FORMAT: &str = "pcbcraft-sheet/12";
/// Sheet format 18: sheet format 14's vocabulary (format 11 plus multi-line notes, both
/// optional) plus standalone drawings. Written whenever a sheet has a drawing and neither bus
/// records nor a locked wire, so sheets without drawings keep their earlier format and stay
/// readable by builds that know only those; older builds refuse a drawing by version, not by an
/// unknown field. Format 18 requires at least one drawing and refuses bus records and wire locks.
/// The drawing formats sit above format 17, the newest that earlier releases read, so those
/// releases report a sheet with drawings as saved by a newer build.
pub(super) const DRAWING_SHEET_FORMAT: &str = "pcbcraft-sheet/18";
/// Sheet format 13 is unassigned. It was once reserved for drawings, but no release writes it,
/// so the reader refuses it by name instead of reading it as any other format.
const UNASSIGNED_SHEET_FORMAT: &str = "pcbcraft-sheet/13";
/// Sheet format 15: sheet format 14's vocabulary (format 11 plus multi-line notes, both
/// optional) plus buses and bus entries. Written whenever a sheet has a bus or an entry and
/// neither a locked wire nor a drawing, so sheets without them keep format 10, 11 or 14 and stay
/// readable by builds that know only those; older builds refuse bus records by version. Format
/// 15 requires a bus or an entry and refuses a locked wire and drawings; a sheet with a locked
/// wire is written as format 17, and one with a drawing as format 19 or 20.
pub(super) const BUS_SHEET_FORMAT: &str = "pcbcraft-sheet/15";
/// Sheet format 19: sheet format 15's vocabulary plus standalone drawings, for a sheet that has
/// both a drawing and a bus or bus entry and no locked wire. It requires at least one drawing and
/// at least one bus record, so each feature alone keeps its own format (18 or 15), and it refuses
/// wire locks; a sheet that also has a locked wire is written as format 20.
pub(super) const DRAWING_BUS_SHEET_FORMAT: &str = "pcbcraft-sheet/19";
/// Sheet format 20: every optional sheet record (parent-pin positions, multi-line notes, buses
/// and bus entries) plus drawings and wire locks, for a sheet that has both a drawing and a
/// locked wire. It requires at least one drawing and at least one locked wire, so a sheet with
/// only one of them keeps format 18, 19, 12, 16 or 17 and its bytes; builds that know only those
/// refuse the combination by version.
pub(super) const DRAWING_LOCK_SHEET_FORMAT: &str = "pcbcraft-sheet/20";
/// Explicit net-name justification. All other optional sheet records can coexist with it.
pub(super) const JUSTIFIED_SHEET_FORMAT: &str = "pcbcraft-sheet/21";
/// Sheet format 14: format 11 plus text notes with line breaks. Written only when a sheet has
/// a multi-line note and no locked wire, bus record or drawing, so sheets with single-line notes
/// keep their format 10 or 11 bytes and stay readable by builds that know only those; older
/// builds refuse a multi-line note by version. A sheet that also has a drawing is written as
/// format 18, 19 or 20, one with a bus or an entry as format 15 or 17, and one with a locked
/// wire as format 16.
pub(super) const MULTILINE_SHEET_FORMAT: &str = "pcbcraft-sheet/14";
/// Sheet format 16: format 14's vocabulary plus wire locks. Written only when a sheet has both a
/// locked wire and a multi-line note, and it requires both, so each sheet has one canonical
/// header and builds that know only format 12 or 14 refuse the combination by version.
/// Format 16 refuses bus records and drawings; a sheet with bus records and a locked wire is
/// written as format 17, and one with a drawing and a locked wire as format 20.
pub(super) const LOCKED_MULTILINE_SHEET_FORMAT: &str = "pcbcraft-sheet/16";
/// Sheet format 17: format 15's vocabulary (format 14 plus buses and bus entries) plus wire
/// locks. Written only when a sheet has both a bus record and a locked wire, and it requires
/// both, so each sheet has one canonical header and builds that know only format 12, 15 or 16
/// refuse the combination by version. Multi-line notes and parent-pin positions stay optional;
/// drawings are refused, and a locked sheet with a drawing is written as format 20.
pub(super) const LOCKED_BUS_SHEET_FORMAT: &str = "pcbcraft-sheet/17";
const MIRROR_SHEET_FORMAT: &str = "pcbcraft-sheet/6";
const TEXT_LAYOUT_FORMAT: &str = "pcbcraft-sheet/5";
const FIELDS_SHEET_FORMAT: &str = "pcbcraft-sheet/4";
const PROJECT_FORMAT: &str = "pcbcraft-project/6";
const WATERMARK_PROJECT_FORMAT: &str = "pcbcraft-project/7";
const OPTIONAL_BOARD_PROJECT_FORMAT: &str = "pcbcraft-project/9";
const PREVIOUS_PROJECT_FORMAT: &str = "pcbcraft-project/5";
/// The oldest entry-point format accepted by the split project reader. This is not the write format.
pub const OLDEST_READABLE_PROJECT_FORMAT: &str = PREVIOUS_PROJECT_FORMAT;
const SHEET_FORMAT: &str = "pcbcraft-sheet/1";
const HIERARCHY_FORMAT: &str = "pcbcraft-sheet/2";
const NAMED_FORMAT: &str = "pcbcraft-sheet/3";
const ASSIGNED_VIA_BOARD_FORMAT: &str = "pcbcraft-board/24";
const ZONE_BOARD_FORMAT: &str = "pcbcraft-board/20";
const RULES_BOARD_FORMAT: &str = "pcbcraft-board/19";
const ORIGIN_BOARD_FORMAT: &str = "pcbcraft-board/21";
const ARC_BOARD_FORMAT: &str = "pcbcraft-board/26";
const LOCKED_FOOTPRINT_BOARD_FORMAT: &str = "pcbcraft-board/34";
const ARC_LOCKED_FOOTPRINT_BOARD_FORMAT: &str = "pcbcraft-board/35";
const TEARDROP_BOARD_FORMAT: &str = "pcbcraft-board/37";
const GROUP_BOARD_FORMAT: &str = "pcbcraft-board/41";
/// The format 42 vocabulary without test-point marks; still read, never written.
const UNMARKED_BOARD_FORMAT: &str = "pcbcraft-board/42";
/// The format 43 vocabulary adds optional test-point marks; still read, never written.
const MARKED_BOARD_FORMAT: &str = "pcbcraft-board/43";
/// Current board write format: the format 43 vocabulary plus the explicit zone island-removal policy.
pub const CURRENT_BOARD_FORMAT: &str = "pcbcraft-board/59";
/// Sparse individual pad properties require a reader that understands board overrides.
pub(crate) const PAD_OVERRIDE_BOARD_FORMAT: &str = "pcbcraft-board/60";
/// Board-only placements use a local reference instead of a schematic owner.
pub(crate) const BOARD_ONLY_FORMAT: &str = "pcbcraft-board/61";
/// Closed silkscreen paths can carry an authored fill.
pub(crate) const FILLED_DRAWING_BOARD_FORMAT: &str = "pcbcraft-board/62";
pub(crate) const ZONE_HOLES_BOARD_FORMAT: &str = "pcbcraft-board/63";
pub(crate) const POUR_KEEPOUT_BOARD_FORMAT: &str = "pcbcraft-board/64";
pub(crate) const BOARD_TEXT_FORMAT: &str = "pcbcraft-board/65";
pub(crate) const LOCAL_NETS_BOARD_FORMAT: &str = "pcbcraft-board/66";
/// Format 66 vocabulary plus separate paste openings in a board-local pad override. Written
/// only when such an override exists, so boards without one keep their earlier format.
pub(crate) const WINDOWED_PASTE_BOARD_FORMAT: &str = "pcbcraft-board/67";
/// Format 67 vocabulary plus via protection on a via or as the board default. Written only
/// when protection is present, so boards without it keep their earlier format.
pub(crate) const VIA_PROTECTION_BOARD_FORMAT: &str = "pcbcraft-board/68";
/// Format 72 vocabulary — solder-mask stackup entries included — plus whole-layer defaults or
/// named reference profiles, which require an intent-aware reader. Written only when intent is
/// present, so boards without reference records keep the format their other features require.
/// Format 71 stays exactly as #978
/// shipped it and carries no reference records.
pub(crate) const REFERENCE_INTENT_BOARD_FORMAT: &str = "pcbcraft-board/83";
/// Branch-specific review authority must not be accepted by a count-only reader.
pub(super) const EXACT_REFERENCE_REVIEW_BOARD_FORMAT: &str = "pcbcraft-board/84";
/// Format 68 vocabulary plus a zone fill minimum width. Written only when a zone sets one and the
/// board has no record that needs format 70, 71 or 72 and no zone island area limit (format 82),
/// so boards without one keep their earlier format.
pub(crate) const ZONE_MIN_WIDTH_BOARD_FORMAT: &str = "pcbcraft-board/69";
/// Format 68 vocabulary plus zones filled on several copper layers (a `layers` list). Written
/// only when such a zone exists, so boards whose zones each have one layer keep their earlier
/// format and bytes. Zone minimum widths are refused.
pub(crate) const MULTI_LAYER_ZONE_BOARD_FORMAT: &str = "pcbcraft-board/70";
/// Format 68 vocabulary plus authored length-matching groups; every zone keeps one layer and zone
/// minimum widths are refused.
/// Format 68 vocabulary plus authored length-matching groups.
pub(crate) const MATCHING_GROUP_BOARD_FORMAT: &str = "pcbcraft-board/71";
/// Format 79 vocabulary (matching groups, solder mask entries and multi-layer zones each
/// optional) plus zone fill minimum widths. Written only when a zone sets a minimum width and the
/// board also has a zone on several copper layers, matching groups or a solder mask entry (the
/// records that need format 70, 71 or 72), so boards with a minimum width alone keep format 69.
/// Format 75 requires a minimum width and at least one of those records, and refuses a zone
/// island area limit; a board with both moves to format 82.
pub(crate) const MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT: &str = "pcbcraft-board/75";
/// Format 71 vocabulary (with matching groups optional) plus `front_solder_mask` or
/// `back_solder_mask` in `setup.stackup`. Written only when the stackup records either entry, so
/// boards without one keep their earlier format. Formats 59 through 71 still read the entries
/// written before this format. Zone minimum widths are refused.
pub(crate) const SOLDER_MASK_BOARD_FORMAT: &str = "pcbcraft-board/72";
/// Format 84 vocabulary with reference intent and exact review lineage optional, plus
/// at least one circular-arc drawing edge. Only boards with drawing arcs use this header.
pub(crate) const CURVED_DRAWING_BOARD_FORMAT: &str = "pcbcraft-board/85";
/// Format 72 vocabulary (matching groups and solder mask entries each optional) plus multi-layer
/// zones. Written only for a board with a zone on several copper layers together with matching
/// groups or a solder mask entry, so each feature alone keeps format 70, 71 or 72. Zone minimum
/// widths are refused; a board that adds one moves to format 75.
pub(crate) const MATCHING_MULTI_LAYER_BOARD_FORMAT: &str = "pcbcraft-board/79";
/// Format 72 vocabulary (matching groups and solder mask entries optional) plus a zone's
/// unconnected-island area limit. Written only when a zone sets the limit, every zone has one
/// layer, no zone sets a minimum width and no relation is driving, so boards without the limit
/// keep their earlier format. Zone minimum widths and driving relations are refused.
pub(crate) const UNCONNECTED_ISLAND_AREA_BOARD_FORMAT: &str = "pcbcraft-board/73";
/// Format 75 and 79 vocabulary (zone minimum widths, multi-layer zones, matching groups and
/// solder mask entries each optional) plus driving board relations. Written only when a relation
/// is driving and no zone sets an unconnected-island area limit. A board with a driving
/// relation and an island area limit moves to
/// format 82. A board that also has a curved drawing uses format 85 instead, which accepts driving
/// relations and island area limits too.
pub(crate) const DRIVING_RELATION_BOARD_FORMAT: &str = "pcbcraft-board/80";
/// Format 79 vocabulary (multi-layer zones, with matching groups and solder mask entries
/// optional) plus a zone's unconnected-island area limit. Written only for a board with both a
/// multi-layer zone and the limit, no zone minimum width and no driving relation. Zone minimum
/// widths and driving relations are refused.
pub(crate) const MULTI_LAYER_ISLAND_AREA_BOARD_FORMAT: &str = "pcbcraft-board/81";
/// Format 80 vocabulary (zone minimum widths, multi-layer zones, matching groups, solder mask
/// entries and driving relations each optional) plus zone unconnected-island area limits.
/// Written only when the board has a zone island area limit together with a zone minimum width
/// (on the same or a different zone) or a driving relation, so a board with only one of them
/// keeps format 69, 73, 75, 80 or 81. Format 82 requires the island area limit and at least one
/// of the other two.
pub(crate) const COMBINED_ISLAND_AREA_BOARD_FORMAT: &str = "pcbcraft-board/82";
/// Format 85 vocabulary with every record optional (zone minimum widths, multi-layer zones,
/// matching groups, solder mask entries, driving relations, zone unconnected-island area limits,
/// reference intent, exact reference reviews and circular-arc drawing edges) plus the via
/// `stitch_group` member, which no earlier format accepts. Written whenever a via carries a
/// stitch group, and required by one, so a release that reads formats up to 85 reports a grouped
/// board as newer instead of refusing an unknown via member. Removing the last group returns the
/// board to the format its other records need, format 85 when it has a drawing arc.
pub(crate) const STITCH_GROUP_BOARD_FORMAT: &str = "pcbcraft-board/86";
/// Format 86 vocabulary with every record optional (drawing arcs, reference intent, exact review
/// lineage, zone minimum widths, island area limits, multi-layer zones, matching groups, solder
/// mask entries, driving relations and via stitch groups) plus relation display witnesses on
/// slanted edges. Format 87 requires a witness on neither board axis. Reference-only dimensions
/// on axis edges select format 96 unless another feature selects formats 83–95 or 97–102.
pub(crate) const SLANTED_RELATION_BOARD_FORMAT: &str = "pcbcraft-board/87";
/// Format 87 vocabulary with every record optional (slanted relation witnesses, via stitch groups
/// and drawing arcs included) plus the `solder_mask` object in `rules`. Written whenever the board
/// rules set a solder mask minimum, and required by one, so a release that reads formats up to 87
/// reports the board as newer instead of refusing an unknown rules field. Clearing the rule returns
/// the board to the format its other records need.
pub(crate) const MASK_RULE_BOARD_FORMAT: &str = "pcbcraft-board/88";
/// Format 88 vocabulary with every record optional (solder mask rules and slanted relation
/// witnesses included) plus `path` members in `matching_groups`. Written whenever a matching group
/// has one, and required by one, so a release that reads formats up to 88 reports the board as
/// newer instead of refusing an unknown member kind. Removing the last path member returns the
/// board to the format its other records need.
pub(crate) const PATH_MEMBER_BOARD_FORMAT: &str = "pcbcraft-board/89";
/// Format 89 vocabulary with every record optional (the solder mask rule included) plus the
/// board's `dimension_follow` setting, stored only as `keep_layout`. Written whenever a board keeps
/// the layout when parts turn, and required by it, so a release that reads formats up to 89
/// reports the board as newer instead of refusing an unknown field. Returning to Least movement
/// returns the board to the format its other records need.
pub(crate) const DIMENSION_FOLLOW_BOARD_FORMAT: &str = "pcbcraft-board/90";
/// Format 90 vocabulary with every record optional (path members and Keep layout included) plus the
/// `code` member of a board drawing. Written whenever a drawing is a code, and requires one, so a
/// release that reads formats up to 90 reports the board as newer instead of refusing an unknown member.
pub(crate) const CODE_DRAWING_BOARD_FORMAT: &str = "pcbcraft-board/91";
/// Format 91 vocabulary with every record optional (code drawings included) plus the
/// `parallel_runs` list in `rules`. Written whenever the board rules have a parallel run limit,
/// and required by one, so a release that reads formats up to 91 reports the board as newer
/// instead of refusing an unknown rules field. Removing the last limit returns the board to the
/// format its other records need.
pub(crate) const PARALLEL_RUN_BOARD_FORMAT: &str = "pcbcraft-board/92";
/// Format 92 vocabulary with every record optional (parallel run limits included) plus `pair`
/// members and `max_pair_skew_nm` in `matching_groups`. Written whenever a matching group has
/// either, and required by one, so a release that reads formats up to 92 reports the board as
/// newer instead of refusing an unknown member kind or field. Removing the last one returns the
/// board to the format its other records need.
pub(crate) const PAIR_MEMBER_BOARD_FORMAT: &str = "pcbcraft-board/93";
/// Format 93 vocabulary, all optional, plus required non-default reference readability.
/// Earlier formats omit the field entirely and keep their previous bytes.
pub(crate) const READABLE_TEXT_BOARD_FORMAT: &str = "pcbcraft-board/94";
/// Format 94 vocabulary with every record optional (readable text included) plus the `hatch`
/// setting in a zone's options. Written for hatching unless format 97, 98, 99, 100, 101 or 102 applies, and requires one, so a release
/// that reads formats up to 94 reports the board as newer instead of refusing an unknown option.
pub(crate) const HATCHED_ZONE_BOARD_FORMAT: &str = "pcbcraft-board/95";
/// Reference-only dimensions with optional zone widths, island limits, multi-layer zones,
/// matching groups and solder mask entries. Formats 83–95 or 97–102 still take precedence for their own
/// features, including slanted witnesses, readable text and hatched zones. Driving rows use their
/// existing formats.
pub(crate) const RELATIONS_BOARD_FORMAT: &str = "pcbcraft-board/96";
/// Format 97 vocabulary, all optional, plus a non-default drill or slot limit or a waiver for one.
pub(crate) const HOLE_LIMIT_BOARD_FORMAT: &str = "pcbcraft-board/98";
/// Format 98 vocabulary with every record optional (drill and slot limits and waivers included)
/// plus the `span` of blind and buried vias. Written for spans unless a jumper waiver, outline tie, or non-default removal limit takes precedence, so
/// an older release reports the board as newer instead of reading the via as one through the whole
/// board.
pub(crate) const VIA_SPAN_BOARD_FORMAT: &str = "pcbcraft-board/99";
/// Format 99 records are optional. A saved jumper waiver is required, even if it is stale.
pub(crate) const JUMPER_WAIVER_BOARD_FORMAT: &str = "pcbcraft-board/100";
/// Format 101 vocabulary with every record optional (outline ties, jumper waivers, via spans, hole
/// limits and waivers included) plus a non-default Update PCB `removal_limit`. Written whenever
/// the limit differs from the default, and requires one, so a release that reads formats up to 101
/// reports the board as newer instead of ignoring it.
pub(crate) const REMOVAL_LIMIT_BOARD_FORMAT: &str = "pcbcraft-board/102";
/// Keep reading reference dimensions under the headers written before format 96.
pub(crate) const READ_EARLY_RELATION_HEADERS: bool = true;
/// Format 95 vocabulary with every record optional (hatched zones included) plus the `waivers`
/// list of accepted design check findings. Written for waivers unless format 98, 99, 100, 101 or 102 applies, and requires
/// one, so a release that reads formats up to 96 reports the board as newer instead of refusing an
/// unknown field.
pub(crate) const WAIVER_BOARD_FORMAT: &str = "pcbcraft-board/97";
/// Format 100 vocabulary, each record optional, plus a required Board Outline tie on at least one zone.
pub(crate) const TIED_PLANE_BOARD_FORMAT: &str = "pcbcraft-board/101";
const PROFILE_BOARD_FORMAT: &str = "pcbcraft-board/22";
const STACK_BOARD_FORMAT: &str = "pcbcraft-board/23";
const REPORT_BOARD_FORMAT: &str = "pcbcraft-board/25";
const BOARD_FORMAT: &str = "pcbcraft-board/1";
const CONFIGURED_BOARD_FORMAT: &str = "pcbcraft-board/2";
const MATERIAL_BOARD_FORMAT: &str = "pcbcraft-board/3";
const ROTATED_BOARD_FORMAT: &str = "pcbcraft-board/4";
const PHYSICAL_BOARD_FORMAT: &str = "pcbcraft-board/5";
const SILKSCREEN_BOARD_FORMAT: &str = "pcbcraft-board/6";
const ASSIGNED_BOARD_FORMAT: &str = "pcbcraft-board/7";
const OUTLINE_BOARD_FORMAT: &str = "pcbcraft-board/8";
const DRAWING_BOARD_FORMAT: &str = "pcbcraft-board/9";
const BASELINE_BOARD_FORMAT: &str = "pcbcraft-board/10";
const INTENT_BOARD_FORMAT: &str = "pcbcraft-board/11";
const TRACK_BOARD_FORMAT: &str = "pcbcraft-board/12";
const VIA_BOARD_FORMAT: &str = "pcbcraft-board/13";
const SIDE_BOARD_FORMAT: &str = "pcbcraft-board/14";
const REFERENCE_BOARD_FORMAT: &str = "pcbcraft-board/15";
const LOCKED_COPPER_BOARD_FORMAT: &str = "pcbcraft-board/18";
const MULTIPAD_BOARD_FORMAT: &str = "pcbcraft-board/17";
const STROKED_BOARD_FORMAT: &str = "pcbcraft-board/16";

/// Relative portable paths and exact document bytes; folders carry no hash manifest.
pub type Documents = BTreeMap<String, Vec<u8>>;

/// Read a native JSON document's format tag without deserializing its authored data.
pub fn document_format(bytes: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Header {
        format: String,
    }
    serde_json::from_slice::<Header>(bytes).ok().map(|header| header.format)
}

/// Whether a decoded baseline already has the same managed headers the native writer would emit.
/// Use during Open or on a file worker, not during rendering: this inspects the stored documents
/// and the subset of authored records that choose the write format. Documents that hold a model
/// asset the project left out are not current, so a save rewrites them without it. Layout and
/// package upgrades are the caller's responsibility.
pub fn has_current_write_formats(documents: &Documents, snapshot: &Project) -> bool {
    let has_format = |path: &str, expected: &str| documents.get(path).and_then(|bytes| document_format(bytes)).as_deref() == Some(expected);
    // A model asset that no embedded record adopted is left out, so its documents need a rewrite.
    documents.keys().all(|path| !super::assets::is_model_asset_path(path) || snapshot.asset_payload(path).is_some())
        && has_format(ENTRY_POINT, project_write_format(snapshot))
        && (snapshot.simulation_setups.is_empty() || has_format(SIMULATION_SETUP_PATH, SIMULATION_SETUP_FORMAT))
        && snapshot.board_document_path().is_none_or(|path| has_format(&path, snapshot.board_write_format()))
        && snapshot.instances_document_path().is_none_or(|path| has_format(&path, CURRENT_INSTANCES_FORMAT))
        && snapshot.sheets.iter().all(|sheet| {
            let format = sheet_write_format(
                sheet.labels.iter().any(|label| label.parent_pin.is_some()),
                has_multiline_note(&sheet.texts),
                !sheet.graphics.is_empty(),
                has_bus_records(sheet),
                sheet.wires.iter().any(|wire| wire.locked),
                &sheet.net_labels,
            );
            has_format(&format!("sheets/{}.json", sheet.sheet_id), format)
        })
}

/// Whether a native project entry point owns the top-level `variants` folder:
/// `pcbcraft-project/69` always does, and the later model-capable formats do when they carry a non-null
/// `assembly_variants` field.
pub fn project_owns_variants(entry: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Header {
        format: String,
        #[serde(default)]
        assembly_variants: Option<serde::de::IgnoredAny>,
    }
    serde_json::from_slice::<Header>(entry).ok().is_some_and(|header| {
        header.format == VARIANT_PROJECT_FORMAT
            || (matches!(
                header.format.as_str(),
                MODEL_PROJECT_FORMAT
                    | SIMULATION_PROJECT_FORMAT
                    | STORAGE_PROJECT_FORMAT
                    | VARIABLE_NET_PROJECT_FORMAT
                    | SIMULATION_SETUP_PROJECT_FORMAT
                    | CLASS_THERMAL_PROJECT_FORMAT
                    | ALTERNATES_PROJECT_FORMAT
                    | PAGE_REFERENCE_PROJECT_FORMAT
                    | COMMENT_PROJECT_FORMAT
                    | DECOUPLING_PROJECT_FORMAT
                    | RATING_PROJECT_FORMAT
                    | WAIVER_PROJECT_FORMAT
                    | PLACEMENT_COLUMNS_PROJECT_FORMAT
                    | CLASS_HOLE_PROJECT_FORMAT
                    | MATCHING_PROJECT_FORMAT
                    | SIZING_PROJECT_FORMAT
                    | PANEL_PROJECT_FORMAT
                    | BOM_PARTS_PROJECT_FORMAT
                    | DIRECTIVES_PROJECT_FORMAT
                    | VARIANT_MODEL_STORAGE_PROJECT_FORMAT
                    | PERCENT_CLEARANCE_PROJECT_FORMAT
                    | CLEARANCE_PROJECT_FORMAT
            ) && header.assembly_variants.is_some())
    })
}

/// Whether a project of `format` claims the Simulation setup document through its
/// `simulation_setup` field, true when present: `/75`, `/76` and `/78` to `/90`. `/74` claims it without
/// the field, and other formats cannot hold a setup.
pub(crate) fn simulation_setup_flagged(format: &str) -> bool {
    matches!(
        format,
        CLASS_THERMAL_PROJECT_FORMAT
            | ALTERNATES_PROJECT_FORMAT
            | PAGE_REFERENCE_PROJECT_FORMAT
            | COMMENT_PROJECT_FORMAT
            | DECOUPLING_PROJECT_FORMAT
            | RATING_PROJECT_FORMAT
            | WAIVER_PROJECT_FORMAT
            | PLACEMENT_COLUMNS_PROJECT_FORMAT
            | CLASS_HOLE_PROJECT_FORMAT
            | MATCHING_PROJECT_FORMAT
            | SIZING_PROJECT_FORMAT
            | PANEL_PROJECT_FORMAT
            | BOM_PARTS_PROJECT_FORMAT
            | DIRECTIVES_PROJECT_FORMAT
            | VARIANT_MODEL_STORAGE_PROJECT_FORMAT
            | PERCENT_CLEARANCE_PROJECT_FORMAT
            | CLEARANCE_PROJECT_FORMAT
    )
}

/// Whether this entry point claims the Simulation setup member of its folder or archive:
/// `pcbcraft-project/74` always does, and `/75`, `/76` and `/78` to `/90` do when their
/// `simulation_setup` field is true.
pub fn project_owns_simulation_setup(entry: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Header {
        format: String,
        #[serde(default)]
        simulation_setup: Option<bool>,
    }
    serde_json::from_slice::<Header>(entry).is_ok_and(|header| {
        header.format == SIMULATION_SETUP_PROJECT_FORMAT || (simulation_setup_flagged(&header.format) && header.simulation_setup == Some(true))
    })
}

/// Whether this entry point owns the top-level `comments` folder: `pcbcraft-project/79` always
/// does, and `/80` to `/90` do when their `comments` field is true. In other projects that folder
/// belongs to the user.
pub fn project_owns_comments(entry: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Header {
        format: String,
        #[serde(default)]
        comments: Option<bool>,
    }
    serde_json::from_slice::<Header>(entry).is_ok_and(|header| {
        header.format == COMMENT_PROJECT_FORMAT || (COMMENT_FLAG_FORMATS.contains(&header.format.as_str()) && header.comments == Some(true))
    })
}

/// Whether any placed part in the project pins a 3D model record.
fn has_pinned_models(project: &Project) -> bool {
    project.components.values().any(|component| component.part.as_ref().is_some_and(|part| !part.resolved.models.is_empty()))
        || substitutes_pin_models(project)
}

/// Whether a variant substitute pins a 3D model record, which the project stores with it.
fn substitutes_pin_models(project: &Project) -> bool {
    project.assembly_variants().iter().any(|variant| variant.substitutions.values().any(|substitute| !substitute.resolved.models.is_empty()))
}

/// The authored data that each need a newer project envelope, oldest first.
struct EnvelopeNeeds {
    variants: bool,
    pinned_models: bool,
    source_settings: bool,
    model_storage: bool,
    variable_names: bool,
    simulation_setup: bool,
    class_thermal: bool,
    alternates: bool,
    page_references: bool,
    comments: bool,
    class_hole_limits: bool,
    decoupling: bool,
    rating_rules: bool,
    erc_waivers: bool,
    placement_columns: bool,
    /// Matching groups of a project without a board.
    matching_groups: bool,
    /// Current or temperature-rise targets on a net or net class.
    sizing: bool,
    /// Repeated-board panel configuration in at least one output recipe.
    panels: bool,
    /// Attached BOM-only parts on at least one component.
    bom_parts: bool,
    /// Schematic routing directives.
    label_clearance: bool,
    schematic_directives: bool,
    /// Embedded STEP model assets retained solely by assembly-variant substitutions.
    variant_model_storage: bool,
}

/// Select the oldest current envelope that represents all authored data.
fn project_write_format_for(needs: &EnvelopeNeeds) -> &'static str {
    if needs.label_clearance {
        CLEARANCE_PROJECT_FORMAT
    } else if needs.variant_model_storage {
        VARIANT_MODEL_STORAGE_PROJECT_FORMAT
    } else if needs.schematic_directives {
        DIRECTIVES_PROJECT_FORMAT
    } else if needs.bom_parts {
        BOM_PARTS_PROJECT_FORMAT
    } else if needs.panels {
        PANEL_PROJECT_FORMAT
    } else if needs.sizing {
        SIZING_PROJECT_FORMAT
    } else if needs.matching_groups {
        MATCHING_PROJECT_FORMAT
    } else if needs.class_hole_limits {
        CLASS_HOLE_PROJECT_FORMAT
    } else if needs.placement_columns {
        PLACEMENT_COLUMNS_PROJECT_FORMAT
    } else if needs.erc_waivers {
        WAIVER_PROJECT_FORMAT
    } else if needs.rating_rules {
        RATING_PROJECT_FORMAT
    } else if needs.decoupling {
        DECOUPLING_PROJECT_FORMAT
    } else if needs.comments {
        COMMENT_PROJECT_FORMAT
    } else if needs.page_references {
        PAGE_REFERENCE_PROJECT_FORMAT
    } else if needs.alternates {
        ALTERNATES_PROJECT_FORMAT
    } else if needs.class_thermal {
        CLASS_THERMAL_PROJECT_FORMAT
    } else if needs.simulation_setup {
        SIMULATION_SETUP_PROJECT_FORMAT
    } else if needs.variable_names {
        VARIABLE_NET_PROJECT_FORMAT
    } else if needs.model_storage {
        STORAGE_PROJECT_FORMAT
    } else if needs.source_settings {
        SIMULATION_PROJECT_FORMAT
    } else if needs.pinned_models {
        MODEL_PROJECT_FORMAT
    } else if needs.variants {
        VARIANT_PROJECT_FORMAT
    } else {
        CURRENT_PROJECT_FORMAT
    }
}

/// Panel recipes need the new envelope even when ordinary recipes precede them.
fn has_panels(project: &Project) -> bool {
    project.output_recipes().iter().any(|recipe| recipe.content.panel.is_some())
}

fn has_placement_columns(project: &Project) -> bool {
    project.output_recipes().iter().any(|recipe| recipe.content.placement_columns.is_some())
}

/// Detect reserved variable syntax in scalar names. Ordinary strings keep their previous
/// envelope; the incremental writer gathers this same fact one component/label row at a time.
fn has_variable_net_names(project: &Project) -> bool {
    project.components.values().any(|part| part.definition.power_terminal().is_some() && part.value().contains("${"))
        || project.sheets.iter().any(|sheet| {
            sheet.net_labels.iter().any(|label| label.style.contact() && label.name.contains("${"))
                || sheet.labels.iter().any(|label| label.name.contains("${"))
        })
}

/// Select the entry-point writer generation for a snapshot.
fn project_write_format(project: &Project) -> &'static str {
    project_write_format_for(&EnvelopeNeeds {
        variants: !project.assembly_variants().is_empty(),
        pinned_models: has_pinned_models(project),
        source_settings: project.components.values().any(|part| part.simulation_source.is_some()),
        model_storage: !project.model_storage.is_default(),
        variable_names: has_variable_net_names(project),
        simulation_setup: !project.simulation_setups.is_empty(),
        class_thermal: project.net_classes.has_thermal(),
        class_hole_limits: project.net_classes.has_hole_limits(),
        alternates: project.components.values().any(|part| !part.alternates.is_empty()),
        page_references: project.page_reference_settings.is_some(),
        comments: project.owns_comments,
        decoupling: !project.decoupling.is_empty(),
        rating_rules: !project.rating_rules.is_empty(),
        erc_waivers: !project.erc_waivers.is_empty(),
        placement_columns: has_placement_columns(project),
        panels: has_panels(project),
        matching_groups: !project.schematic_matching_groups().is_empty(),
        sizing: project.net_registry.has_sizing() || project.net_classes.has_sizing(),
        bom_parts: project.components.values().any(|part| !part.bom_parts.is_empty()),
        label_clearance: project.net_label_clearance_nm.is_some(),
        schematic_directives: !project.schematic_directives().is_empty(),
        variant_model_storage: project.has_substitute_embedded_assets(),
    })
}

/// The document of one review comment, in the project's `comments` folder.
fn comment_path(id: Uuid) -> String {
    format!("comments/{id}.json")
}

/// The registered document of one variant, in the project's `variants` folder.
fn variant_path(id: Uuid) -> String {
    format!("variants/{id}.json")
}

/// Format 21 takes precedence when any net name has explicit vertical justification.
/// Otherwise select format 20 when the sheet has a
/// drawing and a locked wire, else format 19 when it has a drawing and a bus or bus entry, else
/// format 18 for drawings alone, else format 17 when it has a bus or bus entry and a locked
/// wire, else format 15 when it has a bus or bus entry (formats 15, 17, 18, 19 and 20 also carry
/// multi-line notes, and 20 also carries bus records), else format 16 when a wire is locked and
/// a note holds a line break, else format 12 when a wire is locked, else format 14 when the
/// sheet has a multi-line note, else format 11 when a parent-pin position is authored, else 10.
/// Every format from 11 on carries parent-pin positions.
fn sheet_write_format(
    has_parent_pin: bool,
    has_multiline_note: bool,
    has_drawing: bool,
    has_bus_records: bool,
    has_locked_wire: bool,
    names: &[crate::net_labels::Label],
) -> &'static str {
    if names.iter().any(|name| name.name_anchor().is_some()) {
        JUSTIFIED_SHEET_FORMAT
    } else if has_drawing && has_locked_wire {
        DRAWING_LOCK_SHEET_FORMAT
    } else if has_drawing && has_bus_records {
        DRAWING_BUS_SHEET_FORMAT
    } else if has_drawing {
        DRAWING_SHEET_FORMAT
    } else if has_bus_records && has_locked_wire {
        LOCKED_BUS_SHEET_FORMAT
    } else if has_bus_records {
        BUS_SHEET_FORMAT
    } else if has_locked_wire && has_multiline_note {
        LOCKED_MULTILINE_SHEET_FORMAT
    } else if has_locked_wire {
        LOCKED_WIRE_SHEET_FORMAT
    } else if has_multiline_note {
        MULTILINE_SHEET_FORMAT
    } else if has_parent_pin {
        SHEET_PIN_FORMAT
    } else {
        CURRENT_SHEET_FORMAT
    }
}

/// Whether a sheet holds a bus or a bus entry, allowed in sheet formats 15, 17 and 19–21.
fn has_bus_records(sheet: &crate::sheets::SchematicSheet) -> bool {
    !sheet.buses.is_empty() || !sheet.bus_entries.is_empty()
}

/// Whether any note holds a line break, allowed in sheet formats 14 to 21.
fn has_multiline_note(texts: &[crate::sheet_text::Text]) -> bool {
    texts.iter().any(|text| text.text.contains('\n'))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SheetReference {
    id: Uuid,
    name: String,
    file: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectDocument {
    format: String,
    #[serde(default, deserialize_with = "present")]
    schematic_instances: Option<StoredInstances>,
    #[serde(default, deserialize_with = "present")]
    net_classes: Option<crate::net_classes::Catalog>,
    #[serde(default, deserialize_with = "present")]
    design_rules: Option<crate::design_rules::Record>,
    /// Project/89, which requires it, and project/90: schematic routing directives.
    #[serde(default, deserialize_with = "present")]
    schematic_directives: Option<Vec<crate::directives::Directive>>,
    #[serde(default, deserialize_with = "present")]
    part_groups: Option<crate::part_groups::Catalog>,
    #[serde(default, deserialize_with = "present")]
    footprint_choices: Option<Vec<crate::board::assignment::Assignment>>,
    #[serde(default, deserialize_with = "present")]
    boards: Option<Vec<BoardReference>>,
    #[serde(default, deserialize_with = "present")]
    layout_root: Option<String>,
    id: Uuid,
    name: String,
    #[serde(default, deserialize_with = "present")]
    numeric_id_high_water: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    parameters: Option<crate::parameters::Parameters>,
    #[serde(default, deserialize_with = "present")]
    assembly_profiles: Option<crate::board::assembly_profile::Catalog>,
    #[serde(default, deserialize_with = "crate::board::output_recipe::stored_recipes")]
    output_recipes: Option<Vec<crate::board::output_recipe::Recipe>>,
    #[serde(default, deserialize_with = "present")]
    assembly_variants: Option<Vec<Uuid>>,
    #[serde(default, deserialize_with = "present")]
    model_storage: Option<crate::part_instances::model_storage::Stored>,
    /// Project/92 stores the shared non-default physical gap once.
    #[serde(default, deserialize_with = "present")]
    net_label_clearance_nm: Option<i64>,
    /// Read the project/91 percentage field and convert it to a physical gap.
    #[serde(default, deserialize_with = "present")]
    net_label_clearance_percent: Option<u8>,
    /// Project/78, which requires it, and later: how page references are shown.
    #[serde(default, deserialize_with = "present")]
    page_references: Option<crate::page_references::Settings>,
    /// After project/79 only: true when the project owns its `comments` folder, otherwise omitted.
    #[serde(default, deserialize_with = "present")]
    comments: Option<bool>,
    /// Project/80, which requires it, and later: the pins that decoupling capacitors serve.
    #[serde(default, deserialize_with = "present")]
    decoupling: Option<crate::decoupling::Decoupling>,
    /// Project/81, which requires it, and later: the voltage rating rules.
    #[serde(default, deserialize_with = "present")]
    rating_rules: Option<crate::erc::voltage_rating::Rules>,
    /// Project/82, which requires it, and later: accepted ERC findings.
    #[serde(default, deserialize_with = "present")]
    erc_waivers: Option<Vec<crate::erc::waivers::Waiver>>,
    /// Project/85, which requires it, and later: the matching groups of a project without a board.
    #[serde(default, deserialize_with = "crate::board::matching_groups::stored_groups")]
    matching_groups: Option<Vec<crate::board::matching_groups::MatchingGroup>>,
    /// Project/75 and later: true when the Simulation setup document exists, otherwise omitted.
    #[serde(default, deserialize_with = "present")]
    simulation_setup: Option<bool>,
    sheets: Vec<SheetReference>,
    components: Vec<ComponentRecord<'static>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SimulationSetupDocument {
    format: String,
    #[serde(deserialize_with = "unique_simulation_sheets")]
    sheets: crate::simulation_setup::Configurations,
}

/// Read a bounded sheet map and reject duplicate UUIDs even when their JSON spellings differ.
fn unique_simulation_sheets<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<crate::simulation_setup::Configurations, D::Error> {
    struct SheetConfigurations;

    impl<'de> serde::de::Visitor<'de> for SheetConfigurations {
        type Value = crate::simulation_setup::Configurations;

        /// Describe the JSON shape used by the Simulation document.
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a map of distinct Simulation sheet UUIDs")
        }

        /// Test each parsed key before reading the corresponding configuration.
        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut configurations = Self::Value::new();
            while let Some(sheet) = map.next_key::<Uuid>()? {
                if configurations.contains_key(&sheet) {
                    return Err(serde::de::Error::custom(format_args!("duplicate Simulation sheet UUID {sheet}")));
                }
                if configurations.len() >= crate::sheets::MAX_SHEETS {
                    return Err(serde::de::Error::custom("too many Simulation sheet configurations"));
                }
                configurations.insert(sheet, map.next_value()?);
            }
            Ok(configurations)
        }
    }

    deserializer.deserialize_map(SheetConfigurations)
}

impl Versioned for SimulationSetupDocument {
    const NEWEST: &'static str = SIMULATION_SETUP_FORMAT;
    fn format(&self) -> &str {
        &self.format
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstancesDocument {
    format: String,
    board: Uuid,
    circuit_uses: Vec<crate::instances::CircuitUse>,
    sheet_occurrences: Vec<crate::instances::SheetOccurrence>,
    #[serde(default, deserialize_with = "present")]
    net_registry: Option<crate::nets::Registry>,
    #[serde(default, deserialize_with = "crate::part_groups::stored_memberships")]
    part_group_memberships: Option<Vec<crate::part_groups::Membership>>,
    #[serde(default, deserialize_with = "super::part_group_storage::compact_value")]
    compact_part_group_memberships: Option<CompactMemberships>,
}

/// Storage-version-specific board registrations never become independent physical identities.
#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum BoardReference {
    Flat(crate::board::identity::Registration),
    Folder(FolderReference),
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FolderReference {
    id: Uuid,
    name: String,
    folder: String,
}

impl ProjectDocument {
    /// Resolve the layout and shared record vocabulary. Envelope-specific restrictions are
    /// validated separately against the original format.
    fn layout_format(&self) -> &str {
        match self.format.as_str() {
            COMPACT_PART_GROUP_PROJECT_FORMAT => PART_GROUP_PROJECT_FORMAT,
            PRE_RECIPE_PROJECT_FORMAT
            | PRE_APPEARANCE_PROJECT_FORMAT
            | LEGACY_APPEARANCE_PROJECT_FORMAT
            | PRE_INTENT_PROJECT_FORMAT
            | CURRENT_PROJECT_FORMAT
            | VARIANT_PROJECT_FORMAT
            | MODEL_PROJECT_FORMAT
            | SIMULATION_PROJECT_FORMAT
            | STORAGE_PROJECT_FORMAT
            | VARIABLE_NET_PROJECT_FORMAT
            | SIMULATION_SETUP_PROJECT_FORMAT
            | CLASS_THERMAL_PROJECT_FORMAT
            | ALTERNATES_PROJECT_FORMAT
            | PAGE_REFERENCE_PROJECT_FORMAT
            | COMMENT_PROJECT_FORMAT
            | DECOUPLING_PROJECT_FORMAT
            | RATING_PROJECT_FORMAT
            | WAIVER_PROJECT_FORMAT
            | PLACEMENT_COLUMNS_PROJECT_FORMAT
            | CLASS_HOLE_PROJECT_FORMAT
            | MATCHING_PROJECT_FORMAT
            | SIZING_PROJECT_FORMAT
            | PANEL_PROJECT_FORMAT
            | BOM_PARTS_PROJECT_FORMAT
            | DIRECTIVES_PROJECT_FORMAT
            | VARIANT_MODEL_STORAGE_PROJECT_FORMAT
            | PERCENT_CLEARANCE_PROJECT_FORMAT
            | CLEARANCE_PROJECT_FORMAT => PIN_FUNCTION_LOCK_PROJECT_FORMAT,
            OUTPUT_RECIPE_PROJECT_FORMAT => ASSEMBLY_PROFILE_PROJECT_FORMAT,
            RECIPE_LOCK_PROJECT_FORMAT => DESIGNATOR_LOCK_PROJECT_FORMAT,
            RECIPE_PIN_FUNCTION_PROJECT_FORMAT => PIN_FUNCTION_LOCK_PROJECT_FORMAT,
            format => format,
        }
    }

    /// Resolve only registered storage paths, refusing mixed vocabularies and unsafe roots.
    fn registry(&self) -> Result<(Option<Vec<crate::board::identity::Registration>>, Option<layout::Layout>), String> {
        let foldered = matches!(
            self.layout_format(),
            FOLDER_PROJECT_FORMAT
                | OCCURRENCE_PROJECT_FORMAT
                | NET_PROJECT_FORMAT
                | NO_CONNECT_PROJECT_FORMAT
                | CLASS_PROJECT_FORMAT
                | BINDING_PROJECT_FORMAT
                | PARAMETER_PROJECT_FORMAT
                | GENERATED_NET_PROJECT_FORMAT
                | DESIGNATOR_LOCK_PROJECT_FORMAT
                | ASSEMBLY_PROFILE_PROJECT_FORMAT
                | PART_GROUP_PROJECT_FORMAT
                | PAIR_PROJECT_FORMAT
                | PIN_FUNCTION_PROJECT_FORMAT
                | PIN_FUNCTION_LOCK_PROJECT_FORMAT
        ) || (self.format == PART_PROJECT_FORMAT && self.layout_root.is_some());
        if foldered != self.layout_root.is_some() {
            return Err(format!("{ENTRY_POINT}: layout_root requires a supported board-folder project format"));
        }
        if foldered && self.boards.is_none() {
            return Err(format!("{ENTRY_POINT}: board-folder formats require a board registry"));
        }
        let mut folder = None;
        let records = self
            .boards
            .as_ref()
            .map(|records| {
                if records.len() > 1 {
                    return Err("this format supports zero or one physical board".to_owned());
                }
                records
                    .iter()
                    .map(|record| match record {
                        BoardReference::Flat(record) if !foldered => Ok(record.clone()),
                        BoardReference::Folder(record) if foldered && layout::portable_segment(&record.folder) => {
                            folder = Some(record.folder.clone());
                            Ok(crate::board::identity::Registration { id: record.id, name: record.name.clone(), file: "board.json".into() })
                        }
                        _ => Err(format!("{ENTRY_POINT}: incompatible board registration and project format")),
                    })
                    .collect::<Result<Vec<_>, String>>()
            })
            .transpose()?;
        let layout = self
            .layout_root
            .as_ref()
            .map(|root| {
                if !layout::valid_root(root) {
                    return Err(format!("{ENTRY_POINT}: invalid layout_root"));
                }
                Ok(layout::Layout { root: root.clone(), folder })
            })
            .transpose()?;
        Ok((records, layout))
    }
}

/// Resolve a stored project's sole physical path before bounded filesystem reads.
/// Full decoding still validates identities, schemas and exact document ownership.
pub fn project_board_path(entry: &[u8]) -> Result<Option<String>, String> {
    let project: ProjectDocument = read_versioned(ENTRY_POINT, entry)?;
    let (records, layout) = project.registry()?;
    if let Some(layout) = layout {
        Ok(layout.folder.map(|folder| {
            if layout.root == "." { format!("boards/{folder}/board.json") } else { format!("{}/boards/{folder}/board.json", layout.root) }
        }))
    } else {
        Ok((!records.is_some_and(|records| records.is_empty())).then(|| "board.json".into()))
    }
}

/// Read an explicit board identity from the typed project registry without using a path as identity.
pub fn project_registered_board_id(entry: &[u8]) -> Result<Option<Uuid>, String> {
    let project: ProjectDocument = read_versioned(ENTRY_POINT, entry)?;
    Ok(project.registry()?.0.and_then(|records| records.first().map(|record| record.id)))
}

/// Read the declared storage namespace without guessing ownership from directory contents.
pub fn project_layout_root(entry: &[u8]) -> Result<Option<String>, String> {
    let project: ProjectDocument = read_versioned(ENTRY_POINT, entry)?;
    Ok(project.registry()?.1.map(|layout| layout.root))
}

/// Resolve only the registered current-format instance document; older layouts own no such file.
/// Schematic-only records are embedded in the entry point and have no separate managed path.
pub fn project_instances_path(entry: &[u8]) -> Result<Option<String>, String> {
    let project: ProjectDocument = read_versioned(ENTRY_POINT, entry)?;
    if !matches!(
        project.layout_format(),
        OCCURRENCE_PROJECT_FORMAT
            | NET_PROJECT_FORMAT
            | NO_CONNECT_PROJECT_FORMAT
            | CLASS_PROJECT_FORMAT
            | BINDING_PROJECT_FORMAT
            | PARAMETER_PROJECT_FORMAT
            | GENERATED_NET_PROJECT_FORMAT
            | DESIGNATOR_LOCK_PROJECT_FORMAT
            | ASSEMBLY_PROFILE_PROJECT_FORMAT
            | PART_GROUP_PROJECT_FORMAT
            | PAIR_PROJECT_FORMAT
            | PIN_FUNCTION_PROJECT_FORMAT
            | PIN_FUNCTION_LOCK_PROJECT_FORMAT
    ) {
        return Ok(None);
    }
    Ok(project_board_path(entry)?.and_then(|path| path.strip_suffix("board.json").map(|prefix| format!("{prefix}instances.json"))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SheetDocument {
    format: String,
    id: Uuid,
    #[serde(default, deserialize_with = "present")]
    labels: Option<Vec<crate::hierarchy::Label>>,
    #[serde(default, deserialize_with = "present")]
    net_labels: Option<Vec<crate::net_labels::Label>>,
    #[serde(default, deserialize_with = "present")]
    subsheets: Option<Vec<crate::hierarchy::SheetSymbol>>,
    symbols: Vec<Placement<'static>>,
    junctions: Vec<Junction>,
    wires: Vec<Connection<'static>>,
    #[serde(default, deserialize_with = "present")]
    generated_legs: Option<Vec<GeneratedLegRecord<'static>>>,
    #[serde(default, deserialize_with = "present")]
    no_connect_ends: Option<Vec<u64>>,
    #[serde(default, deserialize_with = "present")]
    page: Option<crate::sheets::page::Record>,
    #[serde(default, deserialize_with = "present")]
    parameters: Option<crate::parameters::Parameters>,
    #[serde(default, deserialize_with = "present")]
    texts: Option<Vec<crate::sheet_text::Text>>,
    #[serde(default, deserialize_with = "present")]
    graphics: Option<Vec<crate::sheet_graphics::SheetGraphic>>,
    #[serde(default, deserialize_with = "present")]
    buses: Option<Vec<crate::buses::Bus>>,
    #[serde(default, deserialize_with = "present")]
    bus_entries: Option<Vec<crate::buses::BusEntry>>,
}

/// Persisted provenance for a leg drawn by a retained named-contact pose. The exact wire
/// endpoints and bends are recorded so edits make the route authored again.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct GeneratedLegRecord<'a> {
    wire: u64,
    end: Endpoint<'a>,
    other: Endpoint<'a>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    bends: Option<Vec<Point>>,
}

impl From<&crate::wire::GeneratedLeg> for GeneratedLegRecord<'static> {
    fn from(leg: &crate::wire::GeneratedLeg) -> Self {
        Self { wire: leg.wire, end: leg.end.into(), other: leg.other.into(), bends: leg.bends.clone() }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSilkscreenSettings {
    text_height_nm: i64,
    stroke_width_nm: i64,
    pad_clearance_nm: i64,
    #[serde(default, deserialize_with = "present")]
    text_readability: Option<crate::board::silkscreen::TextReadability>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoardDocument {
    format: String,
    /// Optional reference-only relations. Read the raw record until board format dispatch has
    /// accepted the header. Older builds without relation support reject the field.
    #[serde(default, deserialize_with = "present")]
    relations: Option<Box<serde_json::value::RawValue>>,
    /// How a turn keeps placement dimensions; only `keep_layout` is stored, under format 90.
    #[serde(default, deserialize_with = "present")]
    dimension_follow: Option<crate::board::relations::Follow>,
    #[serde(default, deserialize_with = "present")]
    removal_limit: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    reference_intent: Option<crate::board::reference_intent::StoredReferenceIntent>,
    /// The sticky pad-override compatibility marker, hidden by higher headers that choose
    /// their own format number. Only the reference formats 83 and 84, the curved-drawing
    /// format 85 and the stitch-group format 86 write it explicitly;
    /// every older header keeps restoring it from the format number or the override records.
    /// Presence-aware: the field itself is out of vocabulary for older headers even when false.
    #[serde(default, deserialize_with = "present")]
    pad_override_format: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    local_nets: Option<Vec<crate::board::local_nets::Row>>,
    #[serde(default, deserialize_with = "present")]
    via_protection: Option<crate::board::via_protection::ViaProtection>,
    #[serde(default, deserialize_with = "present")]
    arcs: Option<Vec<crate::board::arc::ArcTrack>>,
    #[serde(default, deserialize_with = "present")]
    teardrops: Option<Vec<crate::board::teardrop::Record>>,
    #[serde(default, deserialize_with = "present")]
    zones: Option<Vec<Box<serde_json::value::RawValue>>>,
    #[serde(default, deserialize_with = "present")]
    pour_keepouts: Option<Vec<crate::board::zones::PourKeepout>>,
    #[serde(default, deserialize_with = "present")]
    rules: Option<crate::board::rules::Settings>,
    #[serde(default, deserialize_with = "present")]
    placement_origin: Option<crate::board::origin::Origin>,
    #[serde(default, deserialize_with = "present")]
    assembly_profiles: Option<Vec<crate::board::assembly_profile::Adoption>>,
    #[serde(default, deserialize_with = "present")]
    baseline: Option<crate::board::update::Baseline>,
    #[serde(default, deserialize_with = "present")]
    setup: Option<Box<serde_json::value::RawValue>>,
    #[serde(default, deserialize_with = "present")]
    silkscreen: Option<RawSilkscreenSettings>,
    #[serde(default, deserialize_with = "present")]
    assignments: Option<Vec<crate::board::assignment::Assignment>>,
    #[serde(default, deserialize_with = "present")]
    outline: Option<crate::board::outline::Outline>,
    #[serde(default, deserialize_with = "present")]
    graphics: Option<crate::board::drawing::Drawings>,
    #[serde(default, deserialize_with = "present")]
    tracks: Option<Vec<crate::board::track::Track>>,
    #[serde(default, deserialize_with = "present")]
    vias: Option<Vec<crate::board::track::Via>>,
    #[serde(default, deserialize_with = "super::present")]
    test_points: Option<Vec<crate::board::test_points::Record>>,
    /// Authored matching groups, written only under the matching-group board header.
    #[serde(default, deserialize_with = "crate::board::matching_groups::stored_groups")]
    matching_groups: Option<Vec<crate::board::matching_groups::MatchingGroup>>,
    /// Accepted design check findings, written only under the waiver board header.
    #[serde(default, deserialize_with = "present")]
    waivers: Option<Vec<crate::board::drc::waivers::Waiver>>,
    footprints: Vec<Footprint>,
}

/// Whether `path` has the shape of a document this format can hold: the entry point and fixed
/// documents, board, instance, variant and asset paths, `sheets/<uuid>.json`,
/// `comments/<uuid>.json` and pinned library files. Only the shape is checked: a recognized path
/// does not mean the project uses or owns it, and the UUID or library identity in the name is
/// matched against the document's contents only on decode. The folder scanner leaves other files
/// directly in `variants/` and `comments/` alone as the user's own.
pub fn is_document_path(path: &str) -> bool {
    if matches!(path, ENTRY_POINT | "board.json" | LOCAL_LIBRARY_PATH | LIFECYCLE_PATH | SIMULATION_SETUP_PATH)
        || layout::is_board_path(path)
        || layout::is_instances_path(path)
        || layout::is_variant_path(path)
        || super::assets::is_asset_path(path)
    {
        return true;
    }
    let pieces: Vec<_> = path.split('/').collect();
    match pieces.as_slice() {
        ["sheets" | "comments", name] => name.strip_suffix(".json").and_then(|name| Uuid::parse_str(name).ok()).is_some(),
        ["library", "symbols" | "footprints" | "parts" | "categories" | "manufacturer-parts" | "models", library, name] => {
            let id = |text: &str| {
                (1..=64).contains(&text.len())
                    && text.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
                    && !text.starts_with('-')
                    && !text.ends_with('-')
            };
            id(library)
                && name
                    .strip_suffix(".json")
                    .and_then(|name| name.rsplit_once(".r"))
                    .is_some_and(|(symbol, revision)| id(symbol) && revision.parse::<u32>().is_ok_and(|revision| revision > 0))
        }
        _ => false,
    }
}

/// Read the project's comment documents. `owned` says whether the entry point owns them; one in
/// another project is refused rather than opened without it. A board layout stored below
/// `comments` is not one.
fn decode_comments(documents: &Documents, owned: bool) -> Result<crate::review_comments::Comments, String> {
    let mut comments = crate::review_comments::Comments::new();
    for (path, bytes) in documents.iter().filter(|(path, _)| path.strip_prefix("comments/").is_some_and(|name| !name.contains('/'))) {
        if !owned {
            return Err(format!("{path}: review comments require {COMMENT_PROJECT_FORMAT}, or the comments field in a later format."));
        }
        refuse_newer_tag(path, bytes, crate::review_comments::FORMAT)?;
        let comment = crate::review_comments::Comment::decode(bytes).map_err(|error| format!("{path}: {error}"))?;
        if *path != comment_path(comment.id) {
            return Err(format!("{path}: the comment's ID does not match its file name."));
        }
        comments.insert(comment.id, Arc::new(comment));
    }
    crate::review_comments::check_totals(&comments)?;
    Ok(comments)
}

/// Bound and validate every part before returning a project. A failed decode returns no partial project.
/// Parse each sheet once, collecting interfaces before resolving wire endpoint ownership.
/// Reject locked tracks or vias under older board headers; board format 18 requires
/// at least one authored track or via lock. Board format 19 requires validated rules and
/// may also carry locks; older board headers reject the rules field. Board format 21
/// requires a validated placement origin and may carry rules and every earlier field.
/// Format 26 requires arcs without active footprint locks; format 34 requires an active
/// footprint lock without arcs; format 35 requires both. Other compatible records keep
/// their existing validation rules. Formats 27–33 are not supported. Missing footprint
/// locks default to false. Board format 22 requires a nonempty assembly profile adoption
/// list. Board format 23 requires an authored stack field and allows adoptions alongside
/// the earlier board fields.
/// Project/17 requires a nonempty validated net registry in the sole instance home;
/// older project/instance headers refuse that vocabulary instead of discarding it.
/// Project/24 and project/39 require a nonempty part-group catalog. Expanded memberships use
/// board-owned instances/5, and compact memberships use instances/7 with a bounded UUID dictionary.
/// Project/36 requires pinned assembly profiles and allows either group membership encoding.
/// Project/45 requires differential pairs and board-owned instances/8; assembly profiles and
/// either group membership encoding remain optional under those headers.
/// Project/51 requires an active designator lock. Differential pairs are optional;
/// board-owned pairs still use instances/8 with either group membership encoding.
/// Project/61 uses the project/56 vocabulary with optional designator locks and accepts
/// instances/9, where the registry, pairs and either membership encoding are optional.
/// Project/62 adds optional output recipes for the registered board. When present, the
/// list is nonempty.
/// The older recipe envelopes stay readable and require recipes: project/47 follows project/36
/// without requiring profiles, project/57 follows project/51, and project/60 follows project/56
/// with optional designator locks.
/// Only the current project header accepts optional lifecycle assessments in
/// `library/lifecycle.json`; older headers refuse that document.
/// Project/79 accepts every project/75 record, class thermal settings included, each optional, and
/// reads each `comments/<id>.json` as one review comment. A header without any comment document is
/// accepted as a project without comments. It is also written after the last comment is deleted,
/// so a comment that another branch adds is still read after a merge.
/// Project/80 accepts every project/79 record, each optional, and requires `decoupling`. Project/81
/// makes that optional too and requires `rating_rules`, and project/82 makes both optional and
/// requires `erc_waivers`. Project/83 makes waivers optional and requires custom placement columns.
/// Project/84 makes the columns optional and requires class hole limits.
/// Project/85 makes class hole limits optional as well and requires `matching_groups` and no registered board.
/// Project/86 makes the groups optional and requires a current or temperature-rise target on a net or net class.
/// Project/87 makes those optional too and requires a panel recipe referencing a registered board.
/// Project/88 makes panel recipes optional too and requires BOM-only parts on at least one component.
/// Project/89 makes BOM-only parts optional too and requires schematic routing directives.
/// Project/90 makes directives optional too and carries embedded model assets pinned only by assembly variants.
/// They own the comment documents only when their `comments` field is true;
/// false is refused, and so is the field in project/79 and earlier.
/// Board format 24 requires explicit via intent and accepts optional extended stack fields
/// and assembly profile adoptions. Earlier headers refuse via intent.
/// Board format 25 requires a thermal/insulation material report and accepts assigned vias,
/// assembly profiles and extended stack fields optionally. Earlier headers refuse the reports.
/// Board format 72 accepts every format 71 record, with matching groups optional, and requires
/// a front or back solder mask entry; formats 59 through 68 and 71 also accept the entries, as
/// saved before format 72 existed.
/// Board formats 83 and 84 require nonempty reference intent and validate it against the board's
/// copper stack and net registry. Only format 84 requires an exact lineage review; formats 84 to
/// 95 and 97–102 permit one, and formats 85 to 95 and 97–102 accept reference intent optionally.
/// Board format 80 accepts every format 75 and 79 record (zone minimum widths, multi-layer
/// zones, matching groups and solder mask entries each optional), and requires a driving
/// relation. Board format 82 accepts every format 80 record with driving relations optional,
/// plus zone unconnected-island area limits, and requires an island area limit together with a
/// zone minimum width or a driving relation. Board format 85 accepts every format 84 record with
/// each optional and requires a circular-arc drawing edge. Board format 86 accepts every format
/// 85 record with each optional, drawing arcs included, and requires a via stitch group, which only
/// formats 86 to 95 and 97–102 accept; a board whose vias carry one is also refused unless it has a board
/// setup. Board format 87 accepts every format 86 record, each optional, and requires a relation
/// witness on a slanted edge. Board format 88 accepts every format 87 record, each optional, and
/// requires a solder mask rule. Format 89 accepts every format 88 record, each optional, and
/// requires a matching-group path member. Format 90 accepts every format 89 record, each
/// optional, and requires `dimension_follow` as `keep_layout`. Format 91 accepts every format 90
/// record, each optional, and requires a code drawing, which only formats 91 to 95 and 97–102 accept. Format
/// 92 accepts every format 91 record, each optional, and requires a parallel run limit, which only
/// formats 92 to 95 and 97–102 accept. Format 93 accepts every format 92 record, each optional, and
/// requires a matching-group pair member or pair skew limit, which earlier formats refuse. Format
/// 94 adds required non-default text readability to the optional format 93 vocabulary. Format 95
/// accepts every format 94 record, each optional, and requires a hatched zone. Format 96 requires
/// reference-only relations. Format 97 accepts every format 95 and 96 record, each optional, and
/// requires a waiver. Of the later formats only 88 to 95 and 97–102 accept the solder mask rule, 89 to
/// 95 and 97–102 path members, and 87 to 95 and 97–102 slanted witnesses. Older boards saved with
/// reference dimensions since format 59 upgrade on their next save.
/// Format 98 accepts format 97 records optionally and requires a drill limit or drill waiver.
/// Format 99 accepts format 98 records optionally and requires a via span.
/// Format 100 accepts those records optionally and requires a jumper waiver.
/// Format 101 accepts format 100 records optionally and requires an outline tie.
/// Format 102 accepts format 101 records optionally and requires a non-default removal limit.
pub fn decode_documents(documents: &Documents) -> Result<Arc<Project>, String> {
    decode_documents_with_relation_policy(documents, READ_EARLY_RELATION_HEADERS)
}

/// Decode with the legacy relation exception enabled or disabled. Neither policy allows
/// relations before format 59 or relaxes the separate driving and slanted-witness gates.
pub(crate) fn decode_documents_with_relation_policy(documents: &Documents, read_early_relations: bool) -> Result<Arc<Project>, String> {
    check_documents(documents)?;
    let mut project: ProjectDocument = parse_versioned(documents, ENTRY_POINT)?;
    // Project/70 is the current vocabulary with pinned 3D model records and optional assembly
    // variants; project/69 requires a nonempty variant registry and forbids pinned model records.
    // Project/73 adds variable electrical names. Project/74 adds sheet Simulation setups.
    // Project/75 accepts every project/74 record, each of them optional, and requires a class
    // with thermal settings; its `simulation_setup` field says whether the setup document exists.
    // Project/76 accepts every project/75 record, class thermal settings optional too, and requires
    // a component with alternate parts. Project/78 makes those optional as well and requires
    // `page_references`. Project/79 makes that optional too and owns the review comments. Project/80
    // takes every one of those records as optional, its `comments` field says whether it owns the
    // review comments, and it requires `decoupling`. Project/81 does the same with the ties optional
    // too, and requires `rating_rules`.
    // Project/82 does the same with the rating rules optional too, and requires `erc_waivers`.
    // Project/83 requires a custom placement layout and makes waivers optional too.
    // Project/84 requires class hole limits and makes the layout optional.
    // Project/85 makes both optional, and requires `matching_groups` in a project without a board. The
    // groups are checked below, once the net registry is loaded.
    // Project/86 makes the groups optional and requires a current or temperature-rise target, which is
    // also checked once the registry and the class catalog are loaded.
    // Project/87 makes sizing targets optional too and requires a panel recipe referencing a registered board.
    // Project/88 makes panel recipes optional too and requires BOM-only parts on at least one component.
    // Project/89 makes BOM-only parts optional too and requires schematic routing directives.
    // Project/90 makes directives optional too and adopts embedded model assets pinned only by
    // assembly-variant substitutions, which is checked once the parts are loaded.
    let clearance_format = project.format == CLEARANCE_PROJECT_FORMAT;
    let percent_clearance_format = project.format == PERCENT_CLEARANCE_PROJECT_FORMAT;
    let embedded_model_storage_format = project.format == VARIANT_MODEL_STORAGE_PROJECT_FORMAT;
    if project.net_label_clearance_nm.is_some() && project.net_label_clearance_percent.is_some() {
        return Err(format!("{ENTRY_POINT}: net label clearance cannot be stored as both a distance and a percentage."));
    }
    let label_clearance = project
        .net_label_clearance_nm
        .or_else(|| project.net_label_clearance_percent.map(|percent| crate::schematic::GRID_NM * i64::from(percent) / 100));
    if (!percent_clearance_format && clearance_format != project.net_label_clearance_nm.is_some())
        || (!percent_clearance_format && project.net_label_clearance_percent.is_some())
        || (percent_clearance_format && label_clearance.is_none())
        || label_clearance
            .is_some_and(|value| value == crate::net_labels::DEFAULT_CLEARANCE_NM || !crate::net_labels::CLEARANCE_CHOICES_NM.contains(&value))
    {
        return Err(format!(
            "{ENTRY_POINT}: project/92 requires non-default net_label_clearance_nm; project/91 requires its prior percentage field."
        ));
    }
    let variant_model_storage_format = clearance_format || percent_clearance_format || project.format == VARIANT_MODEL_STORAGE_PROJECT_FORMAT;
    let directives_format = project.format == DIRECTIVES_PROJECT_FORMAT;
    let optional_bom_parts = directives_format || variant_model_storage_format;
    let directives = match (optional_bom_parts, project.schematic_directives.take()) {
        (true, None) if variant_model_storage_format => Vec::new(),
        (true, Some(list)) if !list.is_empty() => list,
        (true, Some(_)) => return Err(format!("{ENTRY_POINT}: schematic_directives must hold at least one directive.")),
        (false, None) => Vec::new(),
        (required, _) => check_project_field(&project.format, "schematic_directives", required, !required).map(|()| Vec::new())?,
    };
    let bom_parts_format = project.format == BOM_PARTS_PROJECT_FORMAT;
    match (bom_parts_format, project.components.iter().any(|part| part.bom_parts.is_some())) {
        (false, true) if !optional_bom_parts => {
            return Err(format!(
                "{ENTRY_POINT}: BOM-only parts require {BOM_PARTS_PROJECT_FORMAT}, {DIRECTIVES_PROJECT_FORMAT} or {VARIANT_MODEL_STORAGE_PROJECT_FORMAT}."
            ));
        }
        (true, false) => return Err(format!("{ENTRY_POINT}: {BOM_PARTS_PROJECT_FORMAT} holds BOM-only parts, and that format requires them.")),
        _ => {}
    }
    let panel_format = project.format == PANEL_PROJECT_FORMAT;
    let optional_panel = bom_parts_format || optional_bom_parts;
    let optional_sizing = panel_format || optional_panel;
    let sizing_format = project.format == SIZING_PROJECT_FORMAT;
    let matching_format = project.format == MATCHING_PROJECT_FORMAT;
    let schematic_groups = project.matching_groups.take();
    let optional_groups = optional_sizing || sizing_format;
    if !optional_groups && matching_format != schematic_groups.is_some() {
        check_project_field(&project.format, "matching_groups", matching_format, schematic_groups.is_some())?;
    }
    let class_hole_format = project.format == CLASS_HOLE_PROJECT_FORMAT;
    let requires_columns = project.format == PLACEMENT_COLUMNS_PROJECT_FORMAT;
    let placement_format = optional_groups || matching_format || class_hole_format || requires_columns;
    let waiver_format = placement_format || project.format == WAIVER_PROJECT_FORMAT;
    let erc_waivers = match (waiver_format, project.erc_waivers.take()) {
        (true, None) if placement_format => Vec::new(),
        (true, Some(waivers)) if !waivers.is_empty() => {
            crate::erc::waivers::validate(&waivers).map_err(|error| format!("{ENTRY_POINT}: {error}."))?;
            waivers
        }
        (true, Some(_)) => return Err(format!("{ENTRY_POINT}: erc_waivers must hold at least one waiver.")),
        (false, None) => Vec::new(),
        (required, _) => check_project_field(&project.format, "erc_waivers", required, !required).map(|()| Vec::new())?,
    };
    let rating_format = waiver_format || project.format == RATING_PROJECT_FORMAT;
    let rating_rules = match (rating_format, project.rating_rules.take()) {
        (true, None) if waiver_format => Default::default(),
        (true, Some(rules)) if !rules.is_empty() => {
            rules.validate().map_err(|error| format!("{ENTRY_POINT}: {error}."))?;
            rules
        }
        (true, Some(_)) => return Err(format!("{ENTRY_POINT}: rating_rules must hold at least one rule.")),
        (false, None) => crate::erc::voltage_rating::Rules::default(),
        (required, _) => check_project_field(&project.format, "rating_rules", required, !required).map(|()| Default::default())?,
    };
    let decoupling_format = rating_format || project.format == DECOUPLING_PROJECT_FORMAT;
    let decoupling = match (decoupling_format, project.decoupling.take()) {
        (true, None) if rating_format => crate::decoupling::Decoupling::default(),
        (true, Some(ties)) if !ties.is_empty() => {
            ties.validate().map_err(|error| format!("{ENTRY_POINT}: {error}."))?;
            ties
        }
        (true, Some(_)) => return Err(format!("{ENTRY_POINT}: decoupling must hold a tie or a default distance.")),
        (false, None) => crate::decoupling::Decoupling::default(),
        (required, _) => check_project_field(&project.format, "decoupling", required, !required).map(|()| Default::default())?,
    };
    let comment_format = project.format == COMMENT_PROJECT_FORMAT;
    let owns_comments = match (project.format.as_str(), project.comments) {
        (COMMENT_PROJECT_FORMAT, None) => true,
        (format, Some(true)) if COMMENT_FLAG_FORMATS.contains(&format) => true,
        (format, Some(false)) if COMMENT_FLAG_FORMATS.contains(&format) => {
            return Err(format!("{ENTRY_POINT}: comments is true or omitted."));
        }
        (format, Some(_)) => return Err(format!("{ENTRY_POINT}: comments not allowed in {format}.")),
        (_, None) => false,
    };
    let page_reference_format = project.format == PAGE_REFERENCE_PROJECT_FORMAT;
    // The formats that accept every earlier record, each of them optional.
    let open_format = page_reference_format || comment_format || decoupling_format;
    let page_references = match (open_format, project.page_references.take()) {
        (true, Some(settings)) => Some(settings.validate().map_err(|error| format!("{ENTRY_POINT}: {error}."))?),
        (false, None) => None,
        (true, None) if !page_reference_format => None,
        (required, _) => check_project_field(&project.format, "page_references", required, !required).map(|()| None)?,
    };
    let class_thermal_format = project.format == CLASS_THERMAL_PROJECT_FORMAT;
    let alternates_format = project.format == ALTERNATES_PROJECT_FORMAT;
    let variable_format = open_format || alternates_format || class_thermal_format || project.format == VARIABLE_NET_PROJECT_FORMAT;
    let setup_format = match (project.format.as_str(), project.simulation_setup) {
        (SIMULATION_SETUP_PROJECT_FORMAT, None)
        | (
            CLASS_THERMAL_PROJECT_FORMAT
            | ALTERNATES_PROJECT_FORMAT
            | PAGE_REFERENCE_PROJECT_FORMAT
            | COMMENT_PROJECT_FORMAT
            | DECOUPLING_PROJECT_FORMAT
            | RATING_PROJECT_FORMAT
            | WAIVER_PROJECT_FORMAT
            | PLACEMENT_COLUMNS_PROJECT_FORMAT
            | CLASS_HOLE_PROJECT_FORMAT
            | MATCHING_PROJECT_FORMAT
            | SIZING_PROJECT_FORMAT
            | PANEL_PROJECT_FORMAT
            | BOM_PARTS_PROJECT_FORMAT
            | DIRECTIVES_PROJECT_FORMAT
            | VARIANT_MODEL_STORAGE_PROJECT_FORMAT
            | PERCENT_CLEARANCE_PROJECT_FORMAT
            | CLEARANCE_PROJECT_FORMAT,
            Some(true),
        ) => true,
        (
            CLASS_THERMAL_PROJECT_FORMAT
            | ALTERNATES_PROJECT_FORMAT
            | PAGE_REFERENCE_PROJECT_FORMAT
            | COMMENT_PROJECT_FORMAT
            | DECOUPLING_PROJECT_FORMAT
            | RATING_PROJECT_FORMAT
            | WAIVER_PROJECT_FORMAT
            | PLACEMENT_COLUMNS_PROJECT_FORMAT
            | CLASS_HOLE_PROJECT_FORMAT
            | MATCHING_PROJECT_FORMAT
            | SIZING_PROJECT_FORMAT
            | PANEL_PROJECT_FORMAT
            | BOM_PARTS_PROJECT_FORMAT
            | DIRECTIVES_PROJECT_FORMAT
            | VARIANT_MODEL_STORAGE_PROJECT_FORMAT
            | PERCENT_CLEARANCE_PROJECT_FORMAT
            | CLEARANCE_PROJECT_FORMAT,
            Some(false),
        ) => {
            return Err(format!("{ENTRY_POINT}: simulation_setup is true or omitted."));
        }
        (format, Some(_)) => return Err(format!("{ENTRY_POINT}: simulation_setup not allowed in {format}.")),
        (_, None) => false,
    };
    let review_comments = decode_comments(documents, owns_comments)?;
    // Checked first, so an earlier header names the alternates rather than a later rule.
    match (alternates_format, project.components.iter().any(|part| part.alternates.is_some())) {
        (false, true) if !open_format => return Err(format!("{ENTRY_POINT}: Alternate parts require {ALTERNATES_PROJECT_FORMAT}.")),
        (true, false) => return Err(format!("{ENTRY_POINT}: {ALTERNATES_PROJECT_FORMAT} holds alternate parts, and that format requires them.")),
        _ => {}
    }
    let storage_format = project.format == STORAGE_PROJECT_FORMAT || ((variable_format || setup_format) && project.model_storage.is_some());
    let simulation_format = variable_format || setup_format || storage_format || project.format == SIMULATION_PROJECT_FORMAT;
    let simulation_setups = match (setup_format, documents.contains_key(SIMULATION_SETUP_PATH)) {
        (true, true) => {
            let doc: SimulationSetupDocument = parse_versioned(documents, SIMULATION_SETUP_PATH)?;
            let bytes = std::str::from_utf8(&documents[SIMULATION_SETUP_PATH]).map_err(|error| format!("{SIMULATION_SETUP_PATH}: {error}"))?;
            super::reject_duplicate_json_keys(bytes).map_err(|error| format!("{SIMULATION_SETUP_PATH}: {error}"))?;
            if doc.format != SIMULATION_SETUP_FORMAT || doc.sheets.is_empty() {
                return Err(format!("{SIMULATION_SETUP_PATH}: invalid simulation setup document."));
            }
            doc.sheets
        }
        (true, false) | (false, true) => {
            return Err(format!(
                "{SIMULATION_SETUP_PATH} and {SIMULATION_SETUP_PROJECT_FORMAT}, or simulation_setup in {CLASS_THERMAL_PROJECT_FORMAT}, {ALTERNATES_PROJECT_FORMAT}, {PAGE_REFERENCE_PROJECT_FORMAT}, {COMMENT_PROJECT_FORMAT}, {DECOUPLING_PROJECT_FORMAT}, {RATING_PROJECT_FORMAT}, {WAIVER_PROJECT_FORMAT}, {PLACEMENT_COLUMNS_PROJECT_FORMAT}, {CLASS_HOLE_PROJECT_FORMAT}, {MATCHING_PROJECT_FORMAT}, {SIZING_PROJECT_FORMAT}, {PANEL_PROJECT_FORMAT}, {BOM_PARTS_PROJECT_FORMAT}, {DIRECTIVES_PROJECT_FORMAT} or {VARIANT_MODEL_STORAGE_PROJECT_FORMAT}, require each other."
            ));
        }
        (false, false) => Default::default(),
    };
    if !simulation_format && project.components.iter().any(|part| part.simulation_source.is_some()) {
        return Err(format!("{ENTRY_POINT}: simulation source settings require {SIMULATION_PROJECT_FORMAT}."));
    }
    let model_format = simulation_format || project.format == MODEL_PROJECT_FORMAT;
    let model_storage = match (storage_format, project.model_storage.take()) {
        (true, Some(stored)) => {
            crate::part_instances::model_storage::ModelStorage::read(stored).map_err(|error| format!("{ENTRY_POINT}: model_storage: {error}."))?
        }
        (false, None) => Default::default(),
        (required, _) => check_project_field(&project.format, "model_storage", required, !required).map(|_| Default::default())?,
    };
    let variant_format = project.format == VARIANT_PROJECT_FORMAT;
    // Check the original envelope, before variant and model headers are normalized below.
    // Every feature envelope selected by project_write_format_for inherits the base rule record.
    let supports_rules = project.format == CURRENT_PROJECT_FORMAT || variant_format || model_format;
    let variant_ids = match (variant_format, model_format, project.assembly_variants.take()) {
        (true, _, Some(ids)) | (_, true, Some(ids)) if !ids.is_empty() => {
            // Bound the registry before any variant document is decoded for it.
            if ids.len() > crate::board::assembly::variants::MAX_VARIANTS || ids.windows(2).any(|pair| pair[0] >= pair[1]) {
                return Err(format!(
                    "{ENTRY_POINT}: assembly_variants lists at most {} distinct IDs in ascending order.",
                    crate::board::assembly::variants::MAX_VARIANTS
                ));
            }
            project.format = CURRENT_PROJECT_FORMAT.into();
            ids
        }
        (false, true, None) => {
            project.format = CURRENT_PROJECT_FORMAT.into();
            Vec::new()
        }
        (false, false, None) => Vec::new(),
        _ => {
            return Err(format!(
                "{ENTRY_POINT}: assembly_variants requires {VARIANT_PROJECT_FORMAT}, {MODEL_PROJECT_FORMAT}, {STORAGE_PROJECT_FORMAT} or {SIMULATION_SETUP_PROJECT_FORMAT} and a nonempty list; {VARIANT_PROJECT_FORMAT} requires it."
            ));
        }
    };
    if !model_format && let Some(path) = documents.keys().find(|path| path.starts_with("library/models/")) {
        return Err(format!("{path}: pinned model records require {MODEL_PROJECT_FORMAT}."));
    }
    let mut compact_part_groups = project.format == COMPACT_PART_GROUP_PROJECT_FORMAT;
    let current_format = project.format == CURRENT_PROJECT_FORMAT;
    if !supports_rules && project.design_rules.is_some() {
        return Err(format!("{ENTRY_POINT}: design_rules requires {CURRENT_PROJECT_FORMAT} or a supported extension of it"));
    }
    let design_rules = project.design_rules.take().map(crate::design_rules::decode).transpose()?.unwrap_or_default();
    let local_library = match documents.get(LOCAL_LIBRARY_PATH) {
        Some(bytes) if current_format => crate::library::sources::inventory::LocalLibrary::decode(bytes)?,
        Some(_) => return Err(format!("{LOCAL_LIBRARY_PATH} requires {CURRENT_PROJECT_FORMAT}.")),
        None => Default::default(),
    };
    let lifecycle = match documents.get(LIFECYCLE_PATH) {
        Some(bytes) if current_format => {
            crate::library::sources::lifecycle::Assessments::decode(bytes).map_err(|error| format!("{LIFECYCLE_PATH}: {error}"))?
        }
        Some(_) => return Err(format!("{LIFECYCLE_PATH} requires {CURRENT_PROJECT_FORMAT}.")),
        None => Default::default(),
    };
    let legacy_appearance = project.format == LEGACY_APPEARANCE_PROJECT_FORMAT;
    let pre_intent = project.format == PRE_INTENT_PROJECT_FORMAT;
    let supports_appearance = current_format || pre_intent || legacy_appearance;
    let canonical_instances = match project.format.as_str() {
        CURRENT_PROJECT_FORMAT => Some(CURRENT_INSTANCES_FORMAT),
        PRE_INTENT_PROJECT_FORMAT => Some(PRE_INTENT_INSTANCES_FORMAT),
        PRE_RECIPE_PROJECT_FORMAT | PRE_APPEARANCE_PROJECT_FORMAT | LEGACY_APPEARANCE_PROJECT_FORMAT => Some(PRE_APPEARANCE_INSTANCES_FORMAT),
        _ => None,
    };
    let supports_optional_recipes = current_format || pre_intent || project.format == PRE_APPEARANCE_PROJECT_FORMAT;
    let recipe_format =
        matches!(project.format.as_str(), OUTPUT_RECIPE_PROJECT_FORMAT | RECIPE_LOCK_PROJECT_FORMAT | RECIPE_PIN_FUNCTION_PROJECT_FORMAT);
    let optional_locks = canonical_instances.is_some() || project.format == RECIPE_PIN_FUNCTION_PROJECT_FORMAT;
    // Recipes were required in the three feature-selected envelopes and optional from /62 onward.
    if (if recipe_format { project.output_recipes.is_none() } else { !supports_optional_recipes && project.output_recipes.is_some() })
        || project.output_recipes.as_ref().is_some_and(Vec::is_empty)
    {
        return Err(
            "project.json: output_recipes requires project format 47, 57, 60, 62, 63 or 68 and a nonempty array; formats 47, 57 and 60 require it."
                .into(),
        );
    }
    let mut output_recipes = project.output_recipes.take().unwrap_or_default();
    let has_panel = output_recipes.iter().any(|recipe| recipe.content.panel.is_some());
    if (panel_format && !has_panel) || (has_panel && !panel_format && !optional_panel) {
        return Err(format!(
            "{ENTRY_POINT}: panel recipes require {PANEL_PROJECT_FORMAT}, {BOM_PARTS_PROJECT_FORMAT}, {DIRECTIVES_PROJECT_FORMAT} or {VARIANT_MODEL_STORAGE_PROJECT_FORMAT}, and {PANEL_PROJECT_FORMAT} requires at least one panel recipe."
        ));
    }
    let mut has_columns = false;
    for columns in output_recipes.iter().filter_map(|recipe| recipe.content.placement_columns.as_deref()) {
        if !placement_format {
            return Err(format!("{ENTRY_POINT}: placement_columns requires {PLACEMENT_COLUMNS_PROJECT_FORMAT}."));
        }
        if crate::board::output_recipe::is_standard_layout(columns) {
            return Err(format!("{ENTRY_POINT}: omit placement_columns for the standard layout."));
        }
        has_columns = true;
    }
    if requires_columns && !has_columns {
        return Err(format!("{ENTRY_POINT}: {PLACEMENT_COLUMNS_PROJECT_FORMAT} requires custom placement_columns."));
    }
    // The current envelope shares the project/56 vocabulary but makes locks optional.
    let layout_format = project.layout_format().to_owned();
    let incoming_format = std::mem::replace(&mut project.format, layout_format);
    // Project/22 is a superset of project/21: it requires nonempty project parameters, and its
    // net-class catalog, class assignments, net registry and no-connect intent are optional.
    let lock_format = matches!(project.format.as_str(), DESIGNATOR_LOCK_PROJECT_FORMAT | PIN_FUNCTION_LOCK_PROJECT_FORMAT);
    let profile_format = project.format == ASSEMBLY_PROFILE_PROJECT_FORMAT;
    let pair_format = project.format == PAIR_PROJECT_FORMAT;
    let pin_function_format = matches!(project.format.as_str(), PIN_FUNCTION_PROJECT_FORMAT | PIN_FUNCTION_LOCK_PROJECT_FORMAT);
    if !lock_format && !pair_format && !pin_function_format && !recipe_format {
        check_project_field(&incoming_format, "assembly_profiles", profile_format, project.assembly_profiles.is_some())?;
    }
    if project.assembly_profiles.as_ref().is_some_and(|catalog| catalog.is_empty()) {
        return Err(format!("{ENTRY_POINT}: assembly_profiles must be nonempty when present in {incoming_format}."));
    }
    let profile_catalog = project.assembly_profiles.take().unwrap_or_default();
    let parameter_format = project.format == PARAMETER_PROJECT_FORMAT;
    if project.components.iter().any(|part| part.designator_locked == Some(false)) {
        return Err(format!("{ENTRY_POINT}: designator_locked must be true when present in {incoming_format}; omit unlocked flags."));
    }
    if !optional_locks {
        let has_lock = project.components.iter().any(|part| part.designator_locked.is_some());
        if lock_format && !has_lock {
            return Err(format!("{ENTRY_POINT}: {incoming_format} requires at least one true designator_locked flag."));
        }
        check_project_field(&incoming_format, "designator_locked", lock_format, has_lock)?;
    }
    let occurrences = matches!(
        project.format.as_str(),
        OCCURRENCE_PROJECT_FORMAT
            | NET_PROJECT_FORMAT
            | NO_CONNECT_PROJECT_FORMAT
            | CLASS_PROJECT_FORMAT
            | BINDING_PROJECT_FORMAT
            | PARAMETER_PROJECT_FORMAT
            | GENERATED_NET_PROJECT_FORMAT
            | DESIGNATOR_LOCK_PROJECT_FORMAT
            | ASSEMBLY_PROFILE_PROJECT_FORMAT
            | PART_GROUP_PROJECT_FORMAT
            | PAIR_PROJECT_FORMAT
            | PIN_FUNCTION_PROJECT_FORMAT
            | PIN_FUNCTION_LOCK_PROJECT_FORMAT
    );
    let net_format = project.format == NET_PROJECT_FORMAT;
    let binding_format = project.format == BINDING_PROJECT_FORMAT;
    let generated_net_format = project.format == GENERATED_NET_PROJECT_FORMAT;
    // Project/24 is a superset of project/23: it requires a nonempty part-group catalog,
    // and every record project/23 accepts is optional, including generated net numbers.
    let part_group_format = project.format == PART_GROUP_PROJECT_FORMAT;
    let optional_part_groups = lock_format || profile_format || pair_format || pin_function_format;
    let supports_part_groups = part_group_format || optional_part_groups;
    let superset_format = generated_net_format || supports_part_groups;
    let class_format = matches!(project.format.as_str(), CLASS_PROJECT_FORMAT | BINDING_PROJECT_FORMAT);
    let no_connect_format = matches!(
        project.format.as_str(),
        NO_CONNECT_PROJECT_FORMAT
            | CLASS_PROJECT_FORMAT
            | BINDING_PROJECT_FORMAT
            | PARAMETER_PROJECT_FORMAT
            | GENERATED_NET_PROJECT_FORMAT
            | DESIGNATOR_LOCK_PROJECT_FORMAT
            | ASSEMBLY_PROFILE_PROJECT_FORMAT
            | PART_GROUP_PROJECT_FORMAT
            | PAIR_PROJECT_FORMAT
            | PIN_FUNCTION_PROJECT_FORMAT
            | PIN_FUNCTION_LOCK_PROJECT_FORMAT
    );
    if !parameter_format && !superset_format {
        check_project_field(&incoming_format, "net_classes", class_format, project.net_classes.is_some())?;
    }
    if !superset_format {
        check_project_field(&incoming_format, "parameters", parameter_format, project.parameters.is_some())?;
    } else if project.parameters.as_ref().is_some_and(|items| items.is_empty()) {
        return Err(format!("{ENTRY_POINT}: parameters must be nonempty when present in {incoming_format}."));
    }
    let project_parameters = project.parameters.take().unwrap_or_default();
    if parameter_format && project_parameters.is_empty() {
        return Err("Empty project parameter lists must be omitted.".into());
    }
    crate::parameters::check(&project_parameters, crate::parameters::Scope::Project).map_err(|error| format!("{ENTRY_POINT}: {error}"))?;
    if !optional_part_groups {
        check_project_field(&incoming_format, "part_groups", part_group_format, project.part_groups.is_some())?;
    }
    let mut part_groups = project.part_groups.take();
    if let Some(catalog) = &mut part_groups {
        catalog.validate()?;
        if catalog.groups.is_empty() {
            return Err("Empty part-group catalogs must be omitted.".into());
        }
        catalog.groups.sort_by_key(|group| group.id);
    }
    let mut net_classes = project.net_classes.take();
    if let Some(catalog) = &mut net_classes {
        catalog.validate()?;
        if catalog.definitions.is_empty() {
            return Err("Empty net-class catalogs must be omitted.".into());
        }
        catalog.definitions.sort_by_key(|class| class.id);
    }
    if !no_connect_format && project.components.iter().any(|part| part.no_connects.is_some()) {
        return Err(format!("{ENTRY_POINT}: no_connects are not allowed in {incoming_format}."));
    }
    if !pin_function_format && project.components.iter().any(|part| part.pin_functions.is_some()) {
        return Err(format!("{ENTRY_POINT}: pin_functions are not allowed in {incoming_format}."));
    }
    let part_format = matches!(
        project.format.as_str(),
        PART_PROJECT_FORMAT
            | OCCURRENCE_PROJECT_FORMAT
            | NET_PROJECT_FORMAT
            | NO_CONNECT_PROJECT_FORMAT
            | CLASS_PROJECT_FORMAT
            | BINDING_PROJECT_FORMAT
            | PARAMETER_PROJECT_FORMAT
            | GENERATED_NET_PROJECT_FORMAT
            | DESIGNATOR_LOCK_PROJECT_FORMAT
            | ASSEMBLY_PROFILE_PROJECT_FORMAT
            | PART_GROUP_PROJECT_FORMAT
            | PAIR_PROJECT_FORMAT
            | PIN_FUNCTION_PROJECT_FORMAT
            | PIN_FUNCTION_LOCK_PROJECT_FORMAT
    );
    let foldered = project.layout_root.is_some();
    if !part_format
        && project
            .footprint_choices
            .as_ref()
            .is_some_and(|choices| choices.iter().any(|choice| crate::library::parts::mapping::extended(&choice.mapping, &choice.unconnected_pads)))
    {
        return Err(format!("{ENTRY_POINT}: extended package mappings are not allowed in {incoming_format}."));
    }
    let (mut registrations, storage_layout) = project.registry()?;
    if !output_recipes.is_empty() {
        let board = registrations.as_ref().and_then(|records| records.first()).map(|record| record.id);
        crate::board::output_recipe::validate_recipes(&output_recipes, board).map_err(|error| format!("{ENTRY_POINT}: {error}"))?;
        output_recipes.sort_by_key(|recipe| recipe.id);
    }
    let board_path = project_board_path(&documents[ENTRY_POINT])?;
    let registered = (part_format && project.boards.is_some())
        || matches!(
            project.format.as_str(),
            OPTIONAL_BOARD_PROJECT_FORMAT | OPTIONAL_BOARD_FIELDS_PROJECT_FORMAT | SCHEMATIC_PACKAGES_PROJECT_FORMAT | FOLDER_PROJECT_FORMAT
        );
    let fields = part_format
        || matches!(
            project.format.as_str(),
            FIELDS_PROJECT_FORMAT | OPTIONAL_BOARD_FIELDS_PROJECT_FORMAT | SCHEMATIC_PACKAGES_PROJECT_FORMAT | FOLDER_PROJECT_FORMAT
        );
    let schematic_packages = project.footprint_choices.is_some();
    if !matches!(
        project.format.as_str(),
        PROJECT_FORMAT
            | PREVIOUS_PROJECT_FORMAT
            | WATERMARK_PROJECT_FORMAT
            | OPTIONAL_BOARD_PROJECT_FORMAT
            | FIELDS_PROJECT_FORMAT
            | OPTIONAL_BOARD_FIELDS_PROJECT_FORMAT
            | SCHEMATIC_PACKAGES_PROJECT_FORMAT
            | FOLDER_PROJECT_FORMAT
            | PART_PROJECT_FORMAT
            | OCCURRENCE_PROJECT_FORMAT
            | NET_PROJECT_FORMAT
            | NO_CONNECT_PROJECT_FORMAT
            | CLASS_PROJECT_FORMAT
            | BINDING_PROJECT_FORMAT
            | PARAMETER_PROJECT_FORMAT
            | GENERATED_NET_PROJECT_FORMAT
            | DESIGNATOR_LOCK_PROJECT_FORMAT
            | ASSEMBLY_PROFILE_PROJECT_FORMAT
            | PART_GROUP_PROJECT_FORMAT
            | PAIR_PROJECT_FORMAT
            | PIN_FUNCTION_PROJECT_FORMAT
            | PIN_FUNCTION_LOCK_PROJECT_FORMAT
    ) || registered != project.boards.is_some()
    {
        return Err(format!("{ENTRY_POINT}: unsupported project format or incompatible board registration for {incoming_format}."));
    }
    if !occurrences && project.schematic_instances.is_some() {
        return Err(format!("{ENTRY_POINT}: schematic_instances is not allowed in {incoming_format}."));
    }
    if !foldered && !part_format {
        check_project_field(&incoming_format, "footprint_choices", project.format == SCHEMATIC_PACKAGES_PROJECT_FORMAT, schematic_packages)?;
    }
    if project.footprint_choices.as_ref().is_some_and(|choices| choices.is_empty() || choices.len() > MAX_SYMBOLS) {
        return Err(format!("{ENTRY_POINT}: footprint_choices must contain 1 to {MAX_SYMBOLS} entries in {incoming_format}."));
    }
    if schematic_packages && !project.boards.as_ref().is_some_and(|items| items.is_empty()) {
        return Err(format!("{ENTRY_POINT}: footprint_choices require an empty boards list in {incoming_format}."));
    }
    if !part_format && project.components.iter().any(|component| component.part.is_some()) {
        return Err(format!("{ENTRY_POINT}: pinned part selections are not allowed in {incoming_format}."));
    }
    if !fields && project.components.iter().any(|component| component.metadata.is_some()) {
        return Err(format!("{ENTRY_POINT}: component metadata is not allowed in {incoming_format}."));
    }
    let requires_watermark = matches!(
        project.format.as_str(),
        WATERMARK_PROJECT_FORMAT
            | OPTIONAL_BOARD_PROJECT_FORMAT
            | FIELDS_PROJECT_FORMAT
            | OPTIONAL_BOARD_FIELDS_PROJECT_FORMAT
            | SCHEMATIC_PACKAGES_PROJECT_FORMAT
            | FOLDER_PROJECT_FORMAT
            | PART_PROJECT_FORMAT
            | OCCURRENCE_PROJECT_FORMAT
            | NET_PROJECT_FORMAT
            | NO_CONNECT_PROJECT_FORMAT
            | CLASS_PROJECT_FORMAT
            | BINDING_PROJECT_FORMAT
            | PARAMETER_PROJECT_FORMAT
            | GENERATED_NET_PROJECT_FORMAT
            | DESIGNATOR_LOCK_PROJECT_FORMAT
            | ASSEMBLY_PROFILE_PROJECT_FORMAT
            | PART_GROUP_PROJECT_FORMAT
            | PAIR_PROJECT_FORMAT
            | PIN_FUNCTION_PROJECT_FORMAT
            | PIN_FUNCTION_LOCK_PROJECT_FORMAT
    );
    check_project_field(&incoming_format, "numeric_id_high_water", requires_watermark, project.numeric_id_high_water.is_some())?;
    if project.sheets.is_empty()
        || project.sheets.len() > crate::sheets::MAX_SHEETS
        || (project.format == PREVIOUS_PROJECT_FORMAT && project.sheets.len() != 1)
    {
        return Err(format!("{ENTRY_POINT}: invalid sheet count for {incoming_format}."));
    }
    let mut sheet_ids = BTreeSet::from([project.id]);
    let mut sheet_names = BTreeSet::new();
    let mut used = BTreeSet::from([ENTRY_POINT.to_owned()]);
    if setup_format {
        used.insert(SIMULATION_SETUP_PATH.to_owned());
    }
    if !local_library.is_empty() {
        used.insert(LOCAL_LIBRARY_PATH.to_owned());
    }
    if !lifecycle.is_empty() {
        used.insert(LIFECYCLE_PATH.to_owned());
    }
    used.extend(review_comments.keys().map(|id| comment_path(*id)));
    let mut assembly_variants = Vec::with_capacity(variant_ids.len());
    // Substitutes by variant index, resolved once the pinned library records are read.
    let mut substitute_records = Vec::new();
    for id in variant_ids {
        let path = variant_path(id);
        let bytes = documents.get(&path).ok_or_else(|| format!("{path}: missing assembly variant document"))?;
        refuse_newer_tag(&path, bytes, crate::board::assembly::variants::ENTRIES_FORMAT)?;
        let (variant, records) = crate::board::assembly::variants::Variant::decode(bytes).map_err(|error| format!("{path}: {error}"))?;
        if variant.id != id {
            return Err(format!("{path}: variant identity does not match {ENTRY_POINT}"));
        }
        substitute_records.extend(records.into_iter().map(|(ordinal, record)| (assembly_variants.len(), ordinal, record)));
        assembly_variants.push(variant);
        used.insert(path);
    }
    crate::board::assembly::variants::validate(&assembly_variants).map_err(|error| format!("{ENTRY_POINT}: {error}"))?;
    let instance_records = if occurrences {
        match (project_instances_path(&documents[ENTRY_POINT])?, project.schematic_instances.clone()) {
            (Some(path), None) => {
                let instance: InstancesDocument = parse_versioned(documents, &path)?;
                let registered = registrations.as_ref().and_then(|records| records.first()).map(|record| record.id);
                let canonical_header = canonical_instances == Some(instance.format.as_str());
                if current_format && !canonical_header && instance.net_registry.as_ref().is_some_and(crate::nets::Registry::has_authored_intent) {
                    return Err(format!("{path}: board-owned authored electrical intent requires {CURRENT_INSTANCES_FORMAT}."));
                }
                if (legacy_appearance && !canonical_header)
                    || (instance.net_registry.as_ref().is_some_and(crate::nets::Registry::has_appearance)
                        && !(supports_appearance && canonical_header))
                {
                    return Err(format!(
                        "{path}: net wire appearance requires project/68 with instances/12, project/63 with instances/10, or legacy project/52 with instances/9"
                    ));
                }
                let expected = if canonical_header {
                    compact_part_groups = instance.compact_part_group_memberships.is_some();
                    instance.format.as_str()
                } else {
                    let optional_bindings = (parameter_format || superset_format)
                        && instance.net_registry.as_ref().is_some_and(crate::nets::Registry::has_class_bindings);
                    let numbered = supports_part_groups && instance.net_registry.as_ref().is_some_and(crate::nets::Registry::has_generated_numbers);
                    let pair_instances = pair_format
                        || ((recipe_format || lock_format || pin_function_format)
                            && instance.net_registry.as_ref().is_some_and(crate::nets::Registry::has_pairs));
                    if pair_instances {
                        // Instances/8 keeps its header for either membership encoding.
                        compact_part_groups = instance.compact_part_group_memberships.is_some();
                    } else if optional_part_groups {
                        // Without pairs, the instance header distinguishes the two encodings.
                        compact_part_groups = instance.format == COMPACT_PART_GROUP_INSTANCES_FORMAT;
                    }
                    if pair_instances {
                        PAIR_INSTANCES_FORMAT
                    } else if compact_part_groups {
                        COMPACT_PART_GROUP_INSTANCES_FORMAT
                    } else if supports_part_groups && instance.part_group_memberships.is_some() {
                        PART_GROUP_INSTANCES_FORMAT
                    } else if generated_net_format || numbered {
                        GENERATED_NET_INSTANCES_FORMAT
                    } else if binding_format || optional_bindings {
                        BINDING_INSTANCES_FORMAT
                    } else if net_format || (no_connect_format && instance.net_registry.is_some()) {
                        NET_INSTANCES_FORMAT
                    } else {
                        INSTANCES_FORMAT
                    }
                };
                if instance.format != expected || Some(instance.board) != registered {
                    return Err(format!("{path}: unsupported instances format or foreign board header"));
                }
                used.insert(path);
                Some(
                    StoredInstances {
                        circuit_uses: instance.circuit_uses,
                        sheet_occurrences: instance.sheet_occurrences,
                        net_registry: instance.net_registry,
                        part_group_memberships: instance.part_group_memberships,
                        compact_part_group_memberships: instance.compact_part_group_memberships,
                    }
                    .into_records(compact_part_groups)?,
                )
            }
            (None, Some(records)) if !supports_part_groups && records.part_group_memberships.is_some() => {
                return Err(format!("{ENTRY_POINT}: part_group_memberships is not allowed in {incoming_format}."));
            }
            (None, Some(records)) => {
                if optional_part_groups {
                    compact_part_groups = records.compact_part_group_memberships.is_some();
                }
                Some(records.into_records(compact_part_groups)?)
            }
            _ => return Err("Instance records require exactly one schematic or registered-board storage home.".into()),
        }
    } else {
        None
    };
    let has_bindings =
        instance_records.as_ref().and_then(|records| records.net_registry.as_ref()).is_some_and(crate::nets::Registry::has_class_bindings);
    if !parameter_format && !superset_format {
        check_project_field(&incoming_format, "net class assignments", binding_format, has_bindings)?;
    } else if has_bindings && net_classes.is_none() {
        return Err(format!("{ENTRY_POINT}: net class assignments require a net-class catalog in {incoming_format}."));
    }
    let stored_registry = instance_records.as_ref().and_then(|records| records.net_registry.as_ref());
    if !supports_appearance && stored_registry.is_some_and(crate::nets::Registry::has_appearance) {
        return Err("Net wire appearance requires project format 68, 63 or legacy format 52.".into());
    }
    if !lock_format && !recipe_format && !pin_function_format {
        check_project_field(&incoming_format, "differential pairs", pair_format, stored_registry.is_some_and(crate::nets::Registry::has_pairs))?;
    }
    // The project envelope versions authored net and class intent, including fields nested
    // inside the project-owned net-class catalog. Older projects cannot carry them.
    let net_intent = stored_registry.is_some_and(crate::nets::Registry::has_authored_intent);
    let class_intent = net_classes.as_ref().is_some_and(crate::net_classes::Catalog::has_authored_intent);
    if !current_format && (net_intent || class_intent) {
        return Err(format!("Authored electrical intent requires {CURRENT_PROJECT_FORMAT}."));
    }
    let sizing =
        stored_registry.is_some_and(crate::nets::Registry::has_sizing) || net_classes.as_ref().is_some_and(crate::net_classes::Catalog::has_sizing);
    if (sizing_format && !sizing) || (sizing && !sizing_format && !optional_sizing) {
        return Err(format!(
            "Current and temperature-rise targets require {SIZING_PROJECT_FORMAT}, {PANEL_PROJECT_FORMAT}, {BOM_PARTS_PROJECT_FORMAT}, {DIRECTIVES_PROJECT_FORMAT} or {VARIANT_MODEL_STORAGE_PROJECT_FORMAT}, and {SIZING_PROJECT_FORMAT} requires at least one target."
        ));
    }
    let class_holes = net_classes.as_ref().is_some_and(crate::net_classes::Catalog::has_hole_limits);
    if (class_hole_format && !class_holes) || (class_holes && !class_hole_format && !matching_format && !optional_groups) {
        return Err(format!(
            "Class drill and slot limits require {CLASS_HOLE_PROJECT_FORMAT}, {MATCHING_PROJECT_FORMAT}, {SIZING_PROJECT_FORMAT}, {PANEL_PROJECT_FORMAT}, {BOM_PARTS_PROJECT_FORMAT}, {DIRECTIVES_PROJECT_FORMAT} or {VARIANT_MODEL_STORAGE_PROJECT_FORMAT}, and {CLASS_HOLE_PROJECT_FORMAT} requires at least one limit."
        ));
    }
    let has_thermal = net_classes.as_ref().is_some_and(crate::net_classes::Catalog::has_thermal);
    if has_thermal && !class_thermal_format && !alternates_format && !open_format {
        return Err(format!(
            "Class thermal settings require {CLASS_THERMAL_PROJECT_FORMAT}, {ALTERNATES_PROJECT_FORMAT}, {PAGE_REFERENCE_PROJECT_FORMAT}, {COMMENT_PROJECT_FORMAT}, {DECOUPLING_PROJECT_FORMAT}, {RATING_PROJECT_FORMAT}, {WAIVER_PROJECT_FORMAT}, {PLACEMENT_COLUMNS_PROJECT_FORMAT}, {CLASS_HOLE_PROJECT_FORMAT}, {MATCHING_PROJECT_FORMAT}, {SIZING_PROJECT_FORMAT}, {PANEL_PROJECT_FORMAT}, {BOM_PARTS_PROJECT_FORMAT}, {DIRECTIVES_PROJECT_FORMAT} or {VARIANT_MODEL_STORAGE_PROJECT_FORMAT}."
        ));
    }
    if class_thermal_format && !has_thermal {
        return Err(format!("{CLASS_THERMAL_PROJECT_FORMAT} holds class thermal settings, and that format requires them."));
    }
    let has_numbers = stored_registry.is_some_and(crate::nets::Registry::has_generated_numbers);
    if !supports_part_groups {
        check_project_field(&incoming_format, "generated net numbers", generated_net_format, has_numbers)?;
    }
    if superset_format
        && has_numbers
        && stored_registry.is_some_and(|registry| registry.records.iter().any(|record| record.generated_number.is_none()))
    {
        return Err(format!("{ENTRY_POINT}: a numbered net registry must specify generated_number on every record in {incoming_format}."));
    }
    if !no_connect_format {
        check_project_field(&incoming_format, "net_registry", net_format, stored_registry.is_some())?;
    }
    let mut layouts = Vec::new();
    let mut hierarchy_ids = BTreeSet::new();
    let mut anchors = BTreeSet::new();
    let mut hierarchy_sheets = Vec::new();
    let mut parsed_sheets = Vec::with_capacity(project.sheets.len());
    // Read all interfaces before resolving parent-side endpoint ownership.
    for reference in &project.sheets {
        let mut sheet: SheetDocument = parse_versioned(documents, &reference.file)?;
        if sheet.format == UNASSIGNED_SHEET_FORMAT {
            return Err(format!("{}: sheet format 13 is not a PCBCraft sheet format; drawings use sheet format 18, 19 or 20", reference.file));
        }
        let justified = sheet.format == JUSTIFIED_SHEET_FORMAT;
        if justified != sheet.net_labels.as_deref().is_some_and(|names| names.iter().any(|name| name.name_anchor().is_some())) {
            return Err(format!("{}: sheet format 21 and explicit net label justification require each other", reference.file));
        }
        let explicit_pins = sheet.format == SHEET_PIN_FORMAT;
        let drawing_lock_format = sheet.format == DRAWING_LOCK_SHEET_FORMAT;
        let drawing_bus_format = sheet.format == DRAWING_BUS_SHEET_FORMAT;
        let drawing_format = drawing_lock_format || drawing_bus_format || sheet.format == DRAWING_SHEET_FORMAT;
        let combined = sheet.format == LOCKED_MULTILINE_SHEET_FORMAT;
        let locked_buses = sheet.format == LOCKED_BUS_SHEET_FORMAT;
        let locks = drawing_lock_format || combined || locked_buses || sheet.format == LOCKED_WIRE_SHEET_FORMAT;
        // Formats 15, 17 and 19 require a bus record; format 20 carries them optionally.
        let bus_required = drawing_bus_format || locked_buses || sheet.format == BUS_SHEET_FORMAT;
        let bus_allowed = justified || bus_required || drawing_lock_format;
        // Formats 14 and 16 require a multi-line note; formats 15 and 17 to 20 allow one.
        let multiline = combined || sheet.format == MULTILINE_SHEET_FORMAT;
        let multiline_allowed = multiline || drawing_format || bus_allowed;
        let current = explicit_pins || locks || drawing_format || bus_allowed || multiline || sheet.format == CURRENT_SHEET_FORMAT;
        let has_pin_positions = sheet.labels.as_ref().is_some_and(|labels| labels.iter().any(|label| label.parent_pin.is_some()));
        // Drawings, buses, bus entries and wire locks have their own formats so older builds
        // refuse them by version, not by an unknown field. Format 18 requires a drawing, formats
        // 19 and 20 require one beside a bus record or a locked wire, every other format refuses
        // drawings, and no list is written empty. Checked before the pin rule so a sheet
        // labelled with an older format reports the missing format.
        if (!justified && drawing_format != sheet.graphics.as_ref().is_some_and(|graphics| !graphics.is_empty()))
            || sheet.graphics.as_ref().is_some_and(Vec::is_empty)
        {
            return Err(format!(
                "{}: drawings require sheet format 18 (or 19 with a bus or bus entry, or 20 with a locked wire); format 18 requires at least one drawing, as do formats 19 and 20",
                reference.file
            ));
        }
        let has_buses = sheet.buses.as_ref().is_some_and(|buses| !buses.is_empty());
        let has_entries = sheet.bus_entries.as_ref().is_some_and(|entries| !entries.is_empty());
        if (bus_required && !(has_buses || has_entries))
            || (!bus_allowed && (has_buses || has_entries))
            || sheet.buses.as_ref().is_some_and(Vec::is_empty)
            || sheet.bus_entries.as_ref().is_some_and(Vec::is_empty)
        {
            return Err(format!(
                "{}: buses and bus entries require sheet format 15 (or 17 with a locked wire, 19 with a drawing, or 20 with a drawing and a locked wire); format 15 requires a bus or bus entry, as do formats 17 and 19",
                reference.file
            ));
        }
        // Notes are an optional record of the current formats; the writer omits an empty one.
        if sheet.texts.as_ref().is_some_and(|texts| !current || texts.is_empty()) {
            return Err(format!("{}: text notes require sheet format 10 or a later sheet format and at least one note", reference.file));
        }
        // Line breaks have their own formats so older builds refuse them by version: format 14,
        // format 16 beside a locked wire, or formats 15, 17, 18, 19 and 20 beside drawings or bus
        // records. Formats 14 and 16 require one; format 12 refuses one.
        let has_line_break = sheet.texts.as_deref().is_some_and(has_multiline_note);
        if (has_line_break && !multiline_allowed) || (multiline && !has_line_break) {
            return Err(format!(
                "{}: multi-line text notes require sheet format 14 (or 16 with a locked wire, 18, 19 or 20 with a drawing, or 15 or 17 with a bus or bus entry), and formats 14 and 16 require one",
                reference.file
            ));
        }
        if !locks && !drawing_format && !bus_allowed && !multiline && explicit_pins != has_pin_positions {
            return Err(format!(
                "{}: explicit parent pin positions require sheet format 11 or later, and format 11 requires a position",
                reference.file
            ));
        }
        // Wire locks have their own formats so older builds refuse them by version, not by an
        // unknown field: format 12, format 16 beside a multi-line note, format 17 beside bus
        // records or format 20 beside a drawing. Each requires at least one lock; formats 14, 15,
        // 18 and 19 refuse one.
        if !justified && locks != sheet.wires.iter().any(|wire| wire.locked) {
            return Err(format!(
                "{}: wire locks require sheet format 12 (or 16 with a multi-line note, 17 with a bus or bus entry, or 20 with a drawing), and formats 12, 16, 17 and 20 require a locked wire",
                reference.file
            ));
        }
        match (sheet.format.as_str(), sheet.labels.is_some(), sheet.subsheets.is_some(), sheet.net_labels.is_some()) {
            (SHEET_FORMAT, false, false, false)
            | (HIERARCHY_FORMAT, true, true, false)
            | (NAMED_FORMAT, true, true, true)
            | (FIELDS_SHEET_FORMAT, true, true, true)
            | (TEXT_LAYOUT_FORMAT, true, true, true)
            | (MIRROR_SHEET_FORMAT, true, true, true)
            | (GENERATED_SHEET_FORMAT, true, true, true)
            | (WIRE_END_SHEET_FORMAT, true, true, true)
            | (
                PAGE_SHEET_FORMAT
                | CURRENT_SHEET_FORMAT
                | SHEET_PIN_FORMAT
                | LOCKED_WIRE_SHEET_FORMAT
                | DRAWING_SHEET_FORMAT
                | MULTILINE_SHEET_FORMAT
                | BUS_SHEET_FORMAT
                | LOCKED_MULTILINE_SHEET_FORMAT
                | LOCKED_BUS_SHEET_FORMAT
                | DRAWING_BUS_SHEET_FORMAT
                | DRAWING_LOCK_SHEET_FORMAT
                | JUSTIFIED_SHEET_FORMAT,
                true,
                true,
                true,
            ) => {}
            _ => return Err(format!("{}: incompatible sheet format and hierarchy fields", reference.file)),
        }
        if !current
            && !matches!(
                sheet.format.as_str(),
                FIELDS_SHEET_FORMAT | TEXT_LAYOUT_FORMAT | MIRROR_SHEET_FORMAT | GENERATED_SHEET_FORMAT | WIRE_END_SHEET_FORMAT | PAGE_SHEET_FORMAT
            )
            && sheet.symbols.iter().any(|s| s.field_layout.is_some())
        {
            return Err(format!("{}: field appearance requires sheet format 4", reference.file));
        }
        if !current
            && !matches!(sheet.format.as_str(), MIRROR_SHEET_FORMAT | GENERATED_SHEET_FORMAT | WIRE_END_SHEET_FORMAT | PAGE_SHEET_FORMAT)
            && sheet.symbols.iter().any(|s| s.mirrored.is_some())
        {
            return Err(format!("{}: mirrored placements require sheet format 6", reference.file));
        }
        if !current
            && !matches!(
                sheet.format.as_str(),
                TEXT_LAYOUT_FORMAT | MIRROR_SHEET_FORMAT | GENERATED_SHEET_FORMAT | WIRE_END_SHEET_FORMAT | PAGE_SHEET_FORMAT
            )
            && sheet.net_labels.as_ref().is_some_and(|labels| labels.iter().any(|l| l.text.is_some()))
        {
            return Err(format!("{}: net-name appearance requires sheet format 5", reference.file));
        }
        if sheet.format == GENERATED_SHEET_FORMAT && sheet.generated_legs.as_ref().is_none_or(|records| records.is_empty()) {
            return Err(format!("{}: sheet format 7 requires generated contact legs", reference.file));
        }
        if !current
            && !matches!(sheet.format.as_str(), GENERATED_SHEET_FORMAT | WIRE_END_SHEET_FORMAT | PAGE_SHEET_FORMAT)
            && sheet.generated_legs.is_some()
        {
            return Err(format!("{}: generated contact legs require sheet format 7", reference.file));
        }
        if let Some(records) = &sheet.generated_legs {
            if records.is_empty() {
                return Err(format!("{}: generated contact legs must be nonempty when present", reference.file));
            }
            let mut generated_wires = BTreeSet::new();
            for record in records {
                if !(1..=MAX_OBJECT_ID).contains(&record.wire) || !generated_wires.insert(record.wire) {
                    return Err(format!("{}: invalid or duplicate generated contact-leg wire", reference.file));
                }
                if record
                    .bends
                    .as_ref()
                    .is_none_or(|bends| bends.len() > crate::wire::MAX_BENDS || bends.iter().any(|point| !crate::wire::valid_point(point)))
                {
                    return Err(format!("{}: invalid generated contact-leg bends", reference.file));
                }
            }
        }
        if sheet.format == WIRE_END_SHEET_FORMAT || ((current || sheet.format == PAGE_SHEET_FORMAT) && sheet.no_connect_ends.is_some()) {
            let records = sheet.no_connect_ends.as_ref().ok_or("Sheet format 8 requires no-connect wire ends.")?;
            let unique: BTreeSet<_> = records.iter().copied().collect();
            let junctions: BTreeSet<_> = sheet.junctions.iter().map(|junction| junction.id).collect();
            if records.is_empty()
                || records.len() > crate::no_connect::MAX_MARKERS
                || unique.len() != records.len()
                || records.iter().any(|id| !(1..=MAX_OBJECT_ID).contains(id) || !junctions.contains(id))
            {
                return Err("Invalid or duplicate no-connect wire-end record.".into());
            }
        } else if sheet.no_connect_ends.is_some() {
            return Err("No-connect wire ends require sheet format 8.".into());
        }
        if !current && (sheet.format == PAGE_SHEET_FORMAT) != sheet.page.is_some() {
            return Err(format!("{}: sheet format 9 and only sheet format 9 requires paper", reference.file));
        }
        let mut metadata = crate::sheets::SchematicSheet::empty(reference.id, reference.name.clone());
        metadata.page =
            sheet.page.clone().map(crate::sheets::page::Page::try_from).transpose().map_err(|error| format!("{}: {error}", reference.file))?;
        if let Some(parameters) = sheet.parameters.take() {
            if metadata.page.is_none() || parameters.is_empty() {
                return Err(format!("{}: sheet parameters require paper and a nonempty object", reference.file));
            }
            crate::parameters::check(&parameters, crate::parameters::Scope::Sheet).map_err(|error| format!("{}: {error}", reference.file))?;
            metadata.parameters = Arc::new(parameters);
        }
        let mut named = sheet.net_labels.take().unwrap_or_default();
        named.sort_by_key(|label| label.id);
        metadata.net_labels = Arc::new(named);
        for label in metadata.net_labels.iter() {
            validate_id(&mut hierarchy_ids, label.id)?;
            anchors.insert(WireEndpoint::NetLabel(label.id));
        }
        metadata.labels = Arc::new(sheet.labels.take().unwrap_or_default());
        metadata.subsheets = Arc::new(sheet.subsheets.take().unwrap_or_default());
        for label in metadata.labels.iter() {
            validate_id(&mut hierarchy_ids, label.id)?;
            anchors.insert(WireEndpoint::Label(label.id));
        }
        for block in metadata.subsheets.iter() {
            validate_id(&mut hierarchy_ids, block.id)?;
        }
        let mut texts = sheet.texts.take().unwrap_or_default();
        texts.sort_by_key(|text| text.id);
        for text in &texts {
            validate_id(&mut hierarchy_ids, text.id)?;
        }
        metadata.texts = Arc::new(texts);
        let mut graphics = sheet.graphics.take().unwrap_or_default();
        graphics.sort_by_key(|graphic| graphic.id);
        for graphic in &graphics {
            validate_id(&mut hierarchy_ids, graphic.id)?;
        }
        metadata.graphics = Arc::new(graphics);
        let mut buses = sheet.buses.take().unwrap_or_default();
        buses.sort_by_key(|bus| bus.id);
        let mut entries = sheet.bus_entries.take().unwrap_or_default();
        entries.sort_by_key(|entry| entry.id);
        for id in buses.iter().map(|bus| bus.id).chain(entries.iter().map(|entry| entry.id)) {
            validate_id(&mut hierarchy_ids, id)?;
        }
        metadata.buses = Arc::new(buses);
        metadata.bus_entries = Arc::new(entries);
        hierarchy_sheets.push(metadata);
        parsed_sheets.push(sheet);
    }
    let metadata = Project {
        name: project.name.clone(),
        id: project.id,
        numeric_id_high_water: None,
        sheets: Arc::new(hierarchy_sheets.clone()),
        sheet_index: 0,
        components: Arc::default(),
        pin_functions: Arc::default(),
        units: Arc::default(),
        net_label_clearance_nm: None,
        page_reference_settings: None,
        decoupling: Arc::default(),
        rating_rules: Arc::default(),
        erc_waivers: Arc::default(),
        page_references: Arc::default(),
        schematic_packages: Arc::default(),
        board: Arc::default(),
        named_graph: Arc::default(),
        asset_payloads: Arc::default(),
        linked_steps: Arc::default(),
        model_storage: Arc::default(),
        rejected_model_assets: Arc::default(),
        board_graphics: Arc::default(),
        board_fill: Arc::default(),
        via_contacts: Arc::default(),
        upgraded_from: None,
        layout: None,
        circuit_use: None,
        net_registry: Arc::default(),
        net_records_proof: Default::default(),
        net_classes: Arc::default(),
        design_rules: Arc::default(),
        schematic_directives: Arc::default(),
        parameters: Arc::default(),
        assembly_profiles: Arc::default(),
        local_library: Arc::default(),
        lifecycle: Arc::default(),
        output_recipes: Arc::default(),
        simulation_setups: Arc::default(),
        review_comments: Arc::default(),
        owns_comments: false,
        assembly_variants: Arc::default(),
        part_groups: Arc::default(),
        part_group_memberships: Arc::default(),
        prefer_compact_part_groups: compact_part_groups,
    };
    metadata.validate_hierarchy()?;
    metadata.validate_net_labels()?;
    metadata.validate_texts()?;
    metadata.validate_graphics()?;
    metadata.validate_buses()?;
    for sheet in metadata.sheets() {
        let projection = metadata.for_sheet(sheet.target).ok_or("missing sheet")?;
        anchors.extend(projection.hierarchy_endpoints().map(|(end, _)| end));
    }
    let mut combined = Sheet { id: project.sheets[0].id, symbols: Vec::new(), junctions: Some(Vec::new()), wires: Vec::new() };
    for (reference, mut sheet) in project.sheets.iter().zip(parsed_sheets) {
        let sheet_path = format!("sheets/{}.json", reference.id);
        if reference.id.is_nil()
            || !sheet_ids.insert(reference.id)
            || reference.file != sheet_path
            || reference.name.is_empty()
            || reference.name.trim() != reference.name
            || reference.name.chars().count() > MAX_NAME
            || reference.name.chars().any(char::is_control)
            || !sheet_names.insert(reference.name.to_lowercase())
        {
            return Err(format!("{ENTRY_POINT}: invalid or duplicate sheet identity, name or file"));
        }
        if sheet.id != reference.id {
            return Err(format!("{sheet_path}: sheet identity does not match {ENTRY_POINT}"));
        }
        let symbols: BTreeSet<_> = sheet.symbols.iter().map(|s| s.id).collect();
        let junctions: BTreeSet<_> = sheet.junctions.iter().map(|j| j.id).collect();
        let wires: BTreeSet<_> = sheet.wires.iter().map(|w| w.id).collect();
        let own = metadata.for_sheet(crate::SheetTarget { project: project.id, sheet: reference.id }).ok_or("missing sheet")?;
        let interface: BTreeSet<_> = own.hierarchy_endpoints().map(|(end, _)| end).collect();
        // Validate ownership before global identity/geometry validation. A wire must never
        // resolve a terminal or junction belonging to another sheet.
        for wire in &sheet.wires {
            for endpoint in [&wire.from, &wire.to] {
                let local = match endpoint {
                    Endpoint::Pin { symbol, .. } => symbols.contains(symbol),
                    Endpoint::Junction { junction } => junctions.contains(junction),
                    Endpoint::NetLabel { net_label } => interface.contains(&WireEndpoint::NetLabel(*net_label)),
                    Endpoint::Label { label } => interface.contains(&WireEndpoint::Label(*label)),
                    Endpoint::SheetPin { sheet_pin } => interface.contains(&WireEndpoint::SheetPin(*sheet_pin)),
                };
                if !local {
                    return Err(format!("{sheet_path}: wire endpoint belongs to a missing or different sheet"));
                }
            }
        }
        used.insert(sheet_path);
        let generated = sheet.generated_legs.take().unwrap_or_default();
        layouts.push((reference, symbols, junctions, wires, generated, sheet.no_connect_ends.take().unwrap_or_default()));
        combined.symbols.extend(sheet.symbols);
        combined.junctions.get_or_insert_with(Vec::new).extend(sheet.junctions);
        combined.wires.extend(sheet.wires);
    }
    // Older typed board addresses could equal a sheet UUID. Folder migration preserves that
    // exact compatibility identity and ordinary legacy name rather than inventing a new ID.
    if foldered
        && registrations.as_ref().is_some_and(|records| {
            records.len() == 1
                && records[0].id_collides(&metadata)
                && records[0].name == "Board"
                && metadata.board_target().is_some_and(|target| target.board == records[0].id)
        })
    {
        registrations = None;
    }
    let ownership = crate::board::identity::Ownership::decode(registrations.clone(), &metadata)?;
    let has_board = !matches!(ownership, crate::board::identity::Ownership::Explicit(None));
    let board: BoardDocument = if has_board {
        let path = board_path.as_deref().ok_or("missing registered board document path")?;
        used.insert(path.to_owned());
        parse_versioned(documents, path)?
    } else {
        BoardDocument {
            format: BOARD_FORMAT.into(),
            reference_intent: None,
            pad_override_format: None,
            relations: None,
            dimension_follow: None,
            removal_limit: None,
            local_nets: None,
            via_protection: None,
            zones: None,
            pour_keepouts: None,
            rules: None,
            placement_origin: None,
            assembly_profiles: None,
            setup: None,
            silkscreen: None,
            assignments: None,
            outline: None,
            graphics: None,
            tracks: None,
            vias: None,
            arcs: None,
            test_points: None,
            matching_groups: None,
            waivers: None,
            teardrops: None,
            baseline: None,
            footprints: vec![],
        }
    };

    // All versions share record and geometry validators. Format 85 requires a drawing arc.
    // Format 86 accepts every format 85 record (drawing arcs, zone minimum widths, multi-layer
    // zones, solder mask entries, matching groups, driving relations, island area limits,
    // reference intent and exact reviews, each optional) and requires via stitch groups. Format
    // 87 accepts every format 86 record, stitch groups included, each optional, and requires a
    // slanted relation witness, checked once the relations are decoded below. Format 88 accepts
    // every format 87 record, each optional, and requires a solder mask rule. Format 89
    // accepts every format 88 record, each optional, and requires a matching-group path member.
    // Format 90 accepts every format 89 record, each optional, and requires Keep layout.
    // Format 91 accepts every format 90 record, each optional, and requires a drawing that is a code.
    // Format 92 accepts every format 91 record, each optional, and requires a parallel run limit.
    // Format 93 accepts every format 92 record, each optional, and requires a matching-group pair
    // member or pair skew limit. Format 94 adds required non-default text readability to the
    // optional format 93 vocabulary. Format 95 accepts every format 94 record, each optional, and
    // requires a hatched zone. Format 97 accepts every format 95 record and reference-only
    // relations, each optional, and requires a waiver.
    // Format 98 also permits waivers and requires a drill limit or drill waiver.
    // Format 99 accepts every format 98 record, each optional, and requires a via span.
    // Format 100 accepts every format 99 record, each optional, and requires a jumper waiver.
    // Format 101 accepts every format 100 record, each optional, and requires an outline tie.
    // Format 102 accepts every format 101 record, each optional, and requires a non-default
    // removal limit, which every other format refuses.
    let curved_drawings = board.format == CURVED_DRAWING_BOARD_FORMAT;
    let stitch_group_format = board.format == STITCH_GROUP_BOARD_FORMAT;
    let slanted_format = board.format == SLANTED_RELATION_BOARD_FORMAT;
    let mask_rule_format = board.format == MASK_RULE_BOARD_FORMAT;
    let path_member_format = board.format == PATH_MEMBER_BOARD_FORMAT;
    let follow_format = board.format == DIMENSION_FOLLOW_BOARD_FORMAT;
    let code_format = board.format == CODE_DRAWING_BOARD_FORMAT;
    let parallel_run_format = board.format == PARALLEL_RUN_BOARD_FORMAT;
    let pair_member_format = board.format == PAIR_MEMBER_BOARD_FORMAT;
    let hole_limit_format = board.format == HOLE_LIMIT_BOARD_FORMAT;
    let has_hole_limits = board.rules.as_ref().is_some_and(|rules| rules.values.has_hole_limits());
    let has_hole_waiver = board.waivers.as_deref().is_some_and(has_hole_limit_waiver);
    let limit_format = board.format == REMOVAL_LIMIT_BOARD_FORMAT;
    if limit_format != board.removal_limit.is_some() || board.removal_limit == Some(crate::board::update::DEFAULT_REMOVAL_LIMIT) {
        return Err(format!("board.json: a non-default removal_limit and {REMOVAL_LIMIT_BOARD_FORMAT} require each other"));
    }
    let tied_plane_format = board.format == TIED_PLANE_BOARD_FORMAT;
    let supports_outline_tie = tied_plane_format || limit_format;
    let jumper_format = board.format == JUMPER_WAIVER_BOARD_FORMAT;
    if !supports_outline_tie && jumper_format != board.waivers.as_deref().is_some_and(has_jumper_waiver) {
        return Err(format!(
            "board.json: jumper waivers require board format {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}, and {JUMPER_WAIVER_BOARD_FORMAT} requires one."
        ));
    }
    let span_format = board.format == VIA_SPAN_BOARD_FORMAT;
    let uses_hole_limits = has_hole_limits || has_hole_waiver;
    if !supports_outline_tie && !jumper_format && !span_format && hole_limit_format != uses_hole_limits {
        return Err(format!(
            "board.json: drill and slot limits require {HOLE_LIMIT_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}, and {HOLE_LIMIT_BOARD_FORMAT} requires a limit or its waiver."
        ));
    }
    let has_spans = board.vias.as_ref().is_some_and(|vias| vias.iter().any(|via| via.span.is_some()));
    if !supports_outline_tie && !jumper_format && span_format != has_spans {
        return Err(format!(
            "board.json: blind and buried vias require board format {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}, and {VIA_SPAN_BOARD_FORMAT} requires one."
        ));
    }
    let readable_text_format = board.format == READABLE_TEXT_BOARD_FORMAT;
    let hatch_format = board.format == HATCHED_ZONE_BOARD_FORMAT;
    let waiver_format = board.format == WAIVER_BOARD_FORMAT;
    let allows_waivers = waiver_format || hole_limit_format || span_format || jumper_format || supports_outline_tie;
    if board.waivers.as_ref().map_or(waiver_format, |waivers| !allows_waivers || waivers.is_empty()) {
        return Err(format!(
            "board.json: waivers require board format {WAIVER_BOARD_FORMAT}, {HOLE_LIMIT_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}, and {WAIVER_BOARD_FORMAT} requires one."
        ));
    }
    let hatch_vocabulary = hatch_format || allows_waivers;
    let readable_text_vocabulary = readable_text_format || hatch_vocabulary;
    let silkscreen = board
        .silkscreen
        .as_ref()
        .map(|raw| {
            let text_readability = match raw.text_readability {
                Some(mode) => {
                    if !readable_text_vocabulary {
                        return Err(format!(
                            "board.json: silkscreen text_readability requires board format {READABLE_TEXT_BOARD_FORMAT}, {HATCHED_ZONE_BOARD_FORMAT}, {WAIVER_BOARD_FORMAT}, {HOLE_LIMIT_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT} and must be omitted when off"
                        ));
                    }
                    if mode.is_default() {
                        return Err("board.json: silkscreen text_readability must be omitted when off".into());
                    }
                    mode
                }
                None => crate::board::silkscreen::TextReadability::Off,
            };
            crate::board::silkscreen::Settings::new(raw.text_height_nm, raw.stroke_width_nm, raw.pad_clearance_nm, text_readability)
                .map_err(|error| format!("board.json: {error}"))
        })
        .transpose()?;
    if readable_text_format && silkscreen.is_none_or(|settings| settings.text_readability.is_default()) {
        return Err(format!("board.json: board format {READABLE_TEXT_BOARD_FORMAT} requires a non-default silkscreen text_readability"));
    }
    let parallel_run_vocabulary = parallel_run_format || pair_member_format || readable_text_vocabulary;
    let path_member_vocabulary = path_member_format || follow_format || code_format || parallel_run_vocabulary;
    let curved_vocabulary = curved_drawings || stitch_group_format || slanted_format || mask_rule_format || path_member_vocabulary;
    let has_code = board.graphics.as_ref().is_some_and(|data| data.items.iter().any(|item| item.code.is_some()));
    if (code_format && !has_code) || (has_code && !code_format && !parallel_run_vocabulary) {
        return Err(format!(
            "board.json: code drawings require board format {CODE_DRAWING_BOARD_FORMAT}, {PARALLEL_RUN_BOARD_FORMAT}, {PAIR_MEMBER_BOARD_FORMAT}, {READABLE_TEXT_BOARD_FORMAT}, {HATCHED_ZONE_BOARD_FORMAT}, {WAIVER_BOARD_FORMAT}, {HOLE_LIMIT_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}, and {CODE_DRAWING_BOARD_FORMAT} requires one."
        ));
    }
    let reference_format = board.format == REFERENCE_INTENT_BOARD_FORMAT || board.format == EXACT_REFERENCE_REVIEW_BOARD_FORMAT;
    let has_drawing_arcs = board.graphics.as_ref().is_some_and(|data| data.items.iter().any(|item| !item.arcs.is_empty()));
    if (curved_drawings && !has_drawing_arcs) || (has_drawing_arcs && !curved_vocabulary) {
        return Err(format!(
            "board.json: curved drawings require {CURVED_DRAWING_BOARD_FORMAT}, {STITCH_GROUP_BOARD_FORMAT}, {SLANTED_RELATION_BOARD_FORMAT}, {MASK_RULE_BOARD_FORMAT}, {PATH_MEMBER_BOARD_FORMAT}, {DIMENSION_FOLLOW_BOARD_FORMAT}, {CODE_DRAWING_BOARD_FORMAT}, {PARALLEL_RUN_BOARD_FORMAT}, {PAIR_MEMBER_BOARD_FORMAT}, {READABLE_TEXT_BOARD_FORMAT}, {HATCHED_ZONE_BOARD_FORMAT}, {WAIVER_BOARD_FORMAT}, {HOLE_LIMIT_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}, and {CURVED_DRAWING_BOARD_FORMAT} requires at least one drawing arc"
        ));
    }
    let has_stitch_groups = board.vias.as_ref().is_some_and(|vias| vias.iter().any(|via| via.stitch_group.is_some()));
    if (stitch_group_format && !has_stitch_groups)
        || (has_stitch_groups && !stitch_group_format && !slanted_format && !mask_rule_format && !path_member_vocabulary)
    {
        return Err(format!(
            "board.json: via stitch groups require board format {REMOVAL_LIMIT_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {HOLE_LIMIT_BOARD_FORMAT}, {WAIVER_BOARD_FORMAT}, {HATCHED_ZONE_BOARD_FORMAT}, {READABLE_TEXT_BOARD_FORMAT}, {PAIR_MEMBER_BOARD_FORMAT}, {PARALLEL_RUN_BOARD_FORMAT}, {CODE_DRAWING_BOARD_FORMAT}, {DIMENSION_FOLLOW_BOARD_FORMAT}, {PATH_MEMBER_BOARD_FORMAT}, {MASK_RULE_BOARD_FORMAT}, {SLANTED_RELATION_BOARD_FORMAT} or {STITCH_GROUP_BOARD_FORMAT}, which requires a via stitch group."
        ));
    }
    let has_parallel_runs = board.rules.as_ref().is_some_and(|rules| !rules.parallel_runs.is_empty());
    if (parallel_run_format && !has_parallel_runs) || (has_parallel_runs && !parallel_run_vocabulary) {
        return Err(format!(
            "board.json: parallel run limits require board format {PARALLEL_RUN_BOARD_FORMAT}, {PAIR_MEMBER_BOARD_FORMAT}, {READABLE_TEXT_BOARD_FORMAT}, {HATCHED_ZONE_BOARD_FORMAT}, {WAIVER_BOARD_FORMAT}, {HOLE_LIMIT_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}, and {PARALLEL_RUN_BOARD_FORMAT} requires one."
        ));
    }
    let has_mask_rule = board.rules.as_ref().is_some_and(crate::board::rules::Settings::has_mask_rule);
    if (mask_rule_format && !has_mask_rule) || (has_mask_rule && !mask_rule_format && !path_member_vocabulary) {
        return Err(format!(
            "board.json: solder mask rules require board format {MASK_RULE_BOARD_FORMAT}, {PATH_MEMBER_BOARD_FORMAT}, {DIMENSION_FOLLOW_BOARD_FORMAT}, {CODE_DRAWING_BOARD_FORMAT}, {PARALLEL_RUN_BOARD_FORMAT}, {PAIR_MEMBER_BOARD_FORMAT}, {READABLE_TEXT_BOARD_FORMAT}, {HATCHED_ZONE_BOARD_FORMAT}, {WAIVER_BOARD_FORMAT}, {HOLE_LIMIT_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}, and {MASK_RULE_BOARD_FORMAT} requires one."
        ));
    }
    let has_path_members = board.matching_groups.as_deref().is_some_and(crate::board::matching_groups::has_path_members);
    if has_path_members && !path_member_vocabulary {
        return Err(format!(
            "board.json: matching-group path members require board format {PATH_MEMBER_BOARD_FORMAT}, {DIMENSION_FOLLOW_BOARD_FORMAT}, {CODE_DRAWING_BOARD_FORMAT}, {PARALLEL_RUN_BOARD_FORMAT}, {PAIR_MEMBER_BOARD_FORMAT}, {READABLE_TEXT_BOARD_FORMAT}, {HATCHED_ZONE_BOARD_FORMAT}, {WAIVER_BOARD_FORMAT}, {HOLE_LIMIT_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}."
        ));
    }
    if path_member_format && !has_path_members {
        return Err(format!("board.json: that format requires one matching-group path member in {PATH_MEMBER_BOARD_FORMAT}."));
    }
    let keeps_layout = board.dimension_follow == Some(crate::board::relations::Follow::KeepLayout);
    if (follow_format && !keeps_layout)
        || (keeps_layout && !follow_format && !code_format && !parallel_run_vocabulary)
        || board.dimension_follow == Some(crate::board::relations::Follow::LeastMovement)
    {
        return Err(format!(
            "board.json: dimension_follow is saved only as keep_layout and requires board format {DIMENSION_FOLLOW_BOARD_FORMAT}, {CODE_DRAWING_BOARD_FORMAT}, {PARALLEL_RUN_BOARD_FORMAT}, {PAIR_MEMBER_BOARD_FORMAT}, {READABLE_TEXT_BOARD_FORMAT}, {HATCHED_ZONE_BOARD_FORMAT}, {WAIVER_BOARD_FORMAT}, {HOLE_LIMIT_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}, and {DIMENSION_FOLLOW_BOARD_FORMAT} requires it."
        ));
    }
    let has_pair_matching = board.matching_groups.as_deref().is_some_and(crate::board::matching_groups::has_pair_matching);
    if pair_member_format && !has_pair_matching {
        return Err(format!("board.json: missing pair member or pair skew limit in {PAIR_MEMBER_BOARD_FORMAT}; that format requires one."));
    }
    if has_pair_matching && !pair_member_format && !readable_text_vocabulary {
        return Err(format!(
            "board.json: matching-group pair members and pair skew limits require board format {PAIR_MEMBER_BOARD_FORMAT}, {READABLE_TEXT_BOARD_FORMAT}, {HATCHED_ZONE_BOARD_FORMAT}, {WAIVER_BOARD_FORMAT}, {HOLE_LIMIT_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}."
        ));
    }
    if board.setup.is_none() && has_stitch_groups {
        return Err("board.json: via stitch groups require a board setup.".into());
    }
    // Format 72 adds only solder mask entries, checked once the setup is decoded below; it
    // accepts every format 71 record, including matching groups, without requiring one. Format
    // 75 is the format 79 vocabulary plus zone minimum widths and needs groups, a solder mask
    // entry or a multi-layer zone. Format 79 accepts the format 72 records plus multi-layer zones;
    // it requires matching groups or a mask entry, checked with the masks below. Format 80 accepts
    // every format 75 and 79 record (zone minimum widths, multi-layer zones, matching groups and
    // solder mask entries each optional) and requires a driving relation, checked once the
    // relations are decoded below. Format 73 accepts the format 72 records and requires a zone's
    // unconnected-island area limit; format 81 accepts the format 79 records and requires both a
    // multi-layer zone and that limit. Format 82 accepts every format 80 record with driving
    // relations optional, and requires an island area limit together with a zone minimum width
    // or a driving relation. Formats 85 to 95 and 97–102 accept every format 75, 80 and 82 record
    // without requiring any of them. Format 70 and older refuse matching groups.
    let relations_format = board.format == RELATIONS_BOARD_FORMAT;
    let driving_format = board.format == DRIVING_RELATION_BOARD_FORMAT;
    let combined_island_area_format = board.format == COMBINED_ISLAND_AREA_BOARD_FORMAT;
    let supports_driving = driving_format || combined_island_area_format || reference_format || curved_vocabulary;
    let supports_relations = relations_format || supports_driving;
    let island_area_format =
        combined_island_area_format || matches!(board.format.as_str(), UNCONNECTED_ISLAND_AREA_BOARD_FORMAT | MULTI_LAYER_ISLAND_AREA_BOARD_FORMAT);
    let min_width_format = board.format == MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT;
    let matching_multi_layer_format = board.format == MATCHING_MULTI_LAYER_BOARD_FORMAT;
    let both_format = min_width_format || matching_multi_layer_format;
    let has_matching_groups = board.matching_groups.is_some();
    let solder_mask_format = board.format == SOLDER_MASK_BOARD_FORMAT;
    let matching_group_format = board.format == MATCHING_GROUP_BOARD_FORMAT;
    // Format 71 exists for matching groups and requires them; the solder-mask format 72, the
    // reference formats 83 and 84 and formats 85 to 102 carry the group vocabulary with the
    // groups optional.
    if (matching_group_format && board.matching_groups.is_none())
        || (!matching_group_format
            && !solder_mask_format
            && !both_format
            && !supports_relations
            && !island_area_format
            && board.matching_groups.is_some())
    {
        return Err(
            "board.json: matching_groups require board format 71, 72, 73, 75, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101 or 102, and format 71 requires matching_groups"
                .into(),
        );
    }
    // Formats 83 and 84 require reference intent. Formats 85 to 95 and 97–102 carry those records
    // optionally, with the exact lineage itself identifying the stronger review.
    if (reference_format && board.reference_intent.is_none())
        || (!reference_format && !curved_vocabulary && board.reference_intent.is_some())
        || board.reference_intent.as_ref().is_some_and(|intent| intent.is_empty())
    {
        return Err(
            "board.json: reference_intent requires board format 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 97, 98, 99, 100, 101 or 102 and must be nonempty; formats 83 and 84 require it"
                .into(),
        );
    }
    if let Some(marker) = board.pad_override_format {
        if !reference_format && !curved_vocabulary && !relations_format {
            return Err("board.json: pad_override_format is a board format 83–102 record".into());
        }
        if !marker {
            return Err("board.json: pad_override_format must be true when present".into());
        }
    }
    let has_exact_lineage = board.reference_intent.as_ref().is_some_and(|intent| intent.has_exact_lineage());
    if !curved_vocabulary && (board.format == EXACT_REFERENCE_REVIEW_BOARD_FORMAT) != has_exact_lineage {
        return Err(
            "board.json: exact reference review requires board format 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 97, 98, 99, 100, 101 or 102; format 84 requires at least one exact review"
                .into(),
        );
    }
    // Formats 69 and 75 require a zone minimum width; formats 80 and 82 to 102 also
    // accept one, and every other format refuses one.
    let zone_min_width_format = board.format == ZONE_MIN_WIDTH_BOARD_FORMAT || min_width_format;
    let supports_zone_min_width = zone_min_width_format || supports_relations;
    // Formats 70, 79 and 81 require a zone on several copper layers; formats 75, 80 and 82 to
    // 102 also accept one.
    let multi_layer_zone_format =
        matching_multi_layer_format || matches!(board.format.as_str(), MULTI_LAYER_ZONE_BOARD_FORMAT | MULTI_LAYER_ISLAND_AREA_BOARD_FORMAT);
    let supports_multi_layer_zones = multi_layer_zone_format || min_width_format || supports_relations;
    // Formats 73, 81 and 82 require a zone's unconnected-island area limit; formats 83 to 102
    // also accept one, and every other format refuses one.
    let supports_island_area = island_area_format || curved_vocabulary || reference_format || relations_format;
    let via_protection_format = board.format == VIA_PROTECTION_BOARD_FORMAT;
    let supports_via_protection = supports_zone_min_width
        || supports_multi_layer_zones
        || supports_island_area
        || solder_mask_format
        || matching_group_format
        || via_protection_format;
    let has_via_protection =
        board.via_protection.is_some() || board.vias.as_ref().is_some_and(|vias| vias.iter().any(|via| via.protection.is_some()));
    if (via_protection_format && !has_via_protection) || (!supports_via_protection && has_via_protection) {
        return Err("board.json: via protection requires board format 68 or later, and format 68 requires a via protection or board default".into());
    }
    let supports_windowed_paste = supports_via_protection || board.format == WINDOWED_PASTE_BOARD_FORMAT;
    let has_windowed_paste =
        board.footprints.iter().any(|footprint| footprint.pad_overrides.values().any(crate::board::definition::RectPad::has_paste_openings));
    if (!supports_windowed_paste && has_windowed_paste) || (board.format == WINDOWED_PASTE_BOARD_FORMAT && !has_windowed_paste) {
        return Err("board.json: separate paste openings in a pad override require board format 67 or later, and format 67 requires one".into());
    }
    let supports_local_nets = supports_windowed_paste || board.format == LOCAL_NETS_BOARD_FORMAT;
    let has_local_nets = board.local_nets.as_ref().is_some_and(|rows| !rows.is_empty());
    if (board.format == LOCAL_NETS_BOARD_FORMAT && !has_local_nets)
        || (!supports_local_nets && has_local_nets)
        || board.local_nets.as_ref().is_some_and(Vec::is_empty)
    {
        return Err("board.json: a local net table requires board format 66 or later, and format 66 requires a nonempty local net table".into());
    }
    let supports_text = supports_local_nets || board.format == BOARD_TEXT_FORMAT;
    let has_text = board.graphics.as_ref().is_some_and(|graphics| graphics.items.iter().any(|drawing| drawing.text.is_some()));
    if (!supports_text && has_text) || (board.format == BOARD_TEXT_FORMAT && !has_text) {
        return Err("board.json: text requires board format 65 or later, and format 65 requires a text drawing".into());
    }
    let supports_pour_keepouts = supports_text || board.format == POUR_KEEPOUT_BOARD_FORMAT;
    if (!supports_pour_keepouts && board.pour_keepouts.is_some())
        || (board.format == POUR_KEEPOUT_BOARD_FORMAT && board.pour_keepouts.is_none())
        || board.pour_keepouts.as_ref().is_some_and(Vec::is_empty)
    {
        return Err("board.json: a nonempty pour_keepouts array requires board format 64 or later, and format 64 requires a pour keepout".into());
    }
    let supports_zone_holes = supports_pour_keepouts || board.format == ZONE_HOLES_BOARD_FORMAT;
    let supports_filled = supports_zone_holes || board.format == FILLED_DRAWING_BOARD_FORMAT;
    let has_filled = board.graphics.as_ref().is_some_and(|graphics| graphics.items.iter().any(|item| item.filled));
    if (has_filled && !supports_filled) || (board.format == FILLED_DRAWING_BOARD_FORMAT && !has_filled) {
        return Err("board.json: filled drawings require format 62 or later, and format 62 requires a filled drawing".into());
    }
    let supports_board_only = supports_filled || board.format == BOARD_ONLY_FORMAT;
    if !supports_board_only && board.footprints.iter().any(|footprint| footprint.board_reference.is_some()) {
        return Err("board.json: board-only footprints require board format 61".into());
    }
    let supports_pad_overrides = supports_board_only || board.format == PAD_OVERRIDE_BOARD_FORMAT;
    if !supports_pad_overrides && board.footprints.iter().any(|footprint| !footprint.pad_overrides.is_empty()) {
        return Err("board.json: pad overrides require board format 60".into());
    }
    let has_island_policy = board.format == CURRENT_BOARD_FORMAT || supports_pad_overrides;
    let supports_test_points = has_island_policy || board.format == MARKED_BOARD_FORMAT;
    let current = supports_test_points || board.format == UNMARKED_BOARD_FORMAT;
    let grouped = board.format == GROUP_BOARD_FORMAT;
    if (!supports_test_points && board.test_points.is_some()) || board.test_points.as_ref().is_some_and(Vec::is_empty) {
        return Err("board.json: test-point marks require format 43, 59–73, 75 or 79–102 and a nonempty array.".into());
    }
    let with_teardrops = board.format == TEARDROP_BOARD_FORMAT;
    if (!current && !grouped && with_teardrops != board.teardrops.is_some()) || board.teardrops.as_ref().is_some_and(Vec::is_empty) {
        return Err("board.json: teardrops require board format 37, 41, 42, 43, 59–73, 75 or 79–102 and a nonempty array".into());
    }
    let arc_and_footprint_lock_format = board.format == ARC_LOCKED_FOOTPRINT_BOARD_FORMAT;
    let curved = board.format == ARC_BOARD_FORMAT || arc_and_footprint_lock_format;
    if (!current && !grouped && curved != board.arcs.is_some()) || board.arcs.as_ref().is_some_and(Vec::is_empty) {
        return Err(
            "board.json: circular copper arcs require format 26, 35, 41, 42, 43, 59–73, 75 or 79–102 and a nonempty array; format 26 requires arcs, as does format 35."
                .into(),
        );
    }
    let footprint_locks = board.format == LOCKED_FOOTPRINT_BOARD_FORMAT || arc_and_footprint_lock_format;
    if !current && !grouped && !with_teardrops && footprint_locks != board.footprints.iter().any(|footprint| footprint.locked) {
        return Err(
            "board.json: active footprint locks require board format 34, 35, 37, 41, 42, 43, 59–73, 75 or 79–102; each of formats 34 and 35 requires an authored footprint lock."
                .into(),
        );
    }
    let extended_board_format = current || grouped || curved || footprint_locks || with_teardrops;
    let reported = board.format == REPORT_BOARD_FORMAT;
    let assigned_vias = board.format == ASSIGNED_VIA_BOARD_FORMAT;
    let has_assigned_vias = board.vias.as_ref().is_some_and(|vias| vias.iter().any(|via| via.net_assignment.is_some()));
    if (assigned_vias && !has_assigned_vias) || (!extended_board_format && !reported && !assigned_vias && has_assigned_vias) {
        return Err(
            "board.json: explicit via assignments require format 24, 25, 26, 34, 35, 41, 42, 43, 59–73, 75 or 79–102; format 24 requires an assignment."
                .into(),
        );
    }
    let profiled = board.format == PROFILE_BOARD_FORMAT;
    let stacked = board.format == STACK_BOARD_FORMAT;
    if (profiled && board.assembly_profiles.is_none())
        || (!extended_board_format && !reported && !assigned_vias && !profiled && !stacked && board.assembly_profiles.is_some())
    {
        return Err(
            "board.json: assembly profile adoptions require format 22, 23, 24, 25, 26, 34, 35, 41, 42, 43, 59–73, 75 or 79–102. Format 22 requires at least one profile."
                .into(),
        );
    }
    if board.assembly_profiles.as_ref().is_some_and(|adoptions| adoptions.is_empty()) {
        return Err("board.json: an empty assembly_profiles array is not allowed".into());
    }
    profile_catalog.validate(board.assembly_profiles.as_deref().unwrap_or_default())?;
    let originated = board.format == ORIGIN_BOARD_FORMAT;
    if (originated && board.placement_origin.is_none())
        || (!extended_board_format && !reported && !assigned_vias && !originated && !profiled && !stacked && board.placement_origin.is_some())
    {
        return Err(
            "board.json: a placement origin requires format 21, 22, 23, 24, 25, 26, 34, 35, 41, 42, 43, 59–73, 75 or 79–102, and format 21 requires a placement origin."
                .into(),
        );
    }
    if let Some(origin) = &board.placement_origin {
        origin.validate()?;
    }
    let zoned = board.format == ZONE_BOARD_FORMAT;
    if (zoned && board.zones.is_none())
        || (!extended_board_format && !reported && !assigned_vias && !zoned && !originated && !profiled && !stacked && board.zones.is_some())
        || board.zones.as_ref().is_some_and(|zones| zones.is_empty())
    {
        return Err(
            "board.json: zones require format 20, 21, 22, 23, 24, 25, 26, 34, 35, 41, 42, 43, 59–73, 75 or 79–102 and a nonempty array; format 20 requires zones."
                .into(),
        );
    }
    let ruled = board.format == RULES_BOARD_FORMAT;
    if (ruled && board.rules.is_none())
        || (!extended_board_format
            && !reported
            && !assigned_vias
            && !ruled
            && !stacked
            && !profiled
            && !originated
            && !zoned
            && board.rules.is_some())
    {
        return Err("board.json: authored rules require format 19 or later, and format 19 requires rules.".into());
    }
    if let Some(rules) = &board.rules {
        rules.validate()?;
    }
    let locked = board.format == LOCKED_COPPER_BOARD_FORMAT;
    let authored_locks = board.tracks.as_ref().is_some_and(|tracks| tracks.iter().any(|track| track.locked))
        || board.vias.as_ref().is_some_and(|vias| vias.iter().any(|via| via.locked));
    if !extended_board_format && !reported && !assigned_vias && !ruled && !stacked && !profiled && !originated && !zoned && locked != authored_locks {
        return Err("board.json: locked copper requires board format 18, which requires an authored lock.".into());
    }
    let locked = locked || ruled || stacked || profiled || originated || zoned || assigned_vias || reported || extended_board_format;
    let multipad = board.format == MULTIPAD_BOARD_FORMAT;
    let extended = board.footprints.iter().any(|footprint| {
        footprint.mapping.as_ref().is_some_and(|mapping| crate::library::parts::mapping::extended(mapping, &footprint.unconnected_pads))
    }) || board.assignments.as_ref().is_some_and(|assignments| {
        assignments.iter().any(|assignment| crate::library::parts::mapping::extended(&assignment.mapping, &assignment.unconnected_pads))
    }) || board
        .baseline
        .as_ref()
        .is_some_and(|baseline| baseline.components.values().any(|component| component.package.as_ref().is_some_and(|package| package.extended())));
    if !locked && multipad != extended {
        return Err("board.json: multi-pad/unconnected-pad mappings require board format 17, which requires such a mapping.".into());
    }
    let stroked = board.format == STROKED_BOARD_FORMAT;
    let physical_graphics = board.graphics.as_ref().is_some_and(|data| data.items.iter().any(|item| item.stroke_nm.is_some()));
    if !locked && !multipad && stroked != physical_graphics {
        return Err("board.json: physical graphic strokes require format 16, which requires at least one".into());
    }
    let sided = board.format == SIDE_BOARD_FORMAT;
    let references = board.format == REFERENCE_BOARD_FORMAT;
    let tracked = current
        || with_teardrops
        || matches!(
            board.format.as_str(),
            TRACK_BOARD_FORMAT
                | VIA_BOARD_FORMAT
                | SIDE_BOARD_FORMAT
                | REFERENCE_BOARD_FORMAT
                | STROKED_BOARD_FORMAT
                | MULTIPAD_BOARD_FORMAT
                | LOCKED_COPPER_BOARD_FORMAT
                | RULES_BOARD_FORMAT
                | ASSIGNED_VIA_BOARD_FORMAT
                | ORIGIN_BOARD_FORMAT
                | PROFILE_BOARD_FORMAT
                | STACK_BOARD_FORMAT
                | REPORT_BOARD_FORMAT
                | ZONE_BOARD_FORMAT
                | ARC_BOARD_FORMAT
                | LOCKED_FOOTPRINT_BOARD_FORMAT
                | ARC_LOCKED_FOOTPRINT_BOARD_FORMAT
                | GROUP_BOARD_FORMAT
        );
    if board.tracks.as_ref().is_some_and(|items| items.is_empty()) || board.vias.as_ref().is_some_and(|items| items.is_empty()) {
        return Err("board.json: empty tracks or vias arrays are not allowed".into());
    }
    if (board.format == VIA_BOARD_FORMAT && board.vias.is_none())
        || (board.vias.is_some()
            && !current
            && !with_teardrops
            && !matches!(
                board.format.as_str(),
                VIA_BOARD_FORMAT
                    | SIDE_BOARD_FORMAT
                    | REFERENCE_BOARD_FORMAT
                    | STROKED_BOARD_FORMAT
                    | MULTIPAD_BOARD_FORMAT
                    | LOCKED_COPPER_BOARD_FORMAT
                    | RULES_BOARD_FORMAT
                    | ASSIGNED_VIA_BOARD_FORMAT
                    | ORIGIN_BOARD_FORMAT
                    | PROFILE_BOARD_FORMAT
                    | STACK_BOARD_FORMAT
                    | REPORT_BOARD_FORMAT
                    | ZONE_BOARD_FORMAT
                    | ARC_BOARD_FORMAT
                    | LOCKED_FOOTPRINT_BOARD_FORMAT
                    | ARC_LOCKED_FOOTPRINT_BOARD_FORMAT
                    | GROUP_BOARD_FORMAT
            ))
    {
        return Err("board.json: vias require board format 13 or later, and format 13 requires at least one via".into());
    }
    if (board.format == TRACK_BOARD_FORMAT && board.tracks.is_none()) || (!tracked && board.tracks.is_some()) {
        return Err("board.json: tracks require board format 12 or later, and format 12 requires at least one track".into());
    }
    if !locked && !multipad && !references && !stroked && sided != board.footprints.iter().any(|footprint| footprint.bottom) {
        return Err("board.json: bottom-side footprints require board format 14 or later, and format 14 requires at least one".into());
    }
    if !locked
        && !multipad
        && !stroked
        && references != board.footprints.iter().any(|footprint| footprint.reference_offset.is_some() || footprint.reference_text.is_some())
    {
        return Err("board.json: footprint reference offsets and print overrides require board format 15, which requires at least one".into());
    }
    if !tracked && matches!(board.format.as_str(), BASELINE_BOARD_FORMAT | INTENT_BOARD_FORMAT) != board.baseline.is_some() {
        return Err("board.json: accepted baselines require board format 10, 11 or 12".into());
    }
    if let Some(baseline) = &board.baseline {
        baseline.validate()?;
        if baseline.components.values().any(|component| component.package.is_none()) {
            return Err("board.json: accepted baseline contains an unassigned package".into());
        }
        if baseline.project != project.id {
            return Err("board.json: accepted baseline has a foreign project owner".into());
        }
    }
    // Historical headers distinguish pending intent only for physically eligible parts.
    if !tracked {
        let eligible: BTreeSet<_> = project
            .components
            .iter()
            .filter(|component| !component.metadata.as_ref().is_some_and(|metadata| metadata.attributes.exclude_from_board))
            .map(|component| component.id)
            .collect();
        let pending_intent = board.baseline.as_ref().is_some_and(|baseline| {
            board.assignments.iter().flatten().any(|assignment| eligible.contains(&assignment.component) && !baseline.validate_assignment(assignment))
        });
        if (board.format == INTENT_BOARD_FORMAT) != pending_intent {
            return Err("board.json: pending desired packages require board format 11".into());
        }
    }
    if board.format != ROTATED_BOARD_FORMAT
        && board.format != PHYSICAL_BOARD_FORMAT
        && board.format != SILKSCREEN_BOARD_FORMAT
        && board.format != ASSIGNED_BOARD_FORMAT
        && board.format != OUTLINE_BOARD_FORMAT
        && board.format != DRAWING_BOARD_FORMAT
        && board.format != BASELINE_BOARD_FORMAT
        && board.format != INTENT_BOARD_FORMAT
        && !tracked
        && board.footprints.iter().any(|f| f.rotation != 0)
    {
        return Err("board.json: footprint rotation requires board format 4".to_owned());
    }
    if board.format != PHYSICAL_BOARD_FORMAT
        && board.format != SILKSCREEN_BOARD_FORMAT
        && board.format != ASSIGNED_BOARD_FORMAT
        && board.format != OUTLINE_BOARD_FORMAT
        && board.format != DRAWING_BOARD_FORMAT
        && board.format != BASELINE_BOARD_FORMAT
        && board.format != INTENT_BOARD_FORMAT
        && !tracked
        && board.footprints.iter().any(|f| f.library.is_some())
    {
        return Err("board.json: pinned physical footprints require board format 5".into());
    }
    if !matches!(
        board.format.as_str(),
        ASSIGNED_BOARD_FORMAT
            | OUTLINE_BOARD_FORMAT
            | DRAWING_BOARD_FORMAT
            | BASELINE_BOARD_FORMAT
            | INTENT_BOARD_FORMAT
            | TRACK_BOARD_FORMAT
            | VIA_BOARD_FORMAT
            | SIDE_BOARD_FORMAT
            | REFERENCE_BOARD_FORMAT
            | STROKED_BOARD_FORMAT
            | MULTIPAD_BOARD_FORMAT
            | LOCKED_COPPER_BOARD_FORMAT
            | RULES_BOARD_FORMAT
            | ASSIGNED_VIA_BOARD_FORMAT
            | ORIGIN_BOARD_FORMAT
            | PROFILE_BOARD_FORMAT
            | STACK_BOARD_FORMAT
            | REPORT_BOARD_FORMAT
            | ZONE_BOARD_FORMAT
            | ARC_BOARD_FORMAT
            | LOCKED_FOOTPRINT_BOARD_FORMAT
            | ARC_LOCKED_FOOTPRINT_BOARD_FORMAT
            | GROUP_BOARD_FORMAT
    ) && !current
        && !with_teardrops
        && (board.format == SILKSCREEN_BOARD_FORMAT) != board.silkscreen.is_some()
    {
        return Err("board.json: explicit silkscreen settings require board format 6".into());
    }
    if (board.format == ASSIGNED_BOARD_FORMAT && board.assignments.is_none())
        || (!current
            && !matches!(
                board.format.as_str(),
                ASSIGNED_BOARD_FORMAT
                    | OUTLINE_BOARD_FORMAT
                    | DRAWING_BOARD_FORMAT
                    | BASELINE_BOARD_FORMAT
                    | INTENT_BOARD_FORMAT
                    | TRACK_BOARD_FORMAT
                    | VIA_BOARD_FORMAT
                    | SIDE_BOARD_FORMAT
                    | REFERENCE_BOARD_FORMAT
                    | STROKED_BOARD_FORMAT
                    | MULTIPAD_BOARD_FORMAT
                    | LOCKED_COPPER_BOARD_FORMAT
                    | RULES_BOARD_FORMAT
                    | ASSIGNED_VIA_BOARD_FORMAT
                    | ORIGIN_BOARD_FORMAT
                    | PROFILE_BOARD_FORMAT
                    | STACK_BOARD_FORMAT
                    | REPORT_BOARD_FORMAT
                    | ZONE_BOARD_FORMAT
                    | ARC_BOARD_FORMAT
                    | LOCKED_FOOTPRINT_BOARD_FORMAT
                    | ARC_LOCKED_FOOTPRINT_BOARD_FORMAT
                    | GROUP_BOARD_FORMAT
            )
            && !with_teardrops
            && board.assignments.is_some())
        || board.assignments.as_ref().is_some_and(|a| a.is_empty() || a.len() > MAX_SYMBOLS)
    {
        return Err("board.json: nonempty assignments require board format 7".into());
    }
    if !tracked
        && !matches!(board.format.as_str(), BASELINE_BOARD_FORMAT | INTENT_BOARD_FORMAT)
        && (board.format == OUTLINE_BOARD_FORMAT) != board.outline.is_some()
    {
        return Err("board.json: an outline requires board format 8".into());
    }
    if !tracked
        && !matches!(board.format.as_str(), BASELINE_BOARD_FORMAT | INTENT_BOARD_FORMAT)
        && (board.format == DRAWING_BOARD_FORMAT) != board.graphics.is_some()
    {
        return Err("board.json: layer graphics require board format 9".into());
    }
    if !grouped && let Some(raw) = &board.setup {
        let value: serde_json::Value = serde_json::from_str(raw.get()).map_err(|error| format!("board.json: {error}"))?;
        if let Some(groups) = value["stackup"].get("layer_groups") {
            if !current {
                return Err("board.json: the layer_groups field requires board format 41, 42, 43, 59–73, 75 or 79–102.".into());
            }
            if groups.as_array().is_some_and(Vec::is_empty) {
                return Err("board.json: layer_groups must be omitted when empty.".into());
            }
        }
    }
    let setup = match (board.format.as_str(), board.setup) {
        (
            REMOVAL_LIMIT_BOARD_FORMAT
            | JUMPER_WAIVER_BOARD_FORMAT
            | VIA_SPAN_BOARD_FORMAT
            | HOLE_LIMIT_BOARD_FORMAT
            | DIMENSION_FOLLOW_BOARD_FORMAT
            | PARALLEL_RUN_BOARD_FORMAT
            | WAIVER_BOARD_FORMAT
            | RELATIONS_BOARD_FORMAT
            | HATCHED_ZONE_BOARD_FORMAT
            | PAIR_MEMBER_BOARD_FORMAT
            | READABLE_TEXT_BOARD_FORMAT
            | TIED_PLANE_BOARD_FORMAT
            | CODE_DRAWING_BOARD_FORMAT
            | PATH_MEMBER_BOARD_FORMAT
            | MASK_RULE_BOARD_FORMAT
            | SLANTED_RELATION_BOARD_FORMAT
            | EXACT_REFERENCE_REVIEW_BOARD_FORMAT
            | REFERENCE_INTENT_BOARD_FORMAT
            | CURVED_DRAWING_BOARD_FORMAT
            | COMBINED_ISLAND_AREA_BOARD_FORMAT
            | MULTI_LAYER_ISLAND_AREA_BOARD_FORMAT
            | DRIVING_RELATION_BOARD_FORMAT
            | STITCH_GROUP_BOARD_FORMAT
            | UNCONNECTED_ISLAND_AREA_BOARD_FORMAT
            | MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT
            | MATCHING_MULTI_LAYER_BOARD_FORMAT
            | SOLDER_MASK_BOARD_FORMAT
            | MATCHING_GROUP_BOARD_FORMAT
            | MULTI_LAYER_ZONE_BOARD_FORMAT
            | ZONE_MIN_WIDTH_BOARD_FORMAT
            | VIA_PROTECTION_BOARD_FORMAT
            | WINDOWED_PASTE_BOARD_FORMAT
            | LOCAL_NETS_BOARD_FORMAT
            | BOARD_TEXT_FORMAT
            | POUR_KEEPOUT_BOARD_FORMAT
            | ZONE_HOLES_BOARD_FORMAT
            | FILLED_DRAWING_BOARD_FORMAT
            | BOARD_ONLY_FORMAT
            | PAD_OVERRIDE_BOARD_FORMAT
            | CURRENT_BOARD_FORMAT
            | MARKED_BOARD_FORMAT
            | UNMARKED_BOARD_FORMAT
            | GROUP_BOARD_FORMAT,
            Some(value),
        ) => Some(decode_setup(&value, false)?),
        (
            REMOVAL_LIMIT_BOARD_FORMAT
            | JUMPER_WAIVER_BOARD_FORMAT
            | VIA_SPAN_BOARD_FORMAT
            | HOLE_LIMIT_BOARD_FORMAT
            | DIMENSION_FOLLOW_BOARD_FORMAT
            | PARALLEL_RUN_BOARD_FORMAT
            | WAIVER_BOARD_FORMAT
            | RELATIONS_BOARD_FORMAT
            | HATCHED_ZONE_BOARD_FORMAT
            | PAIR_MEMBER_BOARD_FORMAT
            | READABLE_TEXT_BOARD_FORMAT
            | TIED_PLANE_BOARD_FORMAT
            | CODE_DRAWING_BOARD_FORMAT
            | PATH_MEMBER_BOARD_FORMAT
            | MASK_RULE_BOARD_FORMAT
            | SLANTED_RELATION_BOARD_FORMAT
            | EXACT_REFERENCE_REVIEW_BOARD_FORMAT
            | REFERENCE_INTENT_BOARD_FORMAT
            | CURVED_DRAWING_BOARD_FORMAT
            | COMBINED_ISLAND_AREA_BOARD_FORMAT
            | MULTI_LAYER_ISLAND_AREA_BOARD_FORMAT
            | DRIVING_RELATION_BOARD_FORMAT
            | STITCH_GROUP_BOARD_FORMAT
            | UNCONNECTED_ISLAND_AREA_BOARD_FORMAT
            | MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT
            | MATCHING_MULTI_LAYER_BOARD_FORMAT
            | SOLDER_MASK_BOARD_FORMAT
            | MATCHING_GROUP_BOARD_FORMAT
            | MULTI_LAYER_ZONE_BOARD_FORMAT
            | ZONE_MIN_WIDTH_BOARD_FORMAT
            | VIA_PROTECTION_BOARD_FORMAT
            | WINDOWED_PASTE_BOARD_FORMAT
            | LOCAL_NETS_BOARD_FORMAT
            | BOARD_TEXT_FORMAT
            | POUR_KEEPOUT_BOARD_FORMAT
            | ZONE_HOLES_BOARD_FORMAT
            | FILLED_DRAWING_BOARD_FORMAT
            | BOARD_ONLY_FORMAT
            | PAD_OVERRIDE_BOARD_FORMAT
            | CURRENT_BOARD_FORMAT
            | MARKED_BOARD_FORMAT
            | UNMARKED_BOARD_FORMAT,
            None,
        ) => None,
        (
            ARC_BOARD_FORMAT
            | LOCKED_FOOTPRINT_BOARD_FORMAT
            | ARC_LOCKED_FOOTPRINT_BOARD_FORMAT
            | TEARDROP_BOARD_FORMAT
            | REPORT_BOARD_FORMAT
            | ASSIGNED_VIA_BOARD_FORMAT
            | STACK_BOARD_FORMAT
            | PROFILE_BOARD_FORMAT
            | ORIGIN_BOARD_FORMAT
            | ZONE_BOARD_FORMAT
            | RULES_BOARD_FORMAT,
            Some(value),
        ) => Some(decode_setup(&value, false)?),
        (
            ARC_BOARD_FORMAT
            | LOCKED_FOOTPRINT_BOARD_FORMAT
            | ARC_LOCKED_FOOTPRINT_BOARD_FORMAT
            | ASSIGNED_VIA_BOARD_FORMAT
            | PROFILE_BOARD_FORMAT
            | ORIGIN_BOARD_FORMAT
            | ZONE_BOARD_FORMAT
            | RULES_BOARD_FORMAT,
            None,
        ) => None,
        (LOCKED_COPPER_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (LOCKED_COPPER_BOARD_FORMAT, None) => None,
        (STROKED_BOARD_FORMAT, None) => None,
        (MULTIPAD_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (MULTIPAD_BOARD_FORMAT, None) => None,
        (STROKED_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (REFERENCE_BOARD_FORMAT, None) => None,
        (REFERENCE_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (SIDE_BOARD_FORMAT, None) => None,
        (SIDE_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (VIA_BOARD_FORMAT, None) => None,
        (VIA_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (TRACK_BOARD_FORMAT, None) => None,
        (TRACK_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (INTENT_BOARD_FORMAT, None) => None,
        (INTENT_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (BASELINE_BOARD_FORMAT, None) => None,
        (BASELINE_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (DRAWING_BOARD_FORMAT, None) => None,
        (DRAWING_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (OUTLINE_BOARD_FORMAT, None) => None,
        (OUTLINE_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (ASSIGNED_BOARD_FORMAT, None) => None,
        (ASSIGNED_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (SILKSCREEN_BOARD_FORMAT, None) => None,
        (SILKSCREEN_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (PHYSICAL_BOARD_FORMAT, None) => None,
        (PHYSICAL_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (ROTATED_BOARD_FORMAT, None) => None,
        (ROTATED_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        (BOARD_FORMAT, None) => None,
        (CONFIGURED_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, true)?),
        (MATERIAL_BOARD_FORMAT, Some(value)) => Some(decode_setup(&value, false)?),
        _ => return Err(format!("board.json: unsupported board format or incompatible setup: {}", board.format)),
    };
    // Formats 59 through 71 keep reading the solder mask entries saved before format 72 existed;
    // the next save moves such a board to format 72, 79 with a multi-layer zone, 75 with a zone
    // minimum width, 73 or 81 with a zone island area limit, 82 with both a minimum width and an
    // island area limit, 76 with a curved drawing, or 83 and 84 with reference intent. Format 72
    // itself requires an entry, and format 79 requires an entry or matching groups; formats 85, 83
    // and 84 and the slanted-edge format accept entries optionally.
    let has_solder_mask = setup.as_ref().is_some_and(crate::board::setup::BoardSetup::has_solder_mask);
    if !has_island_policy && has_solder_mask || solder_mask_format && !has_solder_mask {
        return Err(format!(
            "board.json: solder mask stackup entries require board format {CURRENT_BOARD_FORMAT} or later, and format 72 requires a front or back solder mask entry"
        ));
    }
    // Format 79 is written only when a multi-layer zone shares the board with records that need
    // format 71 or 72; a multi-layer zone alone belongs in format 70. Format 75's requirement
    // depends on the zones and is checked once they are decoded.
    if matching_multi_layer_format && !has_solder_mask && !has_matching_groups {
        return Err("board.json: board format 79 requires matching_groups or a front or back solder mask entry".into());
    }
    let path = board_path.as_deref().unwrap_or("board.json");
    if relations_format && board.relations.is_none() {
        return Err(format!("{path}: board format 96 requires a relations record"));
    }
    let relations = board
        .relations
        .as_deref()
        .map(|raw| {
            let record = crate::board::relations::Relations::decode_json(raw.get()).map_err(|error| format!("{path}: relations: {error}"))?;
            record.validate().map_err(|error| format!("{path}: relations: {error}"))?;
            Ok::<_, String>(Arc::new(record))
        })
        .transpose()?;
    // Format 80 requires a driving relation; formats 82 through 95 and 97–102 accept one without requiring it.
    let has_driving = relations.as_deref().is_some_and(crate::board::relations::Relations::has_driving);
    if (driving_format && !has_driving) || (has_driving && !supports_driving) {
        return Err(
            "board.json: driving relations require board format 80, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 97, 98, 99, 100, 101 or 102, and format 80 requires a driving relation"
                .into(),
        );
    }
    // Format 80 already required a driving row above. Formats 82–102 define reference rows independently of the early-header policy.
    let supports_reference_only = supports_relations || (read_early_relations && has_island_policy);
    if relations.is_some() && !has_driving && !supports_reference_only {
        if read_early_relations {
            return Err(format!(
                "{path}: {} predates format 59 and cannot carry reference-only relations here; open and save a copy with a pre-96 release that supports reference dimensions, then reopen it",
                board.format
            ));
        }
        return Err(format!(
            "{path}: reference-only relations require board format 82 or later (new saves use 96); {} cannot carry a reference-only record",
            board.format
        ));
    }
    let has_slanted = relations.as_deref().is_some_and(crate::board::relations::Relations::has_slanted);
    if (slanted_format && !has_slanted) || (has_slanted && !slanted_format && !mask_rule_format && !path_member_vocabulary) {
        return Err(format!(
            "board.json: relation witnesses on slanted edges require {SLANTED_RELATION_BOARD_FORMAT}, {MASK_RULE_BOARD_FORMAT}, {PATH_MEMBER_BOARD_FORMAT}, {DIMENSION_FOLLOW_BOARD_FORMAT}, {CODE_DRAWING_BOARD_FORMAT}, {PARALLEL_RUN_BOARD_FORMAT}, {PAIR_MEMBER_BOARD_FORMAT}, {READABLE_TEXT_BOARD_FORMAT}, {HATCHED_ZONE_BOARD_FORMAT}, {WAIVER_BOARD_FORMAT}, {HOLE_LIMIT_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}, and {SLANTED_RELATION_BOARD_FORMAT} requires one"
        ));
    }
    let has_groups = setup.as_ref().is_some_and(crate::board::setup::BoardSetup::requires_group_format);
    if !current && grouped != has_groups {
        return Err(
            "board.json: named layer groups require board format 41, 42, 43, 59–73, 75 or 79–102; format 41 requires at least one group.".into()
        );
    }
    let material_reports = setup.as_ref().is_some_and(crate::board::setup::BoardSetup::requires_report_format);
    if (reported && !material_reports) || (!extended_board_format && !reported && material_reports) {
        return Err(
            "board.json: thermal conductivity, thermal expansion, dielectric strength and tracking reports require board format 25, 26, 34, 35, 41, 42, 43, 59–73, 75 or 79–102; format 25 requires at least one of them."
                .into(),
        );
    }
    let stack_fields = setup.as_ref().is_some_and(crate::board::setup::BoardSetup::requires_stack_format);
    if (stacked && !stack_fields) || (!extended_board_format && !reported && !assigned_vias && !stacked && stack_fields) {
        return Err(
            "board.json: copper roles, base copper, copper thickness qualifiers and finished board thickness require board format 23, 24, 25, 26, 34, 35, 41, 42, 43, 59–73, 75 or 79–102; format 23 requires at least one of them."
                .into(),
        );
    }
    let mut definitions = Vec::new();
    let mut symbol_copies = BTreeMap::new();
    for component in &project.components {
        let path = format!("library/symbols/{}/{}.r{}.json", component.library, component.definition, component.definition_revision);
        if !is_document_path(&path) {
            return Err(format!("{ENTRY_POINT}: component {} has an invalid definition identity", component.id));
        }
        if used.insert(path.clone()) {
            let value = parse_pinned_symbol(documents, &path)?;
            let definition = crate::library::read_saved_copy(value.clone()).map_err(|error| format!("{path}: {error}"))?;
            if definition.library != component.library
                || definition.id != component.definition
                || definition.revision() != component.definition_revision
            {
                return Err(format!("{path}: saved symbol identity does not match its file name"));
            }
            if !pin_function_format && definition.format_version >= 5 {
                return Err(format!("{path}: alternate-capable symbol definitions are not allowed in {incoming_format}."));
            }
            symbol_copies.insert((definition.library.clone(), definition.id.clone(), definition.revision()), definition);
            definitions.push(value);
        }
    }
    let mut footprint_definitions = BTreeMap::new();
    for key in board
        .footprints
        .iter()
        .filter_map(Footprint::key)
        .chain(board.assignments.iter().flatten().map(crate::board::assignment::Assignment::key))
        .chain(project.footprint_choices.iter().flatten().map(crate::board::assignment::Assignment::key))
        .chain(board.baseline.iter().flat_map(crate::board::update::Baseline::package_keys))
    {
        {
            let (library, id, revision) = &key;
            let path = format!("library/footprints/{library}/{id}.r{revision}.json");
            if !is_document_path(&path) {
                return Err(format!("board.json: invalid footprint identity {id}"));
            }
            if used.insert(path.clone()) {
                let bytes = documents.get(&path).ok_or_else(|| format!("{path}: missing pinned footprint"))?;
                let definition = crate::board::definition::read_saved(bytes).or_else(|error| {
                    refuse_newer_tag(&path, bytes, crate::board::definition::CASTELLATED_FORMAT)?;
                    Err(format!("{path}: {error}"))
                })?;
                if definition.key() != key {
                    return Err(format!("{path}: footprint identity does not match its file name"));
                }
                footprint_definitions.insert(key, definition);
            }
        }
    }
    let mut reader = crate::part_instances::storage::Reader::default();
    let mut selections = BTreeMap::new();
    let mut no_connects = BTreeMap::new();
    let mut pin_functions = BTreeMap::new();
    let mut function_count = 0;
    let mut designator_locks = BTreeSet::new();
    let mut alternates = BTreeMap::new();
    let mut bom_parts = BTreeMap::new();
    let mut marker_count = layouts.iter().map(|(_, _, _, _, _, ends)| ends.len()).sum::<usize>();
    for component in &mut project.components {
        if let Some(records) = component.pin_functions.take() {
            function_count += records.len();
            if records.is_empty() || function_count > crate::pin_functions::MAX_CHOICES {
                return Err("Invalid alternate pin function record count.".into());
            }
            pin_functions.insert(component.id, records);
        }
        if component.designator_locked.take() == Some(true) {
            designator_locks.insert(component.id);
        }
        if let Some(list) = component.alternates.take() {
            if list.is_empty() {
                return Err(format!("{ENTRY_POINT}: Alternate parts are a nonempty list; omit an empty one."));
            }
            crate::part_instances::alternates::validate(&list).map_err(|error| format!("{ENTRY_POINT}: {error}"))?;
            alternates.insert(component.id, list);
        }
        if let Some(list) = component.bom_parts.take() {
            if list.is_empty() {
                return Err(format!("{ENTRY_POINT}: BOM-only parts are a nonempty list; omit an empty one."));
            }
            crate::part_instances::bom_parts::validate(&list).map_err(|error| format!("{ENTRY_POINT}: {error}"))?;
            bom_parts.insert(component.id, list);
        }
        if let Some(records) = component.no_connects.take() {
            let intents = crate::no_connect::read_intents(records)?;
            marker_count += intents.len();
            no_connects.insert(component.id, intents);
        }
        if let Some(record) = component.part.take() {
            let symbol = symbol_copies
                .get(&(component.library.to_string(), component.definition.to_string(), component.definition_revision))
                .cloned()
                .ok_or("Part has no pinned symbol.")?;
            selections.insert(component.id, reader.selection(record, symbol, documents, &mut used)?);
        }
    }
    // A variant's substitute pins its own library records, shared with any component that pins
    // the same ones; its symbol need not be one a component uses.
    for (index, ordinal, record) in substitute_records {
        let variant = &mut assembly_variants[index];
        let path = variant_path(variant.id);
        let fail = |error: String| format!("{path}: substitution of component-{ordinal}: {error}");
        let symbol = crate::part_instances::storage::part_symbol(documents, &record.definition).map_err(fail)?;
        let key = (symbol.library.clone(), symbol.id.clone(), symbol.revision);
        let symbol = match symbol_copies.get(&key) {
            Some(symbol) => Arc::clone(symbol),
            None => {
                let symbol_path = format!("library/symbols/{}/{}.r{}.json", key.0, key.1, key.2);
                if !is_document_path(&symbol_path) {
                    return Err(fail("invalid symbol identity".into()));
                }
                let value = parse_pinned_symbol(documents, &symbol_path)?;
                let definition = crate::library::read_saved_copy(value).map_err(|error| format!("{symbol_path}: {error}"))?;
                if (definition.library.as_str(), definition.id.as_str(), definition.revision()) != (key.0.as_str(), key.1.as_str(), key.2) {
                    return Err(format!("{symbol_path}: saved symbol identity does not match its file name"));
                }
                used.insert(symbol_path);
                symbol_copies.insert(key, Arc::clone(&definition));
                definition
            }
        };
        let selection = reader.selection(record, symbol, documents, &mut used).map_err(fail)?;
        variant.substitutions.insert(ordinal, selection);
    }
    if (!class_format && !parameter_format && !superset_format && no_connect_format != (marker_count != 0))
        || marker_count > crate::no_connect::MAX_MARKERS
    {
        return Err("Project format 19 requires nonempty bounded no-connect intent.".into());
    }
    if let Some(path) = documents.keys().find(|path| !super::assets::is_asset_path(path) && !used.contains(*path)) {
        return Err(format!("{path}: {UNUSED_DOCUMENT}"));
    }
    let previous_format = project.format == PREVIOUS_PROJECT_FORMAT;
    let numeric_id_high_water = project.numeric_id_high_water;
    let footprint_choices = project.footprint_choices;
    let document = Document {
        format: if registrations.is_some() { super::OPTIONAL_BOARD_FORMAT } else { super::FORMAT }.to_owned(),
        boards: registrations.clone(),
        id: project.id,
        name: project.name,
        numeric_id_high_water: if registrations.is_some() { numeric_id_high_water } else { None },
        symbol_definitions: definitions,
        components: project.components,
        sheet: combined,
        board: has_board.then_some(BoardRecords { baseline: board.baseline, footprints: board.footprints }),
    };
    let mut project = validate_with_hierarchy(document, None, footprint_definitions, &anchors, &hierarchy_ids)
        .map_err(|error| format!("{ENTRY_POINT}, sheets, board.json: {error}"))?;
    let project_data = Arc::make_mut(&mut project);
    if schematic_packages || project_data.board_target().is_none() {
        Arc::make_mut(&mut project_data.schematic_packages).definitions = std::mem::take(&mut Arc::make_mut(&mut project_data.board).definitions);
    }
    project_data.numeric_id_high_water = numeric_id_high_water;
    // A pinned model or a packaged footprint body must verify each model asset; any other model
    // asset never blocks the open and is left out of the next save.
    let mut base_parts = selections.values();
    let mut substitute_parts = assembly_variants.iter().flat_map(|variant| variant.substitutions.values());
    let parts = base_parts.clone().chain(substitute_parts.clone());
    let mut embedded =
        crate::part_instances::model_storage::embedded_assets(&model_storage, base_parts.clone().flat_map(|part| part.resolved.models.values()));
    let mut substitute_only = crate::part_instances::model_storage::embedded_assets(
        &model_storage,
        substitute_parts.clone().flat_map(|part| part.resolved.models.values()),
    );
    let local_footprints = local_library.footprints().collect::<Result<Vec<_>, _>>()?;
    let mut packaged_steps = BTreeSet::new();
    for definition in project_data
        .board
        .definitions
        .values()
        .chain(project_data.schematic_packages.definitions.values())
        .chain(local_footprints.iter())
        .chain(parts.clone().flat_map(|part| part.resolved.footprints.values()))
    {
        packaged_steps.extend(super::assets::footprint_steps(definition).cloned());
    }
    substitute_only.retain(|entry| !embedded.contains(entry) && !packaged_steps.contains(&entry.0));
    for path in &packaged_steps {
        if let Some(bytes) = documents.get(path) {
            embedded.insert((path.clone(), bytes.len()));
        }
    }
    let missing_embed_record = |part: &crate::part_instances::Selection| {
        part.resolved.definition.packages.values().filter_map(|package| package.model.as_ref()?.definition()).any(|reference| {
            model_storage.mode(reference) == crate::part_instances::model_storage::ModelMode::Embed && !part.resolved.models.contains_key(reference)
        })
    };
    // Missing or unreadable model records are recoverable. Their package bindings survive even
    // when the lost record was the only reason for the newer envelope.
    if embedded_model_storage_format && substitute_only.is_empty() && !substitute_parts.any(missing_embed_record) {
        return Err(format!("{ENTRY_POINT}: {VARIANT_MODEL_STORAGE_PROJECT_FORMAT} requires an embedded model pinned only by an assembly variant."));
    }
    embedded.extend(substitute_only.iter().cloned());
    if !storage_format
        && let Some(path) =
            documents.keys().find(|path| super::assets::is_model_asset_path(path) && !embedded.contains(&((*path).clone(), documents[*path].len())))
    {
        return Err(format!(
            "{path}: embedded model assets require {STORAGE_PROJECT_FORMAT}, {VARIABLE_NET_PROJECT_FORMAT} or {SIMULATION_SETUP_PROJECT_FORMAT} with model storage."
        ));
    }
    let payloads: super::assets::Payloads = documents
        .iter()
        .filter(|(path, bytes)| {
            super::assets::is_asset_path(path)
                && (!super::assets::is_model_asset_path(path) || crate::part_instances::model_storage::verified(&embedded, path, bytes))
        })
        .map(|(path, bytes)| (path.clone(), Arc::from(bytes.as_slice())))
        .collect();
    // Only verified bytes require the new envelope. An orphan or corrupt file must not prevent
    // opening an older project, a substitute with a different declared size must not mask a Base
    // pin, and a lost Base Embed record on a shared asset recovers and upgrades on the next save.
    if !variant_model_storage_format
        && let Some((path, _)) = substitute_only.iter().find(|(path, size)| payloads.get(path).is_some_and(|bytes| bytes.len() == *size))
        && !base_parts.any(missing_embed_record)
    {
        return Err(format!("{path}: embedded model assets pinned only by assembly variants require {VARIANT_MODEL_STORAGE_PROJECT_FORMAT}."));
    }
    // An embedded record's asset that is present but was not adopted has bytes that differ
    // from the record: its components report `hash_mismatch`, not `geometry_unavailable`.
    let rejected_model_assets: BTreeSet<String> = documents
        .keys()
        .filter(|path| super::assets::is_model_asset_path(path) && !payloads.contains_key(*path) && embedded.iter().any(|(named, _)| named == *path))
        .cloned()
        .collect();
    if !payloads.is_empty() && !current_format {
        return Err(format!("project assets require {CURRENT_PROJECT_FORMAT}."));
    }
    for definition in project_data.board.definitions.values().chain(project_data.schematic_packages.definitions.values()) {
        super::assets::check_references(definition, &payloads)?;
    }
    let mut checked_parts = BTreeSet::new();
    for selection in parts {
        if checked_parts.insert(selection.resolved.definition.reference()) {
            for definition in selection.resolved.footprints.values() {
                super::assets::check_references(definition, &payloads)?;
            }
        }
    }
    for fp in &local_footprints {
        super::assets::check_references(fp, &payloads)?;
    }
    project_data.asset_payloads = Arc::new(payloads);
    project_data.model_storage = Arc::new(model_storage);
    project_data.rejected_model_assets = Arc::new(rejected_model_assets);
    project_data.local_library = Arc::new(local_library);
    project_data.lifecycle = Arc::new(lifecycle);
    project_data.simulation_setups = Arc::new(simulation_setups);
    project_data.review_comments = Arc::new(review_comments);
    project_data.owns_comments = owns_comments;
    project_data.net_label_clearance_nm = label_clearance;
    project_data.page_reference_settings = page_references;
    // A tie goes with its capacitor, so one without it is damaged. Its part may be gone: the
    // design check reports that. A gone part was allocated once, so its number is at or below the
    // watermark; a higher one could be given to a new part, which would then take over the tie.
    if let Some(tie) = decoupling.ties.iter().find(|tie| !project_data.components.contains_key(&tie.capacitor)) {
        return Err(format!("{ENTRY_POINT}: the decoupling tie of component-{} names no existing capacitor.", tie.capacitor));
    }
    let high_water = project_data.allocation_high_water();
    if let Some(tie) = decoupling.ties.iter().find(|tie| tie.part > high_water && !project_data.components.contains_key(&tie.part)) {
        return Err(format!(
            "{ENTRY_POINT}: the decoupling tie of component-{} names component-{}, above the numeric ID watermark.",
            tie.capacitor, tie.part
        ));
    }
    project_data.decoupling = Arc::new(decoupling);
    project_data.rating_rules = Arc::new(rating_rules);
    project_data.erc_waivers = Arc::new(erc_waivers);
    project_data.layout = storage_layout;
    project_data.prefer_compact_part_groups = compact_part_groups;
    let wires_by_id: BTreeMap<u64, &Wire> = if layouts.iter().any(|(_, _, _, _, generated, _)| !generated.is_empty()) {
        project_data.wires.iter().map(|wire| (wire.ordinal(), wire)).collect()
    } else {
        BTreeMap::new()
    };
    let sheets = layouts
        .into_iter()
        .map(|(reference, symbols, junctions, wires, generated, ends)| {
            let generated_legs = generated
                .into_iter()
                .filter_map(|record| {
                    let GeneratedLegRecord { wire: wire_id, end, other, bends } = record;
                    let bends = bends?;
                    let wire = wires_by_id.get(&wire_id).copied()?;
                    if !wires.contains(&wire_id) || wire.bends() != Some(bends.as_slice()) {
                        return None;
                    }
                    let [from, to] = wire.endpoints();
                    // Legs are drawn with the fixed contact first; any other order no longer
                    // describes the recorded route and is treated as authored.
                    if other != Endpoint::from(from) || end != Endpoint::from(to) {
                        return None;
                    }
                    Some(crate::wire::GeneratedLeg { wire: wire_id, end: to, other: from, bends: Some(bends) })
                })
                .collect::<Vec<_>>();
            Ok(crate::sheets::SchematicSheet {
                sheet_id: reference.id,
                occurrence_id: None,
                sheet_name: if previous_format && reference.name == "Schematic" { "Main".into() } else { reference.name.clone() },
                symbols: Arc::new(project_data.symbols.iter().filter(|s| symbols.contains(&s.ordinal)).cloned().collect()),
                wires: Arc::new(project_data.wires.iter().filter(|w| wires.contains(&w.ordinal)).cloned().collect()),
                junctions: Arc::new(project_data.junctions.iter().filter(|(id, _)| junctions.contains(id)).map(|(&id, &at)| (id, at)).collect()),
                net_labels: hierarchy_sheets.iter().find(|s| s.sheet_id == reference.id).ok_or("missing named label sheet")?.net_labels.clone(),
                labels: hierarchy_sheets.iter().find(|s| s.sheet_id == reference.id).ok_or("missing hierarchy sheet")?.labels.clone(),
                subsheets: hierarchy_sheets.iter().find(|s| s.sheet_id == reference.id).ok_or("missing hierarchy sheet")?.subsheets.clone(),
                connectivity: Arc::default(),
                generated_legs: Arc::new(generated_legs),
                no_connect_ends: Arc::new(ends.into_iter().collect()),
                page: hierarchy_sheets.iter().find(|s| s.sheet_id == reference.id).ok_or("missing hierarchy sheet")?.page,
                parameters: hierarchy_sheets.iter().find(|s| s.sheet_id == reference.id).ok_or("missing hierarchy sheet")?.parameters.clone(),
                texts: hierarchy_sheets.iter().find(|s| s.sheet_id == reference.id).ok_or("missing hierarchy sheet")?.texts.clone(),
                graphics: hierarchy_sheets.iter().find(|s| s.sheet_id == reference.id).ok_or("missing hierarchy sheet")?.graphics.clone(),
                buses: hierarchy_sheets.iter().find(|s| s.sheet_id == reference.id).ok_or("missing hierarchy sheet")?.buses.clone(),
                bus_entries: hierarchy_sheets.iter().find(|s| s.sheet_id == reference.id).ok_or("missing hierarchy sheet")?.bus_entries.clone(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    project_data.sheets = Arc::new(sheets);
    project_data.validate_simulation_setups().map_err(|error| format!("{SIMULATION_SETUP_PATH}: {error}"))?;
    for (id, records) in pin_functions {
        let part = project_data.components.get(&id).ok_or("Missing alternate pin function owner.")?;
        let choices = crate::pin_functions::read_choices(records, part)?;
        Arc::make_mut(&mut project_data.pin_functions).replace(id, choices)?;
    }
    for id in designator_locks {
        let part = Arc::make_mut(&mut project_data.components).get_mut(&id).ok_or("Missing designator-locked part instance.")?;
        part.designator_locked = true;
    }
    for (id, list) in alternates {
        let part = Arc::make_mut(&mut project_data.components).get_mut(&id).ok_or("Missing alternate-part owner.")?;
        part.alternates = list;
    }
    for (id, list) in bom_parts {
        let part = Arc::make_mut(&mut project_data.components).get_mut(&id).ok_or("Missing BOM-only part owner.")?;
        part.bom_parts = list;
    }
    for (id, intents) in no_connects {
        let part = Arc::make_mut(&mut project_data.components).get_mut(&id).ok_or("Missing no-connect part.")?;
        part.no_connects = intents;
    }
    for (id, selection) in selections {
        let component = Arc::make_mut(&mut project_data.components).get_mut(&id).ok_or("Missing part instance.")?;
        component.part = Some(selection);
    }
    if let Some(baseline) = &project_data.board.baseline {
        if !project_data.boards().any(|board| board.target.board == baseline.board) {
            return Err("board.json: accepted baseline has a foreign board owner".into());
        }
        baseline.validate_assets(project_data)?;
    }
    Arc::make_mut(&mut project_data.board).relations = relations;
    Arc::make_mut(&mut project_data.board).dimension_follow = board.dimension_follow.unwrap_or_default();
    Arc::make_mut(&mut project_data.board).removal_limit = board.removal_limit;
    Arc::make_mut(&mut project_data.board).setup = setup;
    Arc::make_mut(&mut project_data.board).silkscreen = silkscreen;
    Arc::make_mut(&mut project_data.board).rules = board.rules;
    Arc::make_mut(&mut project_data.board).placement_origin = board.placement_origin;
    Arc::make_mut(&mut project_data.board).assembly_profiles = board.assembly_profiles.unwrap_or_default();
    Arc::make_mut(&mut project_data.board).outline = board.outline;
    Arc::make_mut(&mut project_data.board).via_protection = board.via_protection;
    Arc::make_mut(&mut project_data.board).pad_override_format = board.pad_override_format == Some(true)
        || board.format == PAD_OVERRIDE_BOARD_FORMAT
        || (supports_board_only && project_data.board.footprints().iter().any(|footprint| !footprint.pad_overrides.is_empty()));
    for assignment in board.assignments.into_iter().flatten() {
        if assignment.check(project_data).is_err() || project_data.board.assignments.contains_key(&assignment.component) {
            return Err("board.json: duplicate, unresolved or incompatible footprint assignment".into());
        }
        Arc::make_mut(&mut project_data.board).assignments.insert(assignment.component, assignment);
    }
    for assignment in footprint_choices.into_iter().flatten() {
        if assignment.check(project_data).is_err() || project_data.schematic_packages.assignments.contains_key(&assignment.component) {
            return Err("project.json: duplicate, unresolved or incompatible footprint choice".into());
        }
        Arc::make_mut(&mut project_data.schematic_packages).assignments.insert(assignment.component, assignment);
    }
    if let Some(mut graphics) = board.graphics {
        graphics.validate(project_data).map_err(|error| format!("board.json: {error}"))?;
        Arc::make_mut(&mut project_data.board).drawings = Some(graphics);
    }
    if tracked {
        let mut tracks = board.tracks.unwrap_or_default();
        let mut vias = board.vias.unwrap_or_default();
        crate::board::track::validate(project_data, &mut tracks, &mut vias).map_err(|error| format!("board.json: {error}"))?;
        let routed = Arc::make_mut(&mut project_data.board);
        routed.tracks = tracks;
        routed.vias = vias;
    }
    let mut arcs = board.arcs.unwrap_or_default();
    crate::board::arc::validate(project_data, &arcs).map_err(|error| format!("board.json: {error}"))?;
    arcs.sort_by_key(|arc| arc.id);
    Arc::make_mut(&mut project_data.board).arcs = arcs;
    if let Some(rows) = board.local_nets {
        let nets = crate::board::local_nets::LocalNets::from_rows(rows, &project_data.board).map_err(|error| format!("board.json: {error}"))?;
        Arc::make_mut(&mut project_data.board).local_nets = Arc::new(nets);
    }
    let mut teardrops = board.teardrops.unwrap_or_default();
    teardrops.sort_by_key(|record| record.id);
    Arc::make_mut(&mut project_data.board).teardrops = teardrops;
    crate::board::teardrop::validate(project_data).map_err(|error| format!("board.json: {error}"))?;
    if let Some(records) = board.test_points {
        Arc::make_mut(&mut project_data.board).install_test_points(records).map_err(|error| format!("board.json: {error}"))?;
    }
    crate::part_instances::storage::validate_project(project_data)?;
    if let Some(catalog) = net_classes {
        project_data.net_classes = Arc::new(catalog);
    }
    if let Some(catalog) = part_groups {
        project_data.part_groups = Arc::new(catalog);
    }
    project_data.parameters = Arc::new(project_parameters);
    project_data.assembly_profiles = Arc::new(profile_catalog);
    project_data.output_recipes = Arc::new(output_recipes);
    project_data.assembly_variants = Arc::new(assembly_variants);
    if let Some(records) = instance_records {
        project_data.install_sheet_instances(records)?;
    }
    // A Git pin may refer to a selected part, category or assigned package. Check
    // the inventory only after those dependencies are attached to the project.
    if !project_data.local_library.is_empty() {
        crate::library::sources::inventory::Inventory::for_browser(project_data)?;
    }
    if class_intent {
        for class in &project_data.net_classes.definitions {
            class
                .authored_intent
                .validate_reference(None, |id| project_data.net_registry.records.binary_search_by_key(&id, |record| record.id).is_ok())?;
            class.authored_intent.validate_split_baselines(None, &project_data.net_registry.records)?;
        }
    }
    let mut zones = board
        .zones
        .unwrap_or_default()
        .iter()
        .map(|zone| {
            decode_zone(
                zone,
                has_island_policy,
                supports_zone_holes,
                supports_island_area,
                supports_zone_min_width,
                supports_multi_layer_zones,
                supports_outline_tie,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let format_number = &board.format["pcbcraft-board/".len()..];
    if tied_plane_format && zones.iter().all(|zone| zone.outline_tie.is_none()) {
        return Err(format!("board.json: board format {format_number} requires a zone tied to the Board Outline"));
    }
    if island_area_format && zones.iter().all(|zone| zone.options.min_unconnected_island_area_nm2 == 0) {
        return Err(format!("board.json: board format {format_number} requires a zone with min_unconnected_island_area_nm2"));
    }
    // Format 82 is written only when an island area limit shares the board with a zone minimum
    // width or a driving relation; a limit alone belongs in format 73 or 81.
    if combined_island_area_format && !has_driving && zones.iter().all(|zone| zone.options.min_width_nm == 0) {
        return Err("board.json: board format 82 requires a zone minimum width or a driving relation".into());
    }
    let has_hatched = zones.iter().any(|zone| zone.options.hatch.is_some());
    if (hatch_format && !has_hatched) || (has_hatched && !hatch_vocabulary) {
        return Err(format!(
            "board.json: hatched zones require board format {HATCHED_ZONE_BOARD_FORMAT}, {WAIVER_BOARD_FORMAT}, {HOLE_LIMIT_BOARD_FORMAT}, {VIA_SPAN_BOARD_FORMAT}, {JUMPER_WAIVER_BOARD_FORMAT}, {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}, and {HATCHED_ZONE_BOARD_FORMAT} requires one."
        ));
    }
    if zone_min_width_format && zones.iter().all(|zone| zone.options.min_width_nm == 0) {
        return Err(format!("board.json: board format {format_number} requires a zone minimum width"));
    }
    if multi_layer_zone_format && zones.iter().all(|zone| zone.layers.len() < 2) {
        return Err(format!("board.json: board format {format_number} requires a zone on several copper layers"));
    }
    // Format 75 is written only when a zone minimum width shares the board with records that
    // need format 70, 71 or 72; a minimum width alone belongs in format 69.
    if min_width_format && !has_solder_mask && !has_matching_groups && zones.iter().all(|zone| zone.layers.len() < 2) {
        return Err("board.json: board format 75 requires matching_groups, a solder mask entry or a zone on several copper layers".into());
    }
    if board.format == ZONE_HOLES_BOARD_FORMAT && zones.iter().all(|zone| zone.holes.is_empty()) {
        return Err("board.json: board format 63 requires an authored zone hole".into());
    }
    zones.sort_by_key(|zone| zone.id);
    let board_data = Arc::make_mut(&mut project_data.board);
    board_data.zones = zones;
    board_data.pour_keepouts = board.pour_keepouts.unwrap_or_default();
    crate::board::zones::validate_pour_keepouts(project_data).map_err(|e| format!("board.json: {e}"))?;
    crate::board::padstack::validate_board(&project_data.board).map_err(|e| format!("board.json: {e}"))?;
    crate::board::footprint_rule_area::validate_board(&project_data.board).map_err(|e| format!("board.json: {e}"))?;
    crate::board::zones::validate(project_data).map_err(|e| format!("board.json: {e}"))?;
    if project_data.board.zones.iter().any(|zone| zone.outline_tie.is_some()) {
        crate::board::plane_zone::validate_stored_ties(project_data).map_err(|e| format!("board.json: {e}"))?;
    }
    crate::design_rules::validate(project_data, &design_rules).map_err(|error| format!("{ENTRY_POINT}: {error}"))?;
    project_data.design_rules = Arc::new(design_rules);
    crate::directives::validate(project_data, &directives).map_err(|error| format!("{ENTRY_POINT}: {error}"))?;
    project_data.schematic_directives = Arc::new(directives);
    if let Some(groups) = schematic_groups {
        if has_board {
            return Err(format!("{ENTRY_POINT}: matching_groups belong to the board document once the project has a board."));
        }
        Arc::make_mut(&mut project_data.board).matching_groups = Arc::new(groups);
        crate::board::matching_groups::validate(project_data).map_err(|error| format!("{ENTRY_POINT}: {error}"))?;
    }
    if let Some(groups) = board.matching_groups {
        Arc::make_mut(&mut project_data.board).matching_groups = Arc::new(groups);
        crate::board::matching_groups::validate(project_data).map_err(|e| format!("board.json: {e}"))?;
    }
    if let Some(waivers) = board.waivers {
        crate::board::drc::waivers::validate(&waivers).map_err(|e| format!("board.json: {e}"))?;
        Arc::make_mut(&mut project_data.board).waivers = Arc::new(waivers);
    }
    if let Some(intent) = board.reference_intent {
        intent.validate(project_data.board.setup.as_ref(), &project_data.net_registry).map_err(|e| format!("board.json: {e}"))?;
        Arc::make_mut(&mut project_data.board).reference_intent = Arc::new(intent);
    }
    validate_watermark(&project)?;
    Ok(project)
}

/// Check the stored field's presence before decoding the shared command/model record,
/// whose default intentionally accepts omitted options from older boards and commands.
/// `min_unconnected_island_area_nm2` is accepted only when `supports_island_area` (format 73, 81,
/// 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101 or 102) and a minimum width only when `supports_min_width` (format 69, 75, 80,
/// 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101 or 102); each is omitted, never stored as 0, when disabled. A `layers` list needs
/// board format 70, 75 or 79–102 (`supports_multi_layer`); the shared record refuses it with fewer
/// than two layers, so a one-layer zone has the single `layer` encoding only.
/// `outline_tie` requires board format 101 or 102.
fn decode_zone(
    raw: &serde_json::value::RawValue,
    has_island_policy: bool,
    supports_zone_holes: bool,
    supports_island_area: bool,
    supports_min_width: bool,
    supports_multi_layer: bool,
    supports_outline_tie: bool,
) -> Result<crate::board::zones::Zone, String> {
    #[derive(Deserialize)]
    struct ZonePolicy {
        #[serde(default, deserialize_with = "present")]
        holes: Option<Vec<serde_json::Value>>,
        #[serde(default, deserialize_with = "present")]
        layers: Option<serde_json::Value>,
        #[serde(default, deserialize_with = "present")]
        outline_tie: Option<serde_json::Value>,
        options: Policy,
    }
    #[derive(Deserialize)]
    struct Policy {
        #[serde(default, deserialize_with = "present")]
        remove_unconnected_islands: Option<bool>,
        #[serde(default, deserialize_with = "present")]
        min_unconnected_island_area_nm2: Option<u64>,
        #[serde(default, deserialize_with = "present")]
        min_width_nm: Option<i64>,
    }
    let policy: ZonePolicy = serde_json::from_str(raw.get()).map_err(|error| format!("board.json: {error}"))?;
    if policy.holes.as_ref().is_some_and(|holes| !supports_zone_holes || holes.is_empty()) {
        return Err("board.json: zone holes require board format 63 and must be omitted when empty".into());
    }
    if policy.layers.is_some() && !supports_multi_layer {
        return Err("board.json: a zone layers list requires board format 70, 75 or 79–102".into());
    }
    if policy.outline_tie.is_some() && !supports_outline_tie {
        return Err(format!("board.json: zone outline_tie requires board format {TIED_PLANE_BOARD_FORMAT} or {REMOVAL_LIMIT_BOARD_FORMAT}"));
    }
    if has_island_policy != policy.options.remove_unconnected_islands.is_some() {
        return Err(format!(
            "board.json: remove_unconnected_islands is required in {CURRENT_BOARD_FORMAT}–73, 75 and 79–102 zone options and forbidden in earlier formats"
        ));
    }
    if let Some(limit) = policy.options.min_unconnected_island_area_nm2
        && (!supports_island_area || limit == 0)
    {
        return Err(
            "board.json: min_unconnected_island_area_nm2 requires board format 73, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101 or 102 and must be omitted when 0"
                .into(),
        );
    }
    if policy.options.min_width_nm.is_some_and(|width| !supports_min_width || width == 0) {
        return Err("board.json: a zone minimum width requires board format 69, 75, 80 or 82–102 and must be omitted when 0".into());
    }
    serde_json::from_str(raw.get()).map_err(|error| format!("board.json: {error}"))
}

/// Version 2 retains its original field vocabulary; migration preserves labels and dimensions
/// without inferring material definitions or construction. Version 3 uses the extended model.
fn decode_setup(raw: &serde_json::value::RawValue, legacy: bool) -> Result<crate::board::setup::BoardSetup, String> {
    if legacy {
        let value: serde_json::Value = serde_json::from_str(raw.get()).map_err(|error| format!("board.json: {error}"))?;
        legacy_fields(&value, &["layers", "stackup"])?;
        legacy_fields(&value["stackup"], &["id", "strata"])?;
        if let Some(layers) = value["layers"].as_array() {
            for layer in layers {
                legacy_fields(layer, &["id", "name", "purpose", "side"])?;
            }
        }
        if let Some(strata) = value["stackup"]["strata"].as_array() {
            for stratum in strata {
                let fields = if stratum["kind"] == "copper" {
                    &["kind", "layer", "thickness_nm"][..]
                } else {
                    &["kind", "id", "material", "thickness_nm"][..]
                };
                legacy_fields(stratum, fields)?;
            }
        }
    }
    // Decode the original JSON into typed records so duplicate keys cannot be lost in Value.
    serde_json::from_str(raw.get()).map_err(|error| format!("board.json: {error}"))
}

/// Do not accept a newer field under an older version, even if it is empty or null.
fn legacy_fields(value: &serde_json::Value, allowed: &[&str]) -> Result<(), String> {
    let object = value.as_object().ok_or("board.json: version 2 setup records must be objects")?;
    if let Some(field) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("board.json: field {field} is not supported by version 2"));
    }
    Ok(())
}

/// Reject unsafe names, excess entries and oversized input before parsing any JSON.
/// Embedded model assets count against their own total, not the document set's.
pub(super) fn check_documents(documents: &Documents) -> Result<(), String> {
    let models = super::assets::model_bytes(documents.iter().map(|(path, bytes)| (path.as_str(), bytes.len())));
    if documents.len() > MAX_DOCUMENTS || documents.values().map(Vec::len).sum::<usize>() - models > MAX_DOCUMENTS_BYTES {
        return Err("project exceeds the document count or total size limit".to_owned());
    }
    if models > super::assets::MAX_MODEL_ASSETS_BYTES {
        return Err(format!("embedded model assets exceed their {} MiB project total", super::assets::MAX_MODEL_ASSETS_BYTES >> 20));
    }
    for (path, bytes) in documents {
        check_document_entry(path, bytes)?;
    }
    Ok(())
}

/// Apply the same native path and per-file limit when reading or finishing a document.
fn check_document_entry(path: &str, bytes: &[u8]) -> Result<(), String> {
    if super::assets::is_asset_path(path) {
        return super::assets::check_payload(path, bytes);
    }
    if !is_document_path(path) {
        return Err(format!("{path}: unexpected project path"));
    }
    crate::limits::check("document_bytes", MAX_DOCUMENT_BYTES, bytes.len()).map_err(|error| format!("{path}: {error}"))
}

/// Report required or forbidden fields using the incoming envelope, not its layout alias.
fn check_project_field(format: &str, field: &str, required: bool, present: bool) -> Result<(), String> {
    match (required, present) {
        (true, false) => Err(format!("{ENTRY_POINT}: {format} requires {field}.")),
        (false, true) => Err(format!("{ENTRY_POINT}: {field} not allowed in {format}.")),
        _ => Ok(()),
    }
}

/// Parse a required document and keep its filename in syntax and schema errors.
fn parse_pinned_symbol(documents: &Documents, path: &str) -> Result<serde_json::Value, String> {
    let bytes = documents.get(path).ok_or_else(|| format!("{path}: missing project document"))?;
    let value = crate::library::parse_symbol_json(bytes).or_else(|error| {
        refuse_newer_tag(path, bytes, crate::library::SYMBOL_FORMAT_V13)?;
        Err(format!("{path}: {error}"))
    })?;
    refuse_newer_format(path, value["format"].as_str().unwrap_or_default(), crate::library::SYMBOL_FORMAT_V13)?;
    Ok(value)
}

/// The end of the error for a document that nothing in the project reads, after its path and `: `.
pub(crate) const UNUSED_DOCUMENT: &str = "unexpected or unused project document";

/// The newest format this version reads of the kind of `format`: `pcbcraft-board/92` for any
/// `pcbcraft-board/N`, say. `None` for a tag without a number or of another kind than the project,
/// instances, sheet and board documents.
pub(crate) fn newest_format(format: &str) -> Option<&'static str> {
    let family = |tag: &str| tag.split_once('/').map(|(family, _)| family.to_owned());
    let newest = [ProjectDocument::NEWEST, InstancesDocument::NEWEST, SheetDocument::NEWEST, BoardDocument::NEWEST];
    family(format).and_then(|wanted| newest.into_iter().find(|tag| family(tag).as_deref() == Some(wanted.as_str())))
}

/// The oldest format this version writes of the kind of `format`: the header of a project,
/// instances, sheet or board document without any record that needs a later one. Formats below
/// it are only read, some with an older vocabulary. `None` as for [`newest_format`].
pub(crate) fn oldest_written_format(format: &str) -> Option<&'static str> {
    let family = |tag: &str| tag.split_once('/').map(|(family, _)| family.to_owned());
    let oldest = [CURRENT_PROJECT_FORMAT, CURRENT_INSTANCES_FORMAT, CURRENT_SHEET_FORMAT, CURRENT_BOARD_FORMAT];
    family(format).and_then(|wanted| oldest.into_iter().find(|tag| family(tag).as_deref() == Some(wanted.as_str())))
}

/// Open the decoupling record: the default limit and, when there are ties, the start of their
/// list. [`write_decoupling_tie`] writes one tie per line, so a changed tie changes one line, and
/// [`write_decoupling_tail`] closes the record.
fn write_decoupling_head(out: &mut Vec<u8>, decoupling: &crate::decoupling::Decoupling) -> Result<(), String> {
    out.extend_from_slice(b"  \"decoupling\": {");
    if let Some(limit) = decoupling.max_distance_nm {
        let comma = if decoupling.ties.is_empty() { "" } else { "," };
        write!(out, "\n    \"max_distance_nm\": {limit}{comma}").map_err(|error| error.to_string())?;
    }
    if !decoupling.ties.is_empty() {
        out.extend_from_slice(b"\n    \"ties\": [\n");
    }
    Ok(())
}

/// Write tie `index` of the decoupling record on its own line, with a comma unless it is the last.
fn write_decoupling_tie(out: &mut Vec<u8>, decoupling: &crate::decoupling::Decoupling, index: usize) -> Result<(), String> {
    let Some(tie) = decoupling.ties.get(index) else { return Ok(()) };
    let comma = if index + 1 == decoupling.ties.len() { "" } else { "," };
    writeln!(out, "      {}{comma}", json(tie)?).map_err(|error| error.to_string())
}

/// Close the decoupling record opened by [`write_decoupling_head`].
fn write_decoupling_tail(out: &mut Vec<u8>, decoupling: &crate::decoupling::Decoupling) {
    if !decoupling.ties.is_empty() {
        out.extend_from_slice(b"    ]");
    }
    out.extend_from_slice(b"\n  },\n");
}

/// Write a list of project records with one record per line, so a changed record changes one line.
fn write_records(out: &mut impl Write, name: &str, records: &[impl Serialize]) -> Result<(), String> {
    writeln!(out, "  \"{name}\": [").map_err(|error| error.to_string())?;
    for (index, record) in records.iter().enumerate() {
        let comma = if index + 1 == records.len() { "" } else { "," };
        writeln!(out, "    {}{comma}", json(record)?).map_err(|error| error.to_string())?;
    }
    out.write_all(b"  ],\n").map_err(|error| error.to_string())?;
    Ok(())
}

/// A project document whose format tag names the release that wrote it.
trait Versioned {
    /// The newest format of this document's family that this build reads.
    const NEWEST: &'static str;
    /// The stored format tag.
    fn format(&self) -> &str;
}

impl Versioned for ProjectDocument {
    const NEWEST: &'static str = CLEARANCE_PROJECT_FORMAT;
    fn format(&self) -> &str {
        &self.format
    }
}

impl Versioned for InstancesDocument {
    const NEWEST: &'static str = CURRENT_INSTANCES_FORMAT;
    fn format(&self) -> &str {
        &self.format
    }
}

impl Versioned for SheetDocument {
    const NEWEST: &'static str = JUSTIFIED_SHEET_FORMAT;
    fn format(&self) -> &str {
        &self.format
    }
}

impl Versioned for BoardDocument {
    // The highest board format number this reader knows; the newer-format refusal compares numbers.
    const NEWEST: &'static str = REMOVAL_LIMIT_BOARD_FORMAT;
    fn format(&self) -> &str {
        &self.format
    }
}

/// Parse a required versioned document, refusing one from a newer release before any field check.
fn parse_versioned<T: serde::de::DeserializeOwned + Versioned>(documents: &Documents, path: &str) -> Result<T, String> {
    let bytes = documents.get(path).ok_or_else(|| format!("{path}: missing project document"))?;
    read_versioned(path, bytes)
}

/// Parse versioned bytes. A newer format is refused first, so neither a later release's
/// fields nor its rules are reported in its place. When the typed parse fails, only the tag is
/// read again; a document that is not newer keeps its own parse error.
fn read_versioned<T: serde::de::DeserializeOwned + Versioned>(path: &str, bytes: &[u8]) -> Result<T, String> {
    match serde_json::from_slice::<T>(bytes) {
        Ok(document) => refuse_newer_format(path, document.format(), T::NEWEST).map(|()| document),
        Err(error) => {
            refuse_newer_tag(path, bytes, T::NEWEST)?;
            Err(format!("{path}: {error}"))
        }
    }
}

/// Read only the format tag of a document that failed its full parse, refusing it when newer.
/// Unreadable JSON or a missing tag is left to the caller's own error.
fn refuse_newer_tag(path: &str, bytes: &[u8], newest: &str) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Tag {
        format: String,
    }
    match serde_json::from_slice::<Tag>(bytes) {
        Ok(tag) => refuse_newer_format(path, &tag.format, newest),
        Err(_) => Ok(()),
    }
}

/// Refuse a format tag of the same family as `newest` with a higher number, naming both.
/// Older, retired, foreign or malformed tags pass, so the caller's own checks report them.
pub(super) fn refuse_newer_format(path: &str, format: &str, newest: &str) -> Result<(), String> {
    /// Split `family/number`, or `None` when the tag has no numeric version.
    fn split(tag: &str) -> Option<(&str, u64)> {
        let (family, number) = tag.split_once('/')?;
        Some((family, number.parse().ok()?))
    }
    match (split(format), split(newest)) {
        (Some((family, found)), Some((known, readable))) if family == known && found > readable => {
            Err(format!("{path}: saved by a newer PCBCraft in format {format}; this version reads formats up to {newest}."))
        }
        _ => Ok(()),
    }
}

/// The exact `design_rules` entry the native writer adds to `project.json`; empty without rules.
/// Encoding does not check scopes against the project's catalogs.
pub(crate) fn design_rules_entry(rules: &[Arc<crate::design_rules::Rule>]) -> Result<String, String> {
    if rules.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("  \"design_rules\": {},\n", crate::design_rules::encode(rules)?))
}

/// The exact `schematic_directives` entry the native writer adds to `project.json`; empty without
/// directives. Encoding does not check targets against the project's catalogs.
pub(crate) fn schematic_directives_entry(directives: &[crate::directives::Directive]) -> Result<String, String> {
    if directives.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("  \"schematic_directives\": {},\n", json(&directives)?))
}

/// Optional `project.json` ownership flags written when a newer format takes precedence over
/// project/79 (`comments`) or project/74 (`simulation_setup`).
const COMMENTS_FLAG_FIELD: &[u8] = b"  \"comments\": true,\n";
const SIMULATION_SETUP_FLAG_FIELD: &[u8] = b"  \"simulation_setup\": true,\n";

/// Whether `project.json` writes `"comments": true` because a newer format takes precedence over project/79.
fn writes_comments_flag(p: &Project, has_sizing: bool, has_bom_parts: bool, has_variant_model_storage: bool) -> bool {
    p.owns_comments
        && (!p.decoupling.is_empty()
            || !p.rating_rules.is_empty()
            || !p.erc_waivers.is_empty()
            || has_placement_columns(p)
            || has_panels(p)
            || p.net_classes.has_hole_limits()
            || !p.schematic_matching_groups().is_empty()
            || has_sizing
            || has_bom_parts
            || !p.schematic_directives.is_empty()
            || p.net_label_clearance_nm.is_some()
            || has_variant_model_storage)
}

/// Whether `project.json` writes `"simulation_setup": true` because a newer format takes precedence over project/74.
fn writes_simulation_setup_flag(p: &Project, has_alternates: bool, has_sizing: bool, has_bom_parts: bool, has_variant_model_storage: bool) -> bool {
    (p.net_classes.has_thermal()
        || has_alternates
        || p.page_reference_settings.is_some()
        || p.owns_comments
        || !p.decoupling.is_empty()
        || !p.rating_rules.is_empty()
        || !p.erc_waivers.is_empty()
        || has_placement_columns(p)
        || has_panels(p)
        || p.net_classes.has_hole_limits()
        || !p.schematic_matching_groups().is_empty()
        || has_sizing
        || has_bom_parts
        || !p.schematic_directives.is_empty()
        || p.net_label_clearance_nm.is_some()
        || has_variant_model_storage)
        && !p.simulation_setups.is_empty()
}

/// Decimal digit count of a non-negative integer in JSON without allocating.
fn decimal_len(value: u64) -> usize {
    value.checked_ilog10().map_or(1, |digits| digits as usize + 1)
}

/// Exact bytes omitted from `project.json` when temporary empty-registry validation clears
/// `design_rules`, `schematic_directives`, `net_registry`, and (for schematic-only projects without
/// a board) `board.matching_groups`: the serialized `design_rules`, `schematic_directives`, and
/// schematic `matching_groups` fields plus any dependent `"comments": true`,
/// `"simulation_setup": true`, format-header length, or adopted `numeric_id_high_water` digit-count
/// change. The registry sizing flag and schematic directives can affect the header and ownership
/// fields. Registry records are counted separately by [`omitted_instances_bytes`].
pub(crate) fn omitted_entry_bytes(full_project: &Project, stripped_project: &Project) -> Result<usize, String> {
    let rule_bytes = if stripped_project.design_rules.is_empty() { design_rules_entry(&full_project.design_rules)?.len() } else { 0 };
    let directive_bytes =
        if stripped_project.schematic_directives.is_empty() { schematic_directives_entry(full_project.schematic_directives())?.len() } else { 0 };
    let rule_and_directive_bytes = rule_bytes.saturating_add(directive_bytes);
    let written_high_water = |project: &Project| {
        if project.layout.is_none() || project.numeric_id_high_water.is_none() {
            project.allocation_high_water()
        } else {
            project.numeric_id_high_water.unwrap_or(0)
        }
    };
    let watermark_delta = decimal_len(written_high_water(full_project)).saturating_sub(decimal_len(written_high_water(stripped_project)));
    let groups = full_project.schematic_matching_groups();
    let sizing = |p: &Project| p.net_registry.has_sizing() || p.net_classes.has_sizing();
    let full_sizing = sizing(full_project);
    let stripped_sizing = sizing(stripped_project);
    let mut bytes = BoardByteCounter::default();
    if !groups.is_empty() && stripped_project.schematic_matching_groups().is_empty() {
        write_records(&mut bytes, "matching_groups", groups)?;
    } else if full_sizing == stripped_sizing && directive_bytes == 0 {
        return Ok(rule_and_directive_bytes.saturating_add(watermark_delta));
    }
    let format_delta = project_write_format(full_project).len().saturating_sub(project_write_format(stripped_project).len());
    let variant_model_storage = full_project.has_substitute_embedded_assets();
    let has_bom_parts = full_project.components.values().any(|part| !part.bom_parts.is_empty());
    let comments_delta = if writes_comments_flag(full_project, full_sizing, has_bom_parts, variant_model_storage)
        && !writes_comments_flag(stripped_project, stripped_sizing, has_bom_parts, variant_model_storage)
    {
        COMMENTS_FLAG_FIELD.len()
    } else {
        0
    };
    let has_alternates = full_project.components.values().any(|part| !part.alternates.is_empty());
    let simulation_delta = if writes_simulation_setup_flag(full_project, has_alternates, full_sizing, has_bom_parts, variant_model_storage)
        && !writes_simulation_setup_flag(stripped_project, has_alternates, stripped_sizing, has_bom_parts, variant_model_storage)
    {
        SIMULATION_SETUP_FLAG_FIELD.len()
    } else {
        0
    };
    Ok(rule_and_directive_bytes
        .saturating_add(watermark_delta)
        .saturating_add(bytes.0)
        .saturating_add(format_delta)
        .saturating_add(comments_delta)
        .saturating_add(simulation_delta))
}

/// Shared instance-home framing tokens reused by [`DocumentsEncoder`] and [`omitted_instances_bytes`].
const OCCURRENCES_LIST_END: &[u8] = b"  ],\n";
const NET_REGISTRY_OPEN: &[u8] = b"  \"net_registry\": {\n    \"records\": [\n";
const NET_REGISTRY_PAIRS_OPEN: &[u8] = b"    ],\n    \"pairs\": [\n";
const NET_REGISTRY_BEFORE_MEMBERSHIPS: &[u8] = b"    ]\n  },\n";

/// Closing bytes written at the end of an instances document (board project) or embedded
/// `schematic_instances` block (schematic-only project).
fn instance_document_tail(has_separate_document: bool, tail: InstanceTail) -> &'static [u8] {
    match (has_separate_document, tail) {
        (true, InstanceTail::Occurrences) => b"  ]\n}\n",
        (false, InstanceTail::Occurrences) => b"    ]\n  }\n}\n",
        (true, InstanceTail::Registry) => b"    ]\n  }\n}\n",
        (false, InstanceTail::Registry) => b"    ]\n  }\n  }\n}\n",
        (true, InstanceTail::Memberships) => b"  ]\n}\n",
        (false, InstanceTail::Memberships) => b"  ]\n  }\n}\n",
        (true, InstanceTail::CompactMemberships) => b"    ]\n  }\n}\n",
        (false, InstanceTail::CompactMemberships) => b"    ]\n  }\n  }\n}\n",
    }
}

/// Exact bytes omitted from the instances home (`instances.json` for board projects, or the
/// embedded `schematic_instances` object in `project.json` for schematic-only projects) when
/// temporary empty-registry validation clears `net_registry`: the serialized `records`, optional
/// `pairs`, and exact framing/tail delta shared with [`DocumentsEncoder`]. Encoding uses only the
/// retained registry's stored records and never validates them against the temporary geometry.
pub(crate) fn omitted_instances_bytes(full_project: &Project, stripped_project: &Project) -> Result<usize, String> {
    let registry = &full_project.net_registry;
    if registry.records.is_empty() || !stripped_project.net_registry.records.is_empty() {
        return Ok(0);
    }
    let mut bytes = BoardByteCounter::default();
    bytes.write_all(NET_REGISTRY_OPEN).map_err(|error| error.to_string())?;
    let mut first = true;
    let mut record_encoding = crate::nets::RecordEncoding::default();
    for net in registry.records.iter() {
        start_record(&mut bytes, &mut first)?;
        while !record_encoding.step(&mut bytes, net)? {}
        bytes.write_all(RECORD_END).map_err(|error| error.to_string())?;
    }
    if registry.has_pairs() {
        bytes.write_all(NET_REGISTRY_PAIRS_OPEN).map_err(|error| error.to_string())?;
        let mut first_pair = true;
        for pair in registry.pairs.iter() {
            write_record(&mut bytes, &mut first_pair, pair)?;
        }
    }
    let tail_delta = if !full_project.part_group_memberships.is_empty() {
        NET_REGISTRY_BEFORE_MEMBERSHIPS.len()
    } else {
        let separate_document = full_project.board_target().is_some();
        OCCURRENCES_LIST_END.len() + instance_document_tail(separate_document, InstanceTail::Registry).len()
            - instance_document_tail(separate_document, InstanceTail::Occurrences).len()
    };
    Ok(bytes.0.saturating_add(tail_delta))
}

/// Exact byte length of the `reference_intent` field written into `board.json`; zero when empty.
/// Encoding uses only the stored intent's UUIDs and metadata and does not consult `net_registry`.
fn reference_intent_entry_bytes(intent: &crate::board::reference_intent::StoredReferenceIntent) -> Result<usize, String> {
    if intent.is_empty() {
        return Ok(0);
    }
    let mut bytes = BoardByteCounter::default();
    bytes.write_all(b"  \"reference_intent\": {\n").map_err(|error| error.to_string())?;
    let plane_end: &[u8] = if intent.intent().profiles().is_empty() && intent.reviewed_lineage().is_empty() { b"    ]\n" } else { b"    ],\n" };
    let profiles_end: &[u8] = if intent.reviewed_lineage().is_empty() { b"    ]\n" } else { b"    ],\n" };
    write_optional_rows_with_end(&mut bytes, b"    \"plane_defaults\": [\n", plane_end, intent.intent().plane_defaults())?;
    write_optional_rows_with_end(&mut bytes, b"    \"profiles\": [\n", profiles_end, intent.intent().profiles())?;
    write_optional_rows_with_end(&mut bytes, b"    \"reviewed_lineage\": [\n", b"    ]\n", intent.reviewed_lineage())?;
    bytes.write_all(b"  },\n").map_err(|error| error.to_string())?;
    Ok(bytes.0)
}

/// Exact bytes omitted from `board.json` when temporary empty-registry validation clears
/// `zones`, `pour_keepouts`, `matching_groups`, `reference_intent`, and `relations` from
/// `stripped_board`: the serialized bytes of those five fields plus any dependent header-format
/// length change (such as `pcbcraft-board/101` dropping to a two-digit format) and any dependent
/// `"pad_override_format": true` compatibility marker removed by clearing them. Encoding uses
/// only stored record data and does not consult `net_registry`.
pub(crate) fn omitted_board_bytes(full_board: &Board, stripped_board: &Board) -> Result<usize, String> {
    let mut bytes = BoardByteCounter::default();
    if let Some(relations) = &full_board.relations
        && stripped_board.relations.is_none()
    {
        bytes.write_all(b"  \"relations\": {\n    \"relations\": [\n").map_err(|error| error.to_string())?;
        let mut first = true;
        for relation in &relations.relations {
            write_record(&mut bytes, &mut first, relation)?;
        }
        bytes.write_all(b"    ]\n  },\n").map_err(|error| error.to_string())?;
    }
    if stripped_board.matching_groups.is_empty() {
        write_optional_rows_with_end(&mut bytes, b"  \"matching_groups\": [\n", LIST_END, &full_board.matching_groups)?;
    }
    if stripped_board.zones.is_empty() {
        write_optional_rows_with_end(&mut bytes, b"  \"zones\": [\n", LIST_END, &full_board.zones)?;
    }
    if stripped_board.pour_keepouts.is_empty() {
        write_optional_rows_with_end(&mut bytes, b"  \"pour_keepouts\": [\n", LIST_END, &full_board.pour_keepouts)?;
    }
    let intent_bytes = if stripped_board.reference_intent.is_empty() { reference_intent_entry_bytes(&full_board.reference_intent)? } else { 0 };
    let field_bytes = bytes.0.saturating_add(intent_bytes);
    if field_bytes == 0 {
        return Ok(0);
    }
    let (has_stitch_groups, has_via_protection, placements, drawings) = board_format_facts(stripped_board);
    let full_format = board_write_format(full_board, has_stitch_groups, has_via_protection, || placements, || drawings);
    let stripped_format = board_write_format(stripped_board, has_stitch_groups, has_via_protection, || placements, || drawings);
    let format_delta = full_format.len().saturating_sub(stripped_format.len());
    let marker_delta = if writes_pad_override_format_marker(full_board, has_stitch_groups, drawings, placements)
        && !writes_pad_override_format_marker(stripped_board, has_stitch_groups, drawings, placements)
    {
        PAD_OVERRIDE_FORMAT_MARKER.len()
    } else {
        0
    };
    Ok(field_bytes.saturating_add(format_delta).saturating_add(marker_delta))
}

/// Apply the native writer's per-document and folder-total limits to `documents` plus bytes
/// omitted from `project.json` (`omitted_entry`), from the instances home (`omitted_instances`,
/// which is `instances.json` for board projects or `project.json` for schematic-only projects),
/// and, when a board document is present, from `board.json` (`omitted_board`). Model assets count
/// against their own total, as in [`check_documents`].
pub(crate) fn check_omitted_document_bytes(
    documents: &Documents,
    omitted_entry: usize,
    omitted_instances: Option<(&str, usize)>,
    omitted_board: Option<(&str, usize)>,
) -> Result<(), String> {
    let mut entry_extra = omitted_entry;
    let mut extra_total = omitted_entry;
    let mut check_extra = |target: Option<(&str, usize)>| -> Result<(), String> {
        let Some((path, extra)) = target else { return Ok(()) };
        if extra == 0 {
            return Ok(());
        }
        if path == ENTRY_POINT {
            entry_extra = entry_extra.saturating_add(extra);
            extra_total = extra_total.saturating_add(extra);
            return Ok(());
        }
        let Some(document) = documents.get(path) else {
            return Ok(());
        };
        crate::limits::check("document_bytes", MAX_DOCUMENT_BYTES, document.len().saturating_add(extra))
            .map_err(|error| format!("{path}: {error}"))?;
        extra_total = extra_total.saturating_add(extra);
        Ok(())
    };
    check_extra(omitted_instances)?;
    check_extra(omitted_board)?;
    let entry = documents.get(ENTRY_POINT).map_or(0, Vec::len);
    crate::limits::check("document_bytes", MAX_DOCUMENT_BYTES, entry.saturating_add(entry_extra))
        .map_err(|error| format!("{ENTRY_POINT}: {error}"))?;
    let models = super::assets::model_bytes(documents.iter().map(|(path, bytes)| (path.as_str(), bytes.len())));
    let total = documents.values().map(Vec::len).sum::<usize>() - models;
    if total.saturating_add(extra_total) > MAX_DOCUMENTS_BYTES {
        return Err("project exceeds the document count or total size limit".to_owned());
    }
    Ok(())
}

/// Apply the native writer's project-document and folder-total limits to `documents` plus
/// `omitted` bytes that a disposable encoding left out of `project.json` but the saved folder
/// writes there. Model assets count against their own total, as in [`check_documents`].
#[cfg(test)]
pub(crate) fn check_omitted_entry_bytes(documents: &Documents, omitted: usize) -> Result<(), String> {
    check_omitted_document_bytes(documents, omitted, None, None)
}

/// Encode `project` as [`encode_documents`] does and apply [`check_omitted_document_bytes`] with
/// `omitted_entry` bytes omitted from `project.json`, `omitted_instances` bytes omitted from the
/// instances home, and `omitted_board` bytes omitted from `board.json`. Like Save, the encoding
/// restarts at most once with compact memberships; see [`DocumentsEncoder::finish_with_omitted_bytes`].
pub(crate) fn encode_documents_with_omitted_bytes(
    project: Arc<Project>,
    omitted_entry: usize,
    omitted_instances: usize,
    omitted_board: usize,
) -> Result<Documents, String> {
    DocumentsEncoder::new(project).finish_with_omitted_bytes(omitted_entry, omitted_instances, omitted_board)
}

/// Encode the folder's complete logical contents; filesystem publication is a separate operation.
pub fn encode_documents(project: Arc<Project>) -> Result<Documents, String> {
    let mut encoder = DocumentsEncoder::new(project);
    loop {
        if let Some(documents) = encoder.step(256)? {
            return Ok(documents);
        }
    }
}

/// Preflight the native folder writer's exact limits on an already validated edit candidate.
/// Reuses an exact retained net-records proof instead of revalidating unchanged net records,
/// while falling back to full registry validation when no proof is present.
pub(crate) fn check_documents_size(project: Arc<Project>) -> Result<(), String> {
    let mut encoder = DocumentsEncoder::size_preflight(project);
    loop {
        if encoder.step(256)?.is_some() {
            return Ok(());
        }
    }
}

/// Native capacity available to pair rows in one already encodable folder representation.
/// Changing whether there are pairs changes the native headers and requires a fresh probe.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PairDocumentBudget {
    pub(crate) has_pairs: bool,
    pub(crate) pair_rows: usize,
}

/// Additional bytes around a compact JSON row in the native folder writer.
pub(crate) fn document_row_framing_bytes(first: bool) -> usize {
    RECORD_INDENT.len() + RECORD_END.len() + if first { 0 } else { RECORD_SEPARATOR.len() }
}

/// Reuse the ordinary folder writer and its compact-membership fallback incrementally.
/// The encoded documents are temporary and never enter project history or the session cache.
pub(crate) struct PairDocumentProbe {
    home: String,
    has_pairs: bool,
    row_bytes: usize,
    encoder: DocumentsEncoder,
    finished: Option<(PairDocumentBudget, Documents)>,
}

impl PairDocumentProbe {
    /// Retain an exact pair-only candidate after the registry row and compact size checks.
    pub(crate) fn new(project: Arc<Project>, row_bytes: usize) -> Self {
        let home = project.instances_document_path().unwrap_or_else(|| ENTRY_POINT.into());
        let has_pairs = project.net_registry.has_pairs();
        let mut encoder = DocumentsEncoder::new(project);
        encoder.registry_check = RegistryCheck::RequireProof;
        Self { home, has_pairs, row_bytes, encoder, finished: None }
    }

    /// Completed native writer units, including work in a discarded legacy envelope.
    pub(crate) fn work_done(&self) -> usize {
        self.encoder.work_done
    }

    /// Count headroom after the native writer completes and release temporary document buffers
    /// piecemeal, rather than dropping the entire project's output in a single successful poll.
    pub(crate) fn step(&mut self, records: usize) -> Result<Option<PairDocumentBudget>, crate::CommandError> {
        if let Some((budget, documents)) = &mut self.finished {
            for _ in 0..records {
                self.encoder.work_done += 1;
                if documents.pop_first().is_none() {
                    return Ok(Some(*budget));
                }
            }
            return Ok(None);
        }
        match self.encoder.step(records) {
            Ok(None) => Ok(None),
            Ok(Some(documents)) => {
                let bytes = documents.get(&self.home).ok_or_else(|| crate::CommandError::InvalidParams("Missing encoded pair document.".into()))?;
                let file_headroom = MAX_DOCUMENT_BYTES - bytes.len();
                let folder_headroom = MAX_DOCUMENTS_BYTES - self.encoder.folder_bytes;
                let budget = PairDocumentBudget { has_pairs: self.has_pairs, pair_rows: self.row_bytes + file_headroom.min(folder_headroom) };
                self.finished = Some((budget, documents));
                Ok(None)
            }
            Err(error) if self.encoder.size_limit_exceeded => Err(crate::CommandError::CapExceeded(error)),
            Err(error) => Err(crate::CommandError::InvalidParams(error)),
        }
    }
}

/// Build historical test input from a current encoding and the requested legacy header.
/// Only fields that the source snapshot has not adopted are removed. Tests that supply
/// a mismatched feature/header combination still exercise the real reader's refusals.
#[cfg(test)]
pub(crate) fn historical_documents(project: Arc<Project>, format: &str) -> Documents {
    let mut documents = encode_documents(project.clone()).unwrap();
    let mut entry: serde_json::Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
    entry["format"] = serde_json::json!(format);
    if !project.has_sheet_occurrences() {
        if let Some(instances) = project_instances_path(&documents[ENTRY_POINT]).unwrap() {
            documents.remove(&instances).unwrap();
        }
        entry.as_object_mut().unwrap().remove("schematic_instances");
    }
    if project.numeric_id_high_water.is_none() {
        entry.as_object_mut().unwrap().remove("numeric_id_high_water");
    }
    if project.layout.is_none() {
        if let Some(path) = project_board_path(&documents[ENTRY_POINT]).unwrap() {
            let board = documents.remove(&path).unwrap();
            documents.insert("board.json".into(), board);
        }
        entry.as_object_mut().unwrap().remove("layout_root");
        if let Some(registrations) = project.board.ownership.records() {
            entry["boards"] = serde_json::json!(registrations);
        } else {
            entry.as_object_mut().unwrap().remove("boards");
        }
    }
    documents.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    documents
}

/// The last list written into an instance home, which decides its closing bytes.
#[derive(Clone, Copy)]
enum InstanceTail {
    Occurrences,
    Registry,
    Memberships,
    CompactMemberships,
}

/// Facts selected before opening the native project header; scan their owning rows once.
#[derive(Default)]
struct ProjectHeaderFacts {
    part_validation: crate::part_instances::storage::PartValidation,
    has_bindings: bool,
    has_numbers: bool,
    missing_numbers: bool,
    has_pinned_models: bool,
    has_source_settings: bool,
    has_variable_names: bool,
    has_alternates: bool,
    has_bom_parts: bool,
    /// A net or net class carries a current or temperature-rise target.
    has_sizing: bool,
    /// Embedded STEP bytes are retained solely by assembly-variant substitutions.
    has_variant_model_storage: bool,
    marker_count: usize,
}

/// How `DocumentsEncoder` validates the net registry before writing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RegistryCheck {
    /// Ordinary Save always runs full metered net-registry validation.
    Full,
    /// Pair capacity probes require an exact retained records proof and refuse unproven inputs.
    RequireProof,
    /// Preflight size checks for already-validated edits reuse an exact retained records proof
    /// and fall back to full validation when no proof is present.
    ReuseProof,
}

impl RegistryCheck {
    /// Whether this preflight may reuse an exact retained net-records proof instead of revalidating.
    fn reuses_proof(self, project: &Project) -> bool {
        self == Self::ReuseProof && !project.net_registry.records.is_empty() && project.net_registry.require_records_proof(project).is_ok()
    }
}

/// Incremental split-document writer. Each step bounds work by editable records so browser
/// downloads can yield between frames, without constructing a legacy monolithic document.
pub struct DocumentsEncoder {
    project: Arc<Project>,
    /// Only bodies in definitions actually written may keep an imported model alive.
    footprint_steps: BTreeSet<String>,
    /// The model assets embedded records verify, found when the asset phase starts.
    embedded_models: Option<BTreeSet<(String, usize)>>,
    documents: Documents,
    bytes: Vec<u8>,
    work_done: usize,
    folder_bytes: usize,
    /// Size preflights keep asset paths for counting but borrow their bytes from the snapshot.
    borrow_assets: bool,
    document_cursor: Option<String>,
    phase: u8,
    /// The next schematic matching group the project document writes in [`SCHEMATIC_GROUPS`].
    schematic_group: usize,
    sheet_cursor: usize,
    cursor: u64,
    first: bool,
    definitions: BTreeMap<(String, String, u32), Arc<crate::schematic::SymbolDefinition>>,
    footprint_definitions: BTreeMap<crate::board::definition::Key, Arc<crate::board::definition::FootprintDefinition>>,
    instance_records: Option<crate::instances::Instances>,
    membership_catalog_ids: BTreeSet<uuid::Uuid>,
    membership_groups: BTreeSet<uuid::Uuid>,
    membership_dictionary: Vec<uuid::Uuid>,
    membership_index: usize,
    use_compact_memberships: bool,
    size_limit_exceeded: bool,
    registry_check: RegistryCheck,
    header: ProjectHeaderFacts,
    sheet_has_parent_pin: bool,
    sheet_wire_index: BTreeMap<u64, usize>,
    live_generated_legs: Vec<usize>,
    board_checks: BoardChecks,
    baseline_encoding: crate::board::update::BaselineEncoding,
    net_record_encoding: crate::nets::RecordEncoding,
    registry_validation: crate::nets::RegistryValidation,
    dependency_encoding: crate::part_instances::storage::DependencyEncoding,
    /// The last variant substitute whose pinned records are stored (variant index, ordinal).
    substitute_cursor: Option<(usize, u64)>,
    /// The next decoupling tie to write in the `DECOUPLING_TIES` phase.
    decoupling_tie: usize,
    profile_validation: crate::board::assembly_profile::CatalogValidation,
    profile_encoding: crate::board::assembly_profile::CatalogEncoding,
    board_rows: BoardRows,
    /// Completed output, including buffers transferred into the document map.
    metered_bytes: usize,
    authored_lists: AuthoredListSteps,
}

/// Identical shared pins are reusable, but one immutable address cannot discard a different body.
fn collect_definition<T: PartialEq>(
    definitions: &mut BTreeMap<crate::board::definition::Key, Arc<T>>,
    key: crate::board::definition::Key,
    definition: &Arc<T>,
    kind: &str,
) -> Result<(), String> {
    if definitions.get(&key).is_some_and(|existing| !Arc::ptr_eq(existing, definition) && existing != definition) {
        return Err(format!("Conflicting pinned {kind} {}/{}.r{} during save", key.0, key.1, key.2));
    }
    definitions.insert(key, definition.clone());
    Ok(())
}

impl DocumentsEncoder {
    /// Retain the immutable save snapshot without walking its contents in the input handler.
    pub fn new(project: Arc<Project>) -> Self {
        let use_compact_memberships = project.prefer_compact_part_groups && !project.part_group_memberships.is_empty();
        Self {
            project,
            footprint_steps: BTreeSet::new(),
            embedded_models: None,
            documents: Documents::new(),
            bytes: Vec::new(),
            work_done: 0,
            folder_bytes: 0,
            borrow_assets: false,
            document_cursor: None,
            phase: 26,
            sheet_cursor: 0,
            cursor: 0,
            first: true,
            definitions: BTreeMap::new(),
            footprint_definitions: BTreeMap::new(),
            instance_records: None,
            membership_catalog_ids: BTreeSet::new(),
            membership_groups: BTreeSet::new(),
            membership_dictionary: Vec::new(),
            membership_index: 0,
            use_compact_memberships,
            size_limit_exceeded: false,
            registry_check: RegistryCheck::Full,
            header: ProjectHeaderFacts::default(),
            sheet_has_parent_pin: false,
            sheet_wire_index: BTreeMap::new(),
            live_generated_legs: Vec::new(),
            board_checks: BoardChecks::default(),
            baseline_encoding: crate::board::update::BaselineEncoding::default(),
            net_record_encoding: crate::nets::RecordEncoding::default(),
            registry_validation: crate::nets::RegistryValidation::default(),
            dependency_encoding: crate::part_instances::storage::DependencyEncoding::default(),
            substitute_cursor: None,
            decoupling_tie: 0,
            schematic_group: 0,
            profile_validation: crate::board::assembly_profile::CatalogValidation::default(),
            profile_encoding: crate::board::assembly_profile::CatalogEncoding::default(),
            board_rows: BoardRows::default(),
            metered_bytes: 0,
            authored_lists: AuthoredListSteps::default(),
        }
    }

    /// Advance one encoder record and report the bytes serialized in that step so cooperative
    /// callers can meter work by actual encoded size without altering the save format.
    pub(crate) fn step_metered(&mut self) -> Result<(bool, usize), String> {
        let before = self.metered_bytes.saturating_add(self.bytes.len());
        let finished = self.step(1)?.is_some();
        let after = self.metered_bytes.saturating_add(self.bytes.len());
        Ok((finished, after.saturating_sub(before)))
    }

    /// Validate a candidate with full registry checks but no copies of retained payloads.
    /// The resulting placeholder documents must not be written to disk.
    pub(crate) fn validate_save(project: Arc<Project>) -> Self {
        Self { borrow_assets: true, ..Self::new(project) }
    }

    pub(crate) fn size_preflight(project: Arc<Project>) -> Self {
        Self { registry_check: RegistryCheck::ReuseProof, borrow_assets: true, ..Self::new(project) }
    }

    /// Advance at most `records` row, nested-row or phase-transition units. The board header
    /// includes its independently bounded stackup; large accepted nets and history lists yield
    /// between their members rather than counting their entire collection as a single unit.
    /// An expanded membership home that exceeds a byte limit restarts once using
    /// compact membership records. Only disposable encoding state changes; no project edit or Save refusal is
    /// introduced. Legacy layout metadata is adopted on the save snapshot before writing.
    pub fn step(&mut self, records: usize) -> Result<Option<Documents>, String> {
        match self.step_records(records, MAX_DOCUMENT_BYTES) {
            Err(_) if self.size_limit_exceeded && self.can_restart_compact() => {
                self.restart_compact();
                Ok(None)
            }
            result => result,
        }
    }

    /// Whether this encoding uses expanded memberships and so still has its one compact restart.
    fn can_restart_compact(&self) -> bool {
        !self.use_compact_memberships && !self.project.part_group_memberships.is_empty()
    }

    /// Start the same encoding again with compact membership records, keeping the work count
    /// and the registry and asset modes.
    fn restart_compact(&mut self) {
        let project = self.project.clone();
        let registry_check = self.registry_check;
        let borrow_assets = self.borrow_assets;
        let work_done = self.work_done;
        *self = Self::new(project);
        self.work_done = work_done;
        self.registry_check = registry_check;
        self.borrow_assets = borrow_assets;
        self.use_compact_memberships = true;
    }

    /// Finish the encoding and apply [`check_omitted_document_bytes`] with `omitted_entry` bytes
    /// left out of `project.json`, `omitted_instances` bytes left out of the instances home
    /// (`instances.json` for board projects or `project.json` for schematic-only projects), and
    /// `omitted_board` bytes left out of `board.json`. Resolve both instances and board paths after
    /// [`Self::step`] finishes so legacy flat-board projects that adopt board folders and sheet
    /// occurrences during encoding check the emitted destination paths. When omitted bytes overflow
    /// a limit, an expanded membership encoding restarts with compact memberships, as Save does
    /// when they overflow its own encoding. The restart happens at most once in total: an encoding
    /// that is already compact, because the project prefers it or because the encoder restarted on
    /// its own, is refused without being encoded again.
    pub(crate) fn finish_with_omitted_bytes(
        &mut self,
        omitted_entry: usize,
        omitted_instances: usize,
        omitted_board: usize,
    ) -> Result<Documents, String> {
        loop {
            let Some(documents) = self.step(256)? else { continue };
            let instances_path = self.project.instances_document_path();
            let instances = (omitted_instances > 0).then(|| (instances_path.as_deref().unwrap_or(ENTRY_POINT), omitted_instances));
            let board_path = self.project.board_document_path();
            let board = board_path.as_deref().map(|path| (path, omitted_board));
            match check_omitted_document_bytes(&documents, omitted_entry, instances, board) {
                Err(_) if self.can_restart_compact() => self.restart_compact(),
                result => return result.map(|()| documents),
            }
        }
    }

    /// Finish the encoding with `omitted` bytes left out of `project.json` only.
    #[cfg(test)]
    pub(crate) fn finish_with_omitted_entry_bytes(&mut self, omitted: usize) -> Result<Documents, String> {
        self.finish_with_omitted_bytes(omitted, 0, 0)
    }

    /// Completed encoding units, including work in a discarded expanded encoding.
    #[cfg(test)]
    pub(crate) fn work_done(&self) -> usize {
        self.work_done
    }

    /// Number of grouped rows checked before writing the first component.
    #[cfg(test)]
    pub(crate) fn grouped_rows_checked(&self) -> Option<usize> {
        (self.phase == 21).then_some(self.cursor as usize)
    }

    /// Progress of bounded generated-leg matching while phases 23..=25 run on a sheet:
    /// `(phase, cursor, wires_indexed, live_legs_matched)`.
    #[cfg(test)]
    pub(crate) fn generated_leg_scan_progress(&self) -> Option<(u8, usize, usize, usize)> {
        matches!(self.phase, 23..=25).then_some((self.phase, self.cursor as usize, self.sheet_wire_index.len(), self.live_generated_legs.len()))
    }

    /// Current net-registry validation stage while phase 39 validates records and meters bytes.
    #[cfg(test)]
    pub(crate) fn registry_validation_stage(&self) -> Option<&'static str> {
        (self.phase == 39).then(|| self.registry_validation.stage())
    }

    /// Cumulative `(tracks, vias)` emitted, retained after the board-row phase and Save completion.
    #[cfg(test)]
    pub(crate) fn board_copper_progress(&self) -> (usize, usize) {
        let board = &self.project.board;
        match self.board_rows.phase {
            0..=5 => (0, 0),
            6 => (self.board_rows.index.saturating_sub(1), 0),
            7 => (board.tracks.len(), self.board_rows.index.saturating_sub(1)),
            _ => (board.tracks.len(), board.vias.len()),
        }
    }

    /// Number of free text notes emitted while streaming the optional sheet `texts` array.
    #[cfg(test)]
    pub(crate) fn sheet_text_progress(&self) -> Option<usize> {
        (self.phase == SHEET_TEXTS).then_some(self.cursor as usize)
    }

    /// Whether phase 31 is mid-way through checking pinned footprint definitions for pad stacks.
    #[cfg(test)]
    pub(crate) fn checking_board_definitions(&self) -> bool {
        self.phase == 31 && self.board_checks.phase == 7 && self.board_checks.definition_cursor.is_some()
    }

    /// Number of board vias checked for copper identities and stitch groups in phase 31.
    #[cfg(test)]
    pub(crate) fn board_via_checks_progress(&self) -> Option<usize> {
        (self.phase == 31 && self.board_checks.phase == 3).then_some(self.board_checks.index)
    }

    /// Number of board footprints checked for pad stacks and write-format selection in phase 31.
    #[cfg(test)]
    pub(crate) fn board_footprint_checks_progress(&self) -> Option<usize> {
        (self.phase == 31 && self.board_checks.phase == 8).then_some(self.board_checks.index)
    }

    /// Number of board drawings checked for curved write-format selection in phase 31.
    #[cfg(test)]
    pub(crate) fn board_drawing_checks_progress(&self) -> Option<usize> {
        (self.phase == 31 && self.board_checks.phase == BOARD_DRAWING_CHECK_PHASE).then_some(self.board_checks.index)
    }

    /// Index of the next schematic matching group while the project document writes them.
    #[cfg(test)]
    pub(crate) fn schematic_group_progress(&self) -> Option<usize> {
        (self.phase == SCHEMATIC_GROUPS).then_some(self.schematic_group)
    }

    /// Write the project fields after the decoupling record. Schematic matching groups follow
    /// one per step in [`SCHEMATIC_GROUPS`]; without any, the remaining fields are written at once.
    fn finish_project_fields(&mut self) -> Result<(), String> {
        let p = &self.project;
        if !p.rating_rules.is_empty() {
            write_records(&mut self.bytes, "rating_rules", &p.rating_rules)?;
        }
        if !p.erc_waivers.is_empty() {
            write_records(&mut self.bytes, "erc_waivers", &p.erc_waivers)?;
        }
        if p.schematic_matching_groups().is_empty() {
            return self.finish_after_groups();
        }
        self.bytes.extend_from_slice(b"  \"matching_groups\": [\n");
        self.schematic_group = 0;
        self.phase = SCHEMATIC_GROUPS;
        Ok(())
    }

    /// Write one schematic matching group as [`write_records`] lays it out, or close the list and
    /// write the remaining project fields once all are written.
    fn step_schematic_group(&mut self) -> Result<(), String> {
        let groups = self.project.schematic_matching_groups();
        let Some(group) = groups.get(self.schematic_group) else {
            self.bytes.extend_from_slice(b"  ],\n");
            return self.finish_after_groups();
        };
        let comma = if self.schematic_group + 1 == groups.len() { "" } else { "," };
        writeln!(self.bytes, "    {}{comma}", json(group)?).map_err(|error| error.to_string())?;
        self.schematic_group += 1;
        Ok(())
    }

    /// Write the project fields after the matching groups, open the components list and continue
    /// with the variant substitutes.
    fn finish_after_groups(&mut self) -> Result<(), String> {
        let p = &self.project;
        let sheets = p
            .sheets
            .iter()
            .map(|sheet| SheetReference { id: sheet.sheet_id, name: sheet.sheet_name.clone(), file: format!("sheets/{}.json", sheet.sheet_id) })
            .collect::<Vec<_>>();
        // /75, /76 and /78 to /92 own the setup document only through this flag; /74 owns it implicitly.
        if writes_simulation_setup_flag(
            p,
            self.header.has_alternates,
            self.header.has_sizing,
            self.header.has_bom_parts,
            self.header.has_variant_model_storage,
        ) {
            self.bytes.extend_from_slice(SIMULATION_SETUP_FLAG_FIELD);
        }
        write_parameters(&mut self.bytes, &p.parameters)?;
        write!(self.bytes, "  \"sheets\": {},\n  \"components\": [\n", json(&sheets)?).map_err(|e| e.to_string())?;
        self.substitute_cursor = None;
        self.phase = VARIANT_SUBSTITUTES;
        Ok(())
    }

    /// Advance within the caller's record budget, checking the active buffer against the document byte limit.
    fn step_records(&mut self, records: usize, document_byte_limit: usize) -> Result<Option<Documents>, String> {
        for _ in 0..records {
            self.work_done += 1;
            match self.phase {
                26 => {
                    let p = &self.project;
                    if let Some((&id, part)) = p.components.range((std::ops::Bound::Excluded(self.cursor), std::ops::Bound::Unbounded)).next() {
                        self.header.part_validation.row(p, part)?;
                        self.header.has_pinned_models |= part.part.as_ref().is_some_and(|selection| !selection.resolved.models.is_empty());
                        self.header.has_source_settings |= part.simulation_source.is_some();
                        self.header.has_alternates |= !part.alternates.is_empty();
                        self.header.has_bom_parts |= !part.bom_parts.is_empty();
                        self.header.has_variable_names |= part.definition.power_terminal().is_some() && part.value().contains("${");
                        if !crate::no_connect::valid_terminal_markers(part) {
                            return Err("No-connect intent exceeds its terminal or project limits.".into());
                        }
                        self.header.marker_count += part.no_connects.len();
                        if self.header.marker_count > crate::no_connect::MAX_MARKERS {
                            return Err("No-connect intent exceeds its terminal or project limits.".into());
                        }
                        self.cursor = id;
                    } else {
                        // Package choices add no header fact; continue with the registry scan.
                        self.next();
                        self.phase = 28;
                    }
                }
                28 => {
                    if let Some(row) = self.project.net_registry.records.get(self.cursor as usize) {
                        self.header.has_bindings |= !row.class_bindings.is_empty();
                        self.header.has_numbers |= row.generated_number.is_some();
                        self.header.missing_numbers |= row.generated_number.is_none();
                        self.header.has_sizing |= row.authored_intent.has_sizing();
                        self.cursor += 1;
                    } else {
                        self.next();
                    }
                }
                29 => {
                    if let Some(sheet) = self.project.sheets.get(self.sheet_cursor) {
                        if let Some(&id) = sheet.no_connect_ends.range((std::ops::Bound::Excluded(self.cursor), std::ops::Bound::Unbounded)).next() {
                            self.header.marker_count += 1;
                            if self.header.marker_count > crate::no_connect::MAX_MARKERS || !sheet.junctions.contains_key(&id) {
                                return Err("No-connect intent exceeds its terminal or project limits.".into());
                            }
                            self.cursor = id;
                        } else {
                            self.sheet_cursor += 1;
                            self.cursor = 0;
                        }
                    } else {
                        self.sheet_cursor = 0;
                        self.cursor = 0;
                        self.phase = VARIABLE_NET_NAMES;
                    }
                }
                VARIABLE_NET_NAMES => {
                    // Inspect one scalar label per record budget; never rescan prior rows.
                    if self.header.has_variable_names {
                        self.sheet_cursor = 0;
                        self.cursor = 0;
                        self.phase = 36;
                    } else if let Some(sheet) = self.project.sheets.get(self.sheet_cursor) {
                        let index = self.cursor as usize;
                        if let Some(label) = sheet.net_labels.get(index) {
                            self.header.has_variable_names |= label.style.contact() && label.name.contains("${");
                            self.cursor += 1;
                        } else if let Some(label) = sheet.labels.get(index - sheet.net_labels.len()) {
                            self.header.has_variable_names |= label.name.contains("${");
                            self.cursor += 1;
                        } else {
                            self.sheet_cursor += 1;
                            self.cursor = 0;
                        }
                    } else {
                        self.sheet_cursor = 0;
                        self.cursor = 0;
                        self.phase = 36;
                    }
                }
                36 => {
                    let p = &self.project;
                    if self.profile_validation.step(&p.assembly_profiles, &p.board.assembly_profiles)? {
                        if self.registry_check != RegistryCheck::RequireProof
                            && !self.registry_check.reuses_proof(p)
                            && p.has_sheet_occurrences()
                            && !p.net_registry.records.is_empty()
                        {
                            let records = p.occurrence_instances();
                            Project::clone(p).install_sheet_instances(records.clone())?;
                            self.instance_records = Some(records);
                            self.phase = 39;
                        } else {
                            self.phase = 0;
                        }
                    }
                }
                39 => {
                    let p = &self.project;
                    if self.registry_validation.step(&p.net_registry, p)? {
                        self.phase = 0;
                    }
                }
                0 => {
                    if self.project.layout.is_none() || self.project.numeric_id_high_water.is_none() {
                        let root = self.project.layout_root().unwrap_or(".");
                        self.project = Arc::new(self.project.with_board_folders(root)?);
                    }
                    if !self.project.has_sheet_occurrences() {
                        self.project = Arc::new(self.project.with_sheet_occurrences()?);
                    }
                    let p = &self.project;
                    if self.instance_records.is_none() {
                        let records = p.occurrence_instances();
                        Project::clone(p).install_sheet_instances(records.clone())?;
                        self.instance_records = Some(records);
                        if self.registry_check == RegistryCheck::RequireProof {
                            // The pair job already checked its relationship rows and registry size in batches.
                            // The immutable records proof replaces a second topology/intent validation.
                            p.net_registry.require_records_proof(p)?;
                        } else if !self.registry_check.reuses_proof(p) && (!p.net_registry.records.is_empty() || p.net_registry.has_pairs()) {
                            // Validate a registry adopted by this save in metered steps; phase 39 returns here.
                            self.phase = 39;
                            continue;
                        }
                    }
                    if !p.schematic_packages.assignments.is_empty() && p.board_target().is_some() {
                        return Err("Schematic package choices require a project without a board.".into());
                    }
                    p.net_classes.validate()?;
                    let has_classes = !p.net_classes.definitions.is_empty();
                    if self.header.has_bindings && !has_classes {
                        return Err("Net class assignments require their class catalog.".into());
                    }
                    p.part_groups.validate()?;
                    let has_part_groups = !p.part_groups.groups.is_empty();
                    if !p.part_group_memberships.is_empty() && !has_part_groups {
                        return Err("Part-group memberships require their group catalog.".into());
                    }
                    if self.header.has_numbers && self.header.missing_numbers {
                        return Err("Numbered net registries require a number on every record.".into());
                    }
                    let has_profiles = !p.assembly_profiles.is_empty();
                    crate::design_rules::validate(p, &p.design_rules)?;
                    let has_rules = !p.design_rules.is_empty();
                    crate::directives::validate(p, p.schematic_directives())?;
                    let recipes = p.output_recipes();
                    crate::board::output_recipe::validate_recipes(recipes, p.board_target().map(|target| target.board))?;
                    if p.pin_function_count() > crate::pin_functions::MAX_CHOICES {
                        return Err("Alternate pin function selection limit reached.".into());
                    }
                    let layout = p.layout.as_ref().ok_or("missing project layout")?;
                    let records = p
                        .boards()
                        .map(|board| {
                            Ok(FolderReference {
                                id: board.target.board,
                                name: board.name().into(),
                                folder: layout.folder.clone().ok_or("missing board folder")?,
                            })
                        })
                        .collect::<Result<Vec<_>, String>>()?;
                    if !p.local_library.is_empty() {
                        for fp in p.local_library.footprints() {
                            let fp = fp?;
                            super::assets::check_references(&fp, &p.asset_payloads)?;
                            self.footprint_steps.extend(super::assets::footprint_steps(&fp).cloned());
                        }
                        let bytes = p.local_library.encode()?;
                        self.metered_bytes = self.metered_bytes.saturating_add(bytes.len());
                        self.documents.insert(LOCAL_LIBRARY_PATH.into(), bytes);
                    }
                    if !p.lifecycle.is_empty() {
                        let bytes = p.lifecycle.encode()?;
                        self.metered_bytes = self.metered_bytes.saturating_add(bytes.len());
                        self.documents.insert(LIFECYCLE_PATH.into(), bytes);
                    }
                    crate::board::assembly::variants::validate(p.assembly_variants())?;
                    for variant in p.assembly_variants() {
                        let bytes = variant.encode()?;
                        self.metered_bytes = self.metered_bytes.saturating_add(bytes.len());
                        self.documents.insert(variant_path(variant.id), bytes);
                    }
                    self.header.has_pinned_models |= substitutes_pin_models(p);
                    if !p.simulation_setups.is_empty() {
                        p.validate_simulation_setups()?;
                        let bytes = serde_json::to_vec_pretty(&SimulationSetupDocument {
                            format: SIMULATION_SETUP_FORMAT.into(),
                            sheets: p.simulation_setups.as_ref().clone(),
                        })
                        .map_err(|error| error.to_string())?;
                        self.metered_bytes = self.metered_bytes.saturating_add(bytes.len());
                        self.documents.insert(SIMULATION_SETUP_PATH.into(), bytes);
                    }
                    self.header.has_sizing |= p.net_classes.has_sizing();
                    self.header.has_variant_model_storage = p.has_substitute_embedded_assets();
                    let format = project_write_format_for(&EnvelopeNeeds {
                        variants: !p.assembly_variants().is_empty(),
                        pinned_models: self.header.has_pinned_models,
                        source_settings: self.header.has_source_settings,
                        model_storage: !p.model_storage.is_default(),
                        variable_names: self.header.has_variable_names,
                        simulation_setup: !p.simulation_setups.is_empty(),
                        class_thermal: p.net_classes.has_thermal(),
                        class_hole_limits: p.net_classes.has_hole_limits(),
                        alternates: self.header.has_alternates,
                        page_references: p.page_reference_settings.is_some(),
                        comments: p.owns_comments,
                        decoupling: !p.decoupling.is_empty(),
                        rating_rules: !p.rating_rules.is_empty(),
                        erc_waivers: !p.erc_waivers.is_empty(),
                        placement_columns: has_placement_columns(p),
                        panels: has_panels(p),
                        matching_groups: !p.schematic_matching_groups().is_empty(),
                        sizing: self.header.has_sizing,
                        bom_parts: self.header.has_bom_parts,
                        label_clearance: p.net_label_clearance_nm.is_some(),
                        schematic_directives: !p.schematic_directives().is_empty(),
                        variant_model_storage: self.header.has_variant_model_storage,
                    });
                    for (id, bytes) in crate::review_comments::encoded(p.review_comments())? {
                        self.metered_bytes = self.metered_bytes.saturating_add(bytes.len());
                        self.documents.insert(comment_path(id), bytes);
                    }
                    write!(self.bytes, "{{\n  \"format\": \"{format}\",\n  \"id\": \"{}\",\n  \"name\": {},\n", p.id, json(&p.name)?)
                        .map_err(|e| e.to_string())?;
                    let high_water = p.numeric_id_high_water.ok_or("missing numeric ID watermark")?;
                    writeln!(self.bytes, "  \"numeric_id_high_water\": {high_water},").map_err(|e| e.to_string())?;
                    writeln!(self.bytes, "  \"layout_root\": {},", json(&layout.root)?).map_err(|e| e.to_string())?;
                    writeln!(self.bytes, "  \"boards\": {},", json(&records)?).map_err(|e| e.to_string())?;
                    if has_classes {
                        // At most 256 bounded definitions, each on its own line for Git diffs.
                        // The oldest catalog format that expresses the clearances and thermal settings.
                        let format = p.net_classes.content_format();
                        writeln!(self.bytes, "  \"net_classes\": {{\n    \"format\": \"{format}\",\n    \"definitions\": [")
                            .map_err(|e| e.to_string())?;
                        for (index, class) in p.net_classes.definitions.iter().enumerate() {
                            let comma = if index + 1 == p.net_classes.definitions.len() { "" } else { "," };
                            writeln!(self.bytes, "      {}{comma}", json(class)?).map_err(|e| e.to_string())?;
                        }
                        self.bytes.extend_from_slice(b"    ]\n  },\n");
                    }
                    if has_rules {
                        // One rule per line in identity order, like the class catalog.
                        self.bytes.extend_from_slice(design_rules_entry(&p.design_rules)?.as_bytes());
                    }
                    if !p.schematic_directives().is_empty() {
                        self.bytes.extend_from_slice(schematic_directives_entry(p.schematic_directives())?.as_bytes());
                    }
                    if has_part_groups {
                        // Same bounded one-entry-per-line layout as the net-class catalog.
                        writeln!(self.bytes, "  \"part_groups\": {{\n    \"format\": \"{}\",\n    \"groups\": [", crate::part_groups::FORMAT)
                            .map_err(|e| e.to_string())?;
                        for (index, group) in p.part_groups.groups.iter().enumerate() {
                            let comma = if index + 1 == p.part_groups.groups.len() { "" } else { "," };
                            writeln!(self.bytes, "      {}{comma}", json(group)?).map_err(|e| e.to_string())?;
                        }
                        self.bytes.extend_from_slice(b"    ]\n  },\n");
                    }
                    if has_profiles {
                        self.bytes.extend_from_slice(b"  \"assembly_profiles\": ");
                        self.phase = 37;
                    } else {
                        self.phase = 38;
                    }
                }
                37 => {
                    if self.profile_encoding.step(&mut self.bytes, &self.project.assembly_profiles)? {
                        self.bytes.extend_from_slice(b",\n");
                        self.phase = 38;
                    }
                }
                38 => {
                    let p = &self.project;
                    let recipes = p.output_recipes();
                    if !recipes.is_empty() {
                        self.bytes.extend_from_slice(b"  \"output_recipes\": [\n");
                        let mut first = true;
                        for recipe in recipes {
                            record(&mut self.bytes, &mut first, recipe)?;
                        }
                        self.bytes.extend_from_slice(b"\n  ],\n");
                    }
                    if !p.assembly_variants().is_empty() {
                        let ids: Vec<_> = p.assembly_variants().iter().map(|variant| variant.id).collect();
                        writeln!(self.bytes, "  \"assembly_variants\": {},", json(&ids)?).map_err(|e| e.to_string())?;
                    }
                    if !p.model_storage.is_default() {
                        writeln!(self.bytes, "  \"model_storage\": {},", p.model_storage.encode()?).map_err(|e| e.to_string())?;
                    }
                    if let Some(distance_nm) = p.net_label_clearance_nm {
                        writeln!(self.bytes, "  \"net_label_clearance_nm\": {distance_nm},").map_err(|e| e.to_string())?;
                    }
                    if let Some(settings) = p.page_reference_settings {
                        writeln!(self.bytes, "  \"page_references\": {},", json(&settings)?).map_err(|e| e.to_string())?;
                    }
                    // /80 to /92 own the `comments` folder only through this flag; /79 owns it implicitly.
                    if writes_comments_flag(p, self.header.has_sizing, self.header.has_bom_parts, self.header.has_variant_model_storage) {
                        self.bytes.extend_from_slice(COMMENTS_FLAG_FIELD);
                    }
                    let ties = !p.decoupling.is_empty();
                    if ties {
                        write_decoupling_head(&mut self.bytes, &p.decoupling)?;
                    }
                    self.decoupling_tie = 0;
                    if ties {
                        self.phase = DECOUPLING_TIES;
                    } else {
                        self.finish_project_fields()?;
                    }
                }
                DECOUPLING_TIES => {
                    // One tie per step, then the record's end and the remaining project fields.
                    let decoupling = &self.project.decoupling;
                    if self.decoupling_tie < decoupling.ties.len() {
                        write_decoupling_tie(&mut self.bytes, decoupling, self.decoupling_tie)?;
                        self.decoupling_tie += 1;
                    } else {
                        write_decoupling_tail(&mut self.bytes, decoupling);
                        self.finish_project_fields()?;
                    }
                }
                SCHEMATIC_GROUPS => self.step_schematic_group()?,
                VARIANT_SUBSTITUTES => {
                    // One pinned dependency of one variant substitute per step, then its symbol,
                    // so a reopened project resolves the substitute without its source library.
                    let p = &self.project;
                    if let Some((index, ordinal)) = next_substitute(p.assembly_variants(), self.substitute_cursor) {
                        let selection = &p.assembly_variants()[index].substitutions[&ordinal];
                        let (done, bytes) =
                            self.dependency_encoding.step(selection, &p.asset_payloads, &mut self.documents, &mut self.footprint_steps)?;
                        self.metered_bytes = self.metered_bytes.saturating_add(bytes);
                        if done {
                            let symbol = selection.resolved.symbol.as_ref().ok_or("substituted part without a pinned symbol during save")?;
                            collect_definition(
                                &mut self.definitions,
                                (symbol.library.clone(), symbol.id.clone(), symbol.revision()),
                                symbol,
                                "symbol",
                            )?;
                            self.substitute_cursor = Some((index, ordinal));
                        }
                    } else if p.part_group_memberships.is_empty() {
                        self.phase = 1;
                    } else {
                        self.membership_catalog_ids = p.part_groups.groups.iter().map(|group| group.id).collect();
                        self.phase = 21;
                    }
                }
                21 => {
                    // Memberships internally hold canonical nonempty sorted sets per key. Check
                    // their relationships and expansion limit without materializing the flat list.
                    let p = &self.project;
                    if let Some((part_instance, groups)) = p.part_group_memberships.grouped_row(self.cursor as usize) {
                        self.membership_index += groups.len();
                        if self.membership_index > crate::part_groups::MAX_MEMBERSHIPS
                            || groups.is_empty()
                            || groups.windows(2).any(|pair| pair[0] >= pair[1])
                            || self
                                .cursor
                                .checked_sub(1)
                                .and_then(|previous| p.part_group_memberships.grouped_row(previous as usize))
                                .is_some_and(|(previous, _)| previous >= part_instance)
                        {
                            return Err("Part-group memberships must be bounded, unique and sorted by part instance and group.".into());
                        }
                        if !p.has_part_instance(part_instance) || groups.iter().any(|group| !self.membership_catalog_ids.contains(group)) {
                            return Err("Part-group memberships must name existing part instances and groups.".into());
                        }
                        if self.use_compact_memberships {
                            self.membership_groups.extend(groups.iter().copied());
                        }
                        self.cursor += 1;
                    } else {
                        self.membership_dictionary = std::mem::take(&mut self.membership_groups).into_iter().collect();
                        self.cursor = 0;
                        self.membership_index = 0;
                        self.phase = 1;
                    }
                }
                1 => {
                    if let Some((&id, c)) = self.project.components.range((std::ops::Bound::Excluded(self.cursor), std::ops::Bound::Unbounded)).next()
                    {
                        record(
                            &mut self.bytes,
                            &mut self.first,
                            &ComponentRecord {
                                id,
                                library: c.definition.library.as_str().into(),
                                definition: c.definition.id.as_str().into(),
                                definition_revision: c.definition.revision(),
                                reference_number: c.reference_number,
                                reference: c.reference.as_str().into(),
                                value: c.value.as_str().into(),
                                metadata: (!c.metadata.is_empty()).then(|| c.metadata.clone()),
                                simulation_source: c.simulation_source,
                                part: c.part.as_ref().map(|part| part.record()),
                                no_connects: crate::no_connect::write_intents(&c.no_connects),
                                pin_functions: self.project.pin_functions.owner(c.ordinal).and_then(crate::pin_functions::write_choices),
                                designator_locked: c.designator_locked.then_some(true),
                                alternates: (!c.alternates.is_empty()).then(|| c.alternates.clone()),
                                bom_parts: (!c.bom_parts.is_empty()).then(|| c.bom_parts.clone()),
                            },
                        )?;
                        if c.part.is_some() {
                            self.phase = 35;
                        }
                        collect_definition(
                            &mut self.definitions,
                            (c.definition.library.clone(), c.definition.id.clone(), c.definition.revision()),
                            &c.definition,
                            "symbol",
                        )?;
                        self.cursor = id;
                    } else {
                        if self.project.schematic_packages.assignments.is_empty() {
                            self.finish_project_document()?;
                        } else {
                            self.bytes.extend_from_slice(b"  ],\n  \"footprint_choices\": [\n");
                            self.cursor = 0;
                            self.first = true;
                            self.phase = 14;
                        }
                    }
                }
                35 => {
                    let part =
                        self.project.components.get(&self.cursor).and_then(|component| component.part.as_ref()).ok_or("missing part during save")?;
                    let (done, bytes) =
                        self.dependency_encoding.step(part, &self.project.asset_payloads, &mut self.documents, &mut self.footprint_steps)?;
                    self.metered_bytes = self.metered_bytes.saturating_add(bytes);
                    if done {
                        self.phase = 1;
                    }
                }
                14 => {
                    if let Some((&id, assignment)) =
                        self.project.schematic_packages.assignments.range((std::ops::Bound::Excluded(self.cursor), std::ops::Bound::Unbounded)).next()
                    {
                        record(&mut self.bytes, &mut self.first, assignment)?;
                        let key = assignment.key();
                        let definition =
                            self.project.schematic_packages.definitions.get(&key).ok_or("unresolved schematic footprint choice during save")?;
                        collect_definition(&mut self.footprint_definitions, key, definition, "footprint")?;
                        self.cursor = id;
                    } else {
                        self.finish_project_document()?;
                    }
                }
                15 => {
                    let records = self.instance_records.as_ref().ok_or("missing instance encoding state")?;
                    if let Some(occurrence) = records.sheet_occurrences.get(self.cursor as usize) {
                        record(&mut self.bytes, &mut self.first, occurrence)?;
                        self.cursor += 1;
                    } else {
                        if !self.project.net_registry.records.is_empty() {
                            self.bytes.extend_from_slice(OCCURRENCES_LIST_END);
                            self.bytes.extend_from_slice(NET_REGISTRY_OPEN);
                            self.cursor = 0;
                            self.first = true;
                            self.phase = 16;
                        } else if !self.project.part_group_memberships.is_empty() {
                            self.start_part_group_memberships(OCCURRENCES_LIST_END)?;
                        } else {
                            self.finish_instance_document(InstanceTail::Occurrences)?;
                        }
                    }
                }
                16 => {
                    let registry = &self.project.net_registry;
                    if let Some(net) = registry.records.get(self.cursor as usize) {
                        if self.net_record_encoding.at_start() {
                            start_record(&mut self.bytes, &mut self.first)?;
                        }
                        if self.net_record_encoding.step(&mut self.bytes, net)? {
                            self.bytes.write_all(RECORD_END).map_err(|e| e.to_string())?;
                            self.cursor += 1;
                        }
                    } else if registry.has_pairs() {
                        self.bytes.extend_from_slice(NET_REGISTRY_PAIRS_OPEN);
                        self.cursor = 0;
                        self.first = true;
                        self.phase = 20;
                    } else {
                        self.finish_registry()?;
                    }
                }
                20 => {
                    let registry = &self.project.net_registry;
                    if let Some(pair) = registry.pairs.get(self.cursor as usize) {
                        record(&mut self.bytes, &mut self.first, pair)?;
                        self.cursor += 1;
                    } else {
                        self.finish_registry()?;
                    }
                }
                19 if self.use_compact_memberships => {
                    if let Some((part_instance, groups)) = self.project.part_group_memberships.grouped_row(self.cursor as usize) {
                        let row = CompactPartInstance::from_groups(part_instance, groups, &self.membership_dictionary)?;
                        record(&mut self.bytes, &mut self.first, &row)?;
                        self.cursor += 1;
                    } else {
                        self.finish_instance_document(InstanceTail::CompactMemberships)?;
                    }
                }
                19 => {
                    if let Some((part_instance, groups)) = self.project.part_group_memberships.grouped_row(self.cursor as usize) {
                        let membership = crate::part_groups::Membership { part_instance, group: groups[self.membership_index] };
                        record(&mut self.bytes, &mut self.first, &membership)?;
                        self.membership_index += 1;
                        if self.membership_index == groups.len() {
                            self.membership_index = 0;
                            self.cursor += 1;
                        }
                    } else {
                        self.finish_instance_document(InstanceTail::Memberships)?;
                    }
                }
                40 => {
                    if let Some(label) = self.project.sheets[self.sheet_cursor].labels.get(self.cursor as usize) {
                        if label.parent_pin.is_some() {
                            self.sheet_has_parent_pin = true;
                            self.prepare_sheet_routes()?;
                        } else {
                            self.cursor += 1;
                        }
                    } else {
                        self.prepare_sheet_routes()?;
                    }
                }
                23 => {
                    let sheet = &self.project.sheets[self.sheet_cursor];
                    if let Some(wire) = sheet.wires.get(self.cursor as usize) {
                        self.sheet_wire_index.insert(wire.ordinal, self.cursor as usize);
                        self.cursor += 1;
                    } else {
                        self.cursor = 0;
                        self.phase = 24;
                    }
                }
                24 => {
                    let sheet = &self.project.sheets[self.sheet_cursor];
                    if let Some(leg) = sheet.generated_legs.get(self.cursor as usize) {
                        if self.sheet_wire_index.get(&leg.wire).is_some_and(|&index| sheet.wires.get(index).is_some_and(|wire| leg.matches(wire))) {
                            self.live_generated_legs.push(self.cursor as usize);
                        }
                        self.cursor += 1;
                    } else {
                        self.phase = 25;
                    }
                }
                25 => {
                    if self.sheet_wire_index.pop_first().is_none() {
                        self.write_sheet_header()?;
                    }
                }
                12 => {
                    if let Some(label) = self.project.sheets[self.sheet_cursor].net_labels.get(self.cursor as usize) {
                        record(&mut self.bytes, &mut self.first, label)?;
                        self.cursor += 1;
                    } else {
                        self.bytes.extend_from_slice(b"  ],\n  \"labels\": [\n");
                        self.cursor = 0;
                        self.first = true;
                        self.phase = 2;
                    }
                }
                2 => {
                    if let Some(label) = self.project.sheets[self.sheet_cursor].labels.get(self.cursor as usize) {
                        record(&mut self.bytes, &mut self.first, label)?;
                        self.cursor += 1;
                    } else {
                        self.bytes.extend_from_slice(b"  ],\n  \"subsheets\": [\n");
                        self.next();
                    }
                }
                3 => {
                    if let Some(block) = self.project.sheets[self.sheet_cursor].subsheets.get(self.cursor as usize) {
                        record(&mut self.bytes, &mut self.first, block)?;
                        self.cursor += 1;
                    } else {
                        self.bytes.extend_from_slice(b"  ],\n  \"symbols\": [\n");
                        self.next();
                    }
                }
                4 => {
                    if let Some(s) = self.project.sheets[self.sheet_cursor].symbols.get(self.cursor as usize) {
                        record(
                            &mut self.bytes,
                            &mut self.first,
                            &Placement {
                                id: s.ordinal,
                                component: s.component,
                                unit: s.unit.as_str().into(),
                                x_nm: s.position.x_nm,
                                y_nm: s.position.y_nm,
                                rotation: u16::from(s.rotation) * 90,
                                mirrored: s.mirrored.then_some(true),
                                field_layout: (!s.field_layout.is_empty()).then(|| s.field_layout.clone()),
                            },
                        )?;
                        self.cursor += 1;
                    } else {
                        self.bytes.extend_from_slice(b"  ],\n  \"junctions\": [\n");
                        self.next();
                    }
                }
                5 => {
                    if let Some((&id, p)) = self.project.sheets[self.sheet_cursor]
                        .junctions
                        .range((std::ops::Bound::Excluded(self.cursor), std::ops::Bound::Unbounded))
                        .next()
                    {
                        record(&mut self.bytes, &mut self.first, &Junction { id, x_nm: p.x_nm, y_nm: p.y_nm })?;
                        self.cursor = id;
                    } else {
                        self.bytes.extend_from_slice(b"  ],\n  \"wires\": [\n");
                        self.next();
                    }
                }
                6 => {
                    if let Some(w) = self.project.sheets[self.sheet_cursor].wires.get(self.cursor as usize) {
                        let [from, to] = w.endpoints();
                        record(
                            &mut self.bytes,
                            &mut self.first,
                            &Connection { id: w.ordinal, from: from.into(), to: to.into(), bends: w.bends.clone(), locked: w.locked },
                        )?;
                        self.cursor += 1;
                    } else {
                        if self.live_generated_legs.is_empty() {
                            self.finish_sheet_routes()?;
                        } else {
                            self.bytes.extend_from_slice(b"  ],\n  \"generated_legs\": [\n");
                            self.cursor = 0;
                            self.first = true;
                            self.phase = 17;
                        }
                    }
                }
                17 => {
                    if let Some(&index) = self.live_generated_legs.get(self.cursor as usize)
                        && let Some(leg) = self.project.sheets[self.sheet_cursor].generated_legs.get(index)
                    {
                        let leg = GeneratedLegRecord::from(leg);
                        record(&mut self.bytes, &mut self.first, &leg)?;
                        self.cursor += 1;
                    } else {
                        self.finish_sheet_routes()?;
                    }
                }
                18 => {
                    if let Some(&id) = self.project.sheets[self.sheet_cursor]
                        .no_connect_ends
                        .range((std::ops::Bound::Excluded(self.cursor), std::ops::Bound::Unbounded))
                        .next()
                    {
                        record(&mut self.bytes, &mut self.first, &id)?;
                        self.cursor = id;
                    } else {
                        self.finish_sheet_texts()?;
                    }
                }
                SHEET_TEXTS => {
                    if let Some(text) = self.project.sheets[self.sheet_cursor].texts.get(self.cursor as usize) {
                        record(&mut self.bytes, &mut self.first, text)?;
                        self.cursor += 1;
                    } else {
                        self.finish_sheet_graphics()?;
                    }
                }
                SHEET_GRAPHICS => {
                    if let Some(graphic) = self.project.sheets[self.sheet_cursor].graphics.get(self.cursor as usize) {
                        record(&mut self.bytes, &mut self.first, graphic)?;
                        self.cursor += 1;
                    } else {
                        self.finish_sheet_buses()?;
                    }
                }
                SHEET_BUSES => {
                    if let Some(bus) = self.project.sheets[self.sheet_cursor].buses.get(self.cursor as usize) {
                        record(&mut self.bytes, &mut self.first, bus)?;
                        self.cursor += 1;
                    } else {
                        self.finish_sheet_bus_entries()?;
                    }
                }
                SHEET_BUS_ENTRIES => {
                    if let Some(entry) = self.project.sheets[self.sheet_cursor].bus_entries.get(self.cursor as usize) {
                        record(&mut self.bytes, &mut self.first, entry)?;
                        self.cursor += 1;
                    } else {
                        self.finish_sheet()?;
                    }
                }
                31 => {
                    if self.board_checks.step(&self.project)? {
                        let checks = &self.board_checks;
                        let format = board_write_format(
                            &self.project.board,
                            checks.has_stitch_groups,
                            checks.has_via_protection,
                            || checks.placement_format,
                            || checks.drawing_format,
                        );
                        board_metadata_header(&mut self.bytes, &self.project, format)?;
                        if self.project.board.relations.is_some() {
                            self.bytes.write_all(b"  \"relations\": {\n    \"relations\": [\n").map_err(|error| error.to_string())?;
                            self.cursor = 0;
                            self.first = true;
                            self.phase = BOARD_RELATIONS;
                        } else {
                            if self.project.board.baseline.is_some() {
                                self.bytes.write_all(b"  \"baseline\": ").map_err(|error| error.to_string())?;
                            }
                            self.phase = 34;
                        }
                    }
                }
                BOARD_RELATIONS => {
                    if let Some(relation) = self.project.board.relations.as_ref().and_then(|relations| relations.relations.get(self.cursor as usize))
                    {
                        record(&mut self.bytes, &mut self.first, relation)?;
                        self.cursor += 1;
                    } else {
                        self.bytes.write_all(b"    ]\n  },\n").map_err(|error| error.to_string())?;
                        if self.project.board.baseline.is_some() {
                            self.bytes.write_all(b"  \"baseline\": ").map_err(|error| error.to_string())?;
                        }
                        self.cursor = 0;
                        self.first = true;
                        self.phase = 34;
                    }
                }
                34 => {
                    let baseline = &self.project.board.baseline;
                    let complete = match baseline {
                        Some(baseline) => self.baseline_encoding.step(baseline, &mut self.bytes, true)?,
                        None => true,
                    };
                    if complete {
                        if baseline.is_some() {
                            self.bytes.write_all(b",\n").map_err(|error| error.to_string())?;
                        }
                        board_metadata_tail(&mut self.bytes, &self.project, &self.board_checks)?;
                        // Boards without groups or waivers keep their Save step count.
                        self.authored_lists = AuthoredListSteps::default();
                        self.phase = if AuthoredListSteps::steps(&self.project.board) == 0 { 30 } else { BOARD_AUTHORED_LISTS };
                    }
                    // The embedded bytes count against the board limit even before the baseline is complete.
                }
                BOARD_AUTHORED_LISTS => {
                    if self.authored_lists.step(&mut self.bytes, &self.project)? {
                        self.phase = 30;
                    }
                }
                30 => {
                    if self.board_rows.step(&mut self.bytes, &self.project.board)? {
                        self.phase = 7;
                    }
                }
                7 => {
                    if let Some((&id, assignment)) =
                        self.project.board.assignments.range((std::ops::Bound::Excluded(self.cursor), std::ops::Bound::Unbounded)).next()
                    {
                        record(&mut self.bytes, &mut self.first, assignment)?;
                        let key = assignment.key();
                        let definition = self.project.board.definitions.get(&key).ok_or("unresolved assigned footprint during save")?;
                        collect_definition(&mut self.footprint_definitions, key, definition, "footprint")?;
                        self.cursor = id;
                    } else {
                        if !self.project.board.assignments.is_empty() {
                            self.bytes.extend_from_slice(BOARD_FOOTPRINTS_AFTER_ASSIGNMENTS);
                        }
                        self.next();
                    }
                }
                8 => {
                    if let Some(f) = self.project.board.footprints().get(self.cursor as usize) {
                        if let Some(key) = f.key() {
                            let definition = self.project.board.definitions.get(&key).ok_or("unresolved pinned footprint during save")?;
                            collect_definition(&mut self.footprint_definitions, key, definition, "footprint")?;
                        }
                        record(&mut self.bytes, &mut self.first, f)?;
                        self.cursor += 1;
                    } else {
                        self.finish_document(self.project.board_document_path().ok_or("missing board document path")?)?;
                        self.next();
                    }
                }
                9 => {
                    let next =
                        self.project.board.baseline.as_ref().and_then(|baseline| {
                            baseline.components.range((std::ops::Bound::Excluded(self.cursor), std::ops::Bound::Unbounded)).next()
                        });
                    if let Some((&id, component)) = next {
                        if let Some(package) = &component.package
                            && let Some(library) = &package.library
                        {
                            let key = (library.clone(), package.definition.clone(), package.revision);
                            let definition = self.project.board.definitions.get(&key).ok_or("unresolved accepted package during save")?;
                            collect_definition(&mut self.footprint_definitions, key, definition, "footprint")?;
                        }
                        self.cursor = id;
                    } else {
                        self.next();
                    }
                }
                10 => {
                    if let Some(((library, id, revision), definition)) = self.definitions.pop_first() {
                        let mut bytes = Vec::new();
                        saved_document(&mut bytes, &definition)?;
                        self.metered_bytes = self.metered_bytes.saturating_add(bytes.len());
                        self.documents.insert(format!("library/symbols/{library}/{id}.r{revision}.json"), bytes);
                    } else {
                        self.next();
                    }
                }
                11 => {
                    if let Some(((library, id, revision), definition)) = self.footprint_definitions.pop_first() {
                        super::assets::check_references(&definition, &self.project.asset_payloads)?;
                        let bytes = crate::board::definition::write_saved(&definition)?;
                        self.metered_bytes = self.metered_bytes.saturating_add(bytes.len());
                        self.footprint_steps.extend(super::assets::footprint_steps(&definition).cloned());
                        crate::part_instances::storage::insert(
                            &mut self.documents,
                            format!("library/footprints/{library}/{id}.r{revision}.json"),
                            bytes,
                        )?;
                    } else {
                        self.document_cursor = None;
                        self.phase = ASSET_PAYLOADS;
                    }
                }
                ASSET_PAYLOADS => {
                    let p = &self.project;
                    let embedded = self
                        .embedded_models
                        .get_or_insert_with(|| crate::part_instances::model_storage::embedded_assets(&p.model_storage, p.model_records()));
                    let assets = &p.asset_payloads;
                    let next = self.document_cursor.as_ref().map_or_else(
                        || assets.first_key_value(),
                        |path| assets.range((std::ops::Bound::Excluded(path.clone()), std::ops::Bound::Unbounded)).next(),
                    );
                    if let Some((path, bytes)) = next {
                        // Only retained body references and embedded records carry STEP bytes.
                        if !super::assets::is_model_asset_path(path)
                            || self.footprint_steps.contains(path)
                            || embedded.contains(&(path.clone(), bytes.len()))
                        {
                            self.metered_bytes = self.metered_bytes.saturating_add(bytes.len());
                            let payload = if self.borrow_assets { Vec::new() } else { bytes.to_vec() };
                            self.documents.insert(path.clone(), payload);
                        }
                        self.document_cursor = Some(path.clone());
                    } else {
                        self.document_cursor = None;
                        self.phase = 32;
                    }
                }
                32 | 33 => {
                    let next = self.document_cursor.as_ref().map_or_else(
                        || self.documents.first_key_value(),
                        |path| self.documents.range((std::ops::Bound::Excluded(path.clone()), std::ops::Bound::Unbounded)).next(),
                    );
                    if let Some((path, bytes)) = next {
                        // Resolve placeholders for both the folder total and per-entry validation.
                        let bytes = if self.borrow_assets && bytes.is_empty() { self.project.asset_payload(path).unwrap_or(bytes) } else { bytes };
                        if self.phase == 32 {
                            if !super::assets::is_model_asset_path(path) {
                                self.folder_bytes += bytes.len();
                            }
                        } else {
                            check_document_entry(path, bytes)?;
                        }
                        self.document_cursor = Some(path.clone());
                    } else if self.phase == 32 {
                        self.size_limit_exceeded = self.folder_bytes > MAX_DOCUMENTS_BYTES;
                        if self.size_limit_exceeded || self.documents.len() > MAX_DOCUMENTS {
                            return Err("project exceeds the document count or total size limit".into());
                        }
                        self.document_cursor = None;
                        self.phase = 33;
                    } else {
                        self.phase = 13;
                        return Ok(Some(std::mem::take(&mut self.documents)));
                    }
                }
                _ => return Err("document encoding is already complete".to_owned()),
            }
            self.check_document_size(document_byte_limit)?;
        }
        Ok(None)
    }

    /// Finish components/package choices, writing adopted instances in their single storage home
    /// before starting sheets. Instance records consume the ordinary incremental record budget.
    /// Board-owned instances always use the current header, including after a compact retry.
    fn finish_project_document(&mut self) -> Result<(), String> {
        if self.instance_records.is_some() {
            if self.project.board_target().is_some() {
                self.finish_document(ENTRY_POINT.to_owned())?;
                let board = self.project.board_target().ok_or("missing registered board")?.board;
                write!(self.bytes, "{{\n  \"format\": \"{CURRENT_INSTANCES_FORMAT}\",\n  \"board\": \"{board}\",\n")
                    .map_err(|error| error.to_string())?;
            } else {
                self.bytes.extend_from_slice(b"  ],\n  \"schematic_instances\": {\n");
            }
            let records = self.instance_records.as_ref().ok_or("missing instance encoding state")?;
            write!(self.bytes, "  \"circuit_uses\": {},\n  \"sheet_occurrences\": [\n", json(&records.circuit_uses)?)
                .map_err(|error| error.to_string())?;
            self.cursor = 0;
            self.first = true;
            self.phase = 15;
            return Ok(());
        }
        self.finish_document(ENTRY_POINT.to_owned())?;
        self.start_sheet()?;
        Ok(())
    }

    /// Close the net registry after its last list and advance to memberships or the next document.
    fn finish_registry(&mut self) -> Result<(), String> {
        if !self.project.part_group_memberships.is_empty() {
            self.start_part_group_memberships(NET_REGISTRY_BEFORE_MEMBERSHIPS)
        } else {
            self.finish_instance_document(InstanceTail::Registry)
        }
    }

    /// Open either the original membership list or a bounded dictionary and per-instance rows.
    fn start_part_group_memberships(&mut self, close: &[u8]) -> Result<(), String> {
        self.bytes.extend_from_slice(close);
        if self.use_compact_memberships {
            write!(
                self.bytes,
                "  \"compact_part_group_memberships\": {{\n    \"groups\": {},\n    \"part_instances\": [\n",
                json(&self.membership_dictionary)?
            )
            .map_err(|error| error.to_string())?;
        } else {
            self.bytes.extend_from_slice(b"  \"part_group_memberships\": [\n");
        }
        self.cursor = 0;
        self.first = true;
        self.phase = 19;
        Ok(())
    }

    /// Close the selected instance home after its last list, preserving original bytes when the
    /// optional registry and memberships are absent. Records consume individual incremental
    /// batches before sheet encoding resumes.
    fn finish_instance_document(&mut self, tail: InstanceTail) -> Result<(), String> {
        let path = self.project.instances_document_path();
        self.bytes.extend_from_slice(instance_document_tail(path.is_some(), tail));
        self.check_document_size(MAX_DOCUMENT_BYTES)?;
        self.store_buffer(path.unwrap_or_else(|| ENTRY_POINT.into()));
        self.start_sheet()?;
        Ok(())
    }

    /// Close the current sheet and start the next sheet or the board. The explicit phase keeps
    /// the transition independent of whether the sheet ended after wires or generated legs.
    fn finish_sheet(&mut self) -> Result<(), String> {
        self.finish_document(format!("sheets/{}.json", self.project.sheets[self.sheet_cursor].sheet_id))?;
        self.sheet_cursor += 1;
        if self.sheet_cursor < self.project.sheets.len() {
            self.start_sheet()?;
        } else if self.project.board_target().is_some() {
            self.phase = 31;
            self.cursor = 0;
            self.first = true;
        } else {
            self.phase = 9;
            self.cursor = 0;
            self.first = true;
        }
        Ok(())
    }

    /// Reset per-sheet facts, then check at most one hierarchical label per step for an
    /// explicit parent-pin position. A sheet without hierarchical labels uses the base format.
    fn start_sheet(&mut self) -> Result<(), String> {
        self.cursor = 0;
        self.first = true;
        self.live_generated_legs.clear();
        self.sheet_has_parent_pin = false;
        if self.project.sheets[self.sheet_cursor].labels.is_empty() {
            self.prepare_sheet_routes()
        } else {
            self.phase = 40;
            Ok(())
        }
    }

    /// After selecting the header format, meter live generated-leg matching if needed.
    fn prepare_sheet_routes(&mut self) -> Result<(), String> {
        self.cursor = 0;
        if self.project.sheets[self.sheet_cursor].generated_legs.is_empty() {
            self.write_sheet_header()
        } else {
            self.phase = 23;
            Ok(())
        }
    }

    /// Write the current sheet header and continue with its net labels.
    fn write_sheet_header(&mut self) -> Result<(), String> {
        self.cursor = 0;
        let sheet = &self.project.sheets[self.sheet_cursor];
        let format = sheet_write_format(
            self.sheet_has_parent_pin,
            has_multiline_note(&sheet.texts),
            !sheet.graphics.is_empty(),
            has_bus_records(sheet),
            sheet.wires.iter().any(|wire| wire.locked),
            &sheet.net_labels,
        );
        sheet_header(&mut self.bytes, sheet, format)?;
        self.phase = 12;
        Ok(())
    }

    /// Append endpoint intent after wires and optional generated-leg records.
    /// Records remain incremental, with the ordinary sheet close shared by all formats.
    fn finish_sheet_routes(&mut self) -> Result<(), String> {
        if self.project.sheets[self.sheet_cursor].no_connect_ends.is_empty() {
            return self.finish_sheet_texts();
        }
        self.bytes.extend_from_slice(b"  ],\n  \"no_connect_ends\": [\n");
        self.cursor = 0;
        self.first = true;
        self.phase = 18;
        Ok(())
    }

    /// Append free text notes last, only on sheets that have them, so a sheet without notes
    /// keeps its exact bytes.
    fn finish_sheet_texts(&mut self) -> Result<(), String> {
        if self.project.sheets[self.sheet_cursor].texts.is_empty() {
            return self.finish_sheet_graphics();
        }
        self.bytes.extend_from_slice(b"  ],\n  \"texts\": [\n");
        self.cursor = 0;
        self.first = true;
        self.phase = SHEET_TEXTS;
        Ok(())
    }

    /// Append standalone drawings after any notes, only on sheets that have them, so a sheet
    /// without drawings keeps its exact bytes; buses and bus entries follow.
    fn finish_sheet_graphics(&mut self) -> Result<(), String> {
        if self.project.sheets[self.sheet_cursor].graphics.is_empty() {
            return self.finish_sheet_buses();
        }
        self.bytes.extend_from_slice(b"  ],\n  \"graphics\": [\n");
        self.cursor = 0;
        self.first = true;
        self.phase = SHEET_GRAPHICS;
        Ok(())
    }

    /// Append buses after any notes and drawings, only on sheets that have them, one record per
    /// line, so a sheet without buses keeps its exact bytes and an edit to one bus changes only
    /// its line.
    fn finish_sheet_buses(&mut self) -> Result<(), String> {
        if self.project.sheets[self.sheet_cursor].buses.is_empty() {
            return self.finish_sheet_bus_entries();
        }
        self.bytes.extend_from_slice(b"  ],\n  \"buses\": [\n");
        self.cursor = 0;
        self.first = true;
        self.phase = SHEET_BUSES;
        Ok(())
    }

    /// Append bus entries last, only on sheets that have them, one record per line.
    fn finish_sheet_bus_entries(&mut self) -> Result<(), String> {
        if self.project.sheets[self.sheet_cursor].bus_entries.is_empty() {
            return self.finish_sheet();
        }
        self.bytes.extend_from_slice(b"  ],\n  \"bus_entries\": [\n");
        self.cursor = 0;
        self.first = true;
        self.phase = SHEET_BUS_ENTRIES;
        Ok(())
    }
    /// Advance to the next list and reset its ordering cursor and separator state.
    fn next(&mut self) {
        self.phase += 1;
        self.cursor = 0;
        self.first = true;
    }

    /// Remember a byte-limit refusal so the encoder can retry with compact memberships.
    fn check_document_size(&mut self, maximum: usize) -> Result<(), String> {
        crate::limits::check("document_bytes", maximum, self.bytes.len()).inspect_err(|_| self.size_limit_exceeded = true)
    }

    /// Close the last array and object and retain the exact bytes under the document's path.
    fn finish_document(&mut self, path: String) -> Result<(), String> {
        self.bytes.extend_from_slice(DOCUMENT_END);
        self.check_document_size(MAX_DOCUMENT_BYTES).map_err(|error| format!("{path}: {error}"))?;
        self.store_buffer(path);
        Ok(())
    }

    /// Keep the byte count continuous when the same step starts another document.
    fn store_buffer(&mut self, path: String) {
        let bytes = std::mem::take(&mut self.bytes);
        self.metered_bytes = self.metered_bytes.saturating_add(bytes.len());
        self.documents.insert(path, bytes);
    }
}

const VARIABLE_NET_NAMES: u8 = 48;
const SHEET_TEXTS: u8 = 41;
const SHEET_GRAPHICS: u8 = 45;
const ASSET_PAYLOADS: u8 = 42;
const BOARD_RELATIONS: u8 = 43;
const BOARD_AUTHORED_LISTS: u8 = 44;
const SHEET_BUSES: u8 = 46;
const SHEET_BUS_ENTRIES: u8 = 47;
const VARIANT_SUBSTITUTES: u8 = 49;
/// Writes one decoupling tie of the project document per step.
const DECOUPLING_TIES: u8 = 50;
/// Writes one schematic matching group of the project document per step.
const SCHEMATIC_GROUPS: u8 = 51;

/// The first variant substitute after `after` (a variant index and component ordinal), in
/// variant order and then component order, or the first of all for None.
fn next_substitute(variants: &[crate::board::assembly::variants::Variant], after: Option<(usize, u64)>) -> Option<(usize, u64)> {
    let start = after.map_or(0, |(index, _)| index);
    variants.iter().enumerate().skip(start).find_map(|(index, variant)| {
        let next = match after {
            Some((current, ordinal)) if current == index => {
                variant.substitutions.range((std::ops::Bound::Excluded(ordinal), std::ops::Bound::Unbounded)).next()
            }
            _ => variant.substitutions.iter().next(),
        };
        next.map(|(ordinal, _)| (index, *ordinal))
    })
}
const BOARD_FOOTPRINTS_AFTER_ASSIGNMENTS: &[u8] = b"  ],\n  \"footprints\": [\n";
const DOCUMENT_END: &[u8] = b"  ]\n}\n";

/// Count native board bytes without retaining the output. Stop at the same cap as Save.
#[derive(Default)]
struct BoardByteCounter(usize);

impl Write for BoardByteCounter {
    /// Refuse the first excess byte; never return a partial successful write.
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let count = self.0 + bytes.len();
        crate::limits::check("document_bytes", MAX_DOCUMENT_BYTES, count).map_err(std::io::Error::other)?;
        self.0 = count;
        Ok(bytes.len())
    }

    /// No output is buffered.
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    static BOARD_RECORD_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Return and reset the current test thread's serialized board-record count.
#[cfg(test)]
pub(crate) fn take_board_record_writes() -> usize {
    BOARD_RECORD_WRITES.with(|count| count.replace(0))
}

const SIZE_ZONES: u8 = 0;
const SIZE_CHECKS: u8 = 1;
const SIZE_HEADER: u8 = 2;
const SIZE_RELATIONS: u8 = 3;
const SIZE_BASELINE: u8 = 4;
const SIZE_TAIL: u8 = 5;
const SIZE_LISTS: u8 = 6;
const SIZE_ROWS: u8 = 7;
const SIZE_ASSIGNMENTS: u8 = 8;
const SIZE_FOOTPRINTS: u8 = 9;
const SIZE_DONE: u8 = 10;

/// Resumable native board document size check matching the Save writer byte-for-byte.
///
/// It drives the Save writer's own step machines under a budget. One unit is one zone-edge batch
/// ([`crate::board::zones::ZoneValidationSteps`]), one [`BoardChecks`] step, one
/// [`BoardHeaderSteps`] step (the opening, one setup material, layer, stratum or layer group, or
/// the setup closer), one board relation record or its closing framing, one
/// [`crate::board::update::BaselineEncoding`] step, the metadata tail, one matching group or
/// waiver or the closing framing of either list, one [`BoardRows`] step, or one assignment or footprint record. No unit
/// serializes more than one board record. Dropping the check at any point cancels it cleanly.
pub(crate) struct BoardSizeCheck {
    bytes: BoardByteCounter,
    phase: u8,
    zones: crate::board::zones::ZoneValidationSteps,
    checks: BoardChecks,
    checks_steps: usize,
    header: BoardHeaderSteps,
    format: Option<&'static str>,
    baseline: crate::board::update::BaselineEncoding,
    baseline_steps: usize,
    lists: AuthoredListSteps,
    rows: BoardRows,
    rows_steps: usize,
    cursor: usize,
    last_assignment: Option<u64>,
    first: bool,
    completed: usize,
    /// Zone-validation units of the checked board, counted at the first poll. The check is stepped
    /// and polled against one project, so later polls reuse it instead of walking every zone.
    zone_units: std::sync::OnceLock<usize>,
}

impl BoardSizeCheck {
    /// Start counting native board bytes. Zones are validated first in bounded edge batches, so
    /// [`BoardChecks`] skips its whole-zone rows; callers that already validated and derived every
    /// teardrop may also skip that per-intent derivation.
    pub(crate) fn new(validate_teardrops: bool) -> Self {
        Self {
            bytes: BoardByteCounter::default(),
            phase: SIZE_ZONES,
            zones: crate::board::zones::ZoneValidationSteps::new(),
            checks: BoardChecks { skip_zone_rows: true, skip_teardrops: !validate_teardrops, ..BoardChecks::default() },
            checks_steps: 0,
            header: BoardHeaderSteps::default(),
            format: None,
            baseline: crate::board::update::BaselineEncoding::default(),
            baseline_steps: 0,
            lists: AuthoredListSteps::default(),
            rows: BoardRows::default(),
            rows_steps: 0,
            cursor: 0,
            last_assignment: None,
            first: true,
            completed: 0,
            zone_units: std::sync::OnceLock::new(),
        }
    }
}

/// Native board and folder bytes available to an ordered sequence of signal escapes.
pub(crate) struct RouteBudget {
    bytes: BoardByteCounter,
    remaining: usize,
}

/// Measure the source folder once per eligible native representation, not once per route.
pub(crate) struct RouteProbe {
    encoder: DocumentsEncoder,
    expanded: Option<RouteBudget>,
}

impl RouteProbe {
    pub(crate) fn new(project: Arc<Project>) -> Self {
        Self { encoder: DocumentsEncoder::size_preflight(project), expanded: None }
    }

    /// If adding copper could trigger the writer's compact-membership fallback, count that
    /// representation too. An unusable fallback does not invalidate an encodable original.
    pub(crate) fn step(&mut self, records: usize) -> Result<Option<RouteBudget>, String> {
        let documents = match self.encoder.step(records) {
            Ok(None) => return Ok(None),
            Ok(Some(documents)) => documents,
            Err(_) if self.expanded.is_some() => return Ok(self.expanded.take()),
            Err(error) => return Err(error),
        };
        let path = self.encoder.project.board_document_path().ok_or("missing board document path")?;
        let board = documents.get(&path).ok_or("missing board document")?;
        let mut budget = RouteBudget { bytes: BoardByteCounter(board.len()), remaining: MAX_DOCUMENTS_BYTES - self.encoder.folder_bytes };
        if let Some(expanded) = self.expanded.take() {
            budget.remaining = budget.remaining.max(expanded.remaining);
        } else if budget.remaining < MAX_DOCUMENT_BYTES - board.len()
            && !self.encoder.use_compact_memberships
            && !self.encoder.project.part_group_memberships.is_empty()
        {
            self.expanded = Some(budget);
            self.encoder = DocumentsEncoder::size_preflight(self.encoder.project.clone());
            self.encoder.use_compact_memberships = true;
            return Ok(None);
        }
        Ok(Some(budget))
    }
}

impl RouteBudget {
    /// Reserve plain routing additions after counting the original board once. Ordinary tracks
    /// and unprotected through vias do not change the format or add test-point records. Commit
    /// the byte count only if the entire pick fits, including newly opened optional lists.
    pub(crate) fn reserve_route(
        &mut self,
        (tracks, vias): (usize, usize),
        added: &[crate::board::track::Track],
        via: Option<&crate::board::track::Via>,
    ) -> Result<(), String> {
        let mut bytes = BoardByteCounter(self.bytes.0);
        let mut first = tracks == 0;
        if first {
            bytes.write_all(TRACKS_OPEN).map_err(|error| error.to_string())?;
            bytes.write_all(LIST_END).map_err(|error| error.to_string())?;
        }
        for track in added {
            record(&mut bytes, &mut first, track)?;
        }
        if let Some(via) = via {
            if vias == 0 {
                bytes.write_all(VIAS_OPEN).map_err(|error| error.to_string())?;
                bytes.write_all(LIST_END).map_err(|error| error.to_string())?;
            }
            record(&mut bytes, &mut (vias == 0), via)?;
        }
        let added_bytes = bytes.0 - self.bytes.0;
        if added_bytes > self.remaining {
            return Err("route exceeds the project document total size limit".into());
        }
        self.remaining -= added_bytes;
        self.bytes = bytes;
        Ok(())
    }
}

impl BoardSizeCheck {
    /// Native board bytes counted so far; equals the saved board document once `step` returns true.
    #[cfg(test)]
    pub(crate) fn byte_count(&self) -> usize {
        self.bytes.0
    }

    /// Monotonic `(completed, total)` work count. Sections are counted from list lengths, except
    /// the [`BoardChecks`] identity-set and pad-stack definition releases, the accepted baseline
    /// and the test-point scan in [`BoardRows`]: these start from lower bounds and grow while they
    /// are stepped, so `total` never decreases and equals `completed` once the check is done. No
    /// poll scans a baseline, and only the first poll walks the zones (at most
    /// [`crate::board::zones::MAX_ZONES`] zones and their hole rings); every other term is a list length.
    pub(crate) fn progress(&self, project: &Project) -> (usize, usize) {
        if self.phase == SIZE_DONE {
            return (self.completed, self.completed);
        }
        let board = &project.board;
        let checks = if self.phase > SIZE_CHECKS {
            self.checks_steps
        } else {
            self.checks.steps_lower_bound(project).max(self.checks_steps.saturating_add(1))
        };
        let relations = board.relations.as_ref().map_or(0, |relations| relations.relations.len().saturating_add(1));
        let baseline = match &board.baseline {
            None => 0,
            Some(_) if self.phase > SIZE_BASELINE => self.baseline_steps,
            Some(baseline) => baseline_steps_lower_bound(baseline).max(self.baseline_steps.saturating_add(1)),
        };
        let rows = if self.phase > SIZE_ROWS { self.rows_steps } else { BoardRows::steps_lower_bound(board).max(self.rows_steps.saturating_add(1)) };
        let zones = *self.zone_units.get_or_init(|| crate::board::zones::ZoneValidationSteps::total(project));
        let total = zones
            .saturating_add(checks)
            .saturating_add(BoardHeaderSteps::steps(project))
            .saturating_add(relations)
            .saturating_add(baseline)
            .saturating_add(1)
            .saturating_add(AuthoredListSteps::steps(board))
            .saturating_add(rows)
            .saturating_add(board.assignments.len())
            .saturating_add(board.footprints().len());
        (self.completed.min(total), total)
    }

    /// Count one finished unit against the caller's budget.
    fn unit(&mut self, budget: &mut usize) {
        *budget -= 1;
        self.completed = self.completed.saturating_add(1);
    }

    /// Advance at most `budget` units. Returns `Ok(true)` once the closing bytes fit; a call
    /// that returns `Ok(false)` has used its whole budget.
    pub(crate) fn step(&mut self, project: &Project, mut budget: usize) -> Result<bool, String> {
        let board = &project.board;
        loop {
            match self.phase {
                SIZE_ZONES => {
                    let before = budget;
                    let done = self.zones.step(project, &mut budget)?;
                    self.completed = self.completed.saturating_add(before - budget);
                    if !done {
                        return Ok(false);
                    }
                    self.phase = SIZE_CHECKS;
                }
                SIZE_DONE => return Ok(true),
                _ if budget == 0 => return Ok(false),
                SIZE_CHECKS => {
                    let done = self.checks.step(project)?;
                    self.checks_steps = self.checks_steps.saturating_add(1);
                    self.unit(&mut budget);
                    if done {
                        self.phase = SIZE_HEADER;
                    }
                }
                SIZE_HEADER => {
                    let checks = &self.checks;
                    let format = *self.format.get_or_insert_with(|| {
                        board_write_format(
                            board,
                            checks.has_stitch_groups,
                            checks.has_via_protection,
                            || checks.placement_format,
                            || checks.drawing_format,
                        )
                    });
                    let done = self.header.step(&mut self.bytes, project, format)?;
                    self.unit(&mut budget);
                    if done {
                        self.phase = SIZE_RELATIONS;
                    }
                }
                SIZE_RELATIONS => {
                    // No relation framing is written for a board without dimensions.
                    let Some(relations) = &board.relations else {
                        self.phase = SIZE_BASELINE;
                        continue;
                    };
                    if self.cursor == 0 && self.first {
                        self.bytes.write_all(b"  \"relations\": {\n    \"relations\": [\n").map_err(|error| error.to_string())?;
                    }
                    if let Some(relation) = relations.relations.get(self.cursor) {
                        record(&mut self.bytes, &mut self.first, relation)?;
                        self.cursor += 1;
                    } else {
                        self.bytes.write_all(b"    ]\n  },\n").map_err(|error| error.to_string())?;
                        self.cursor = 0;
                        self.first = true;
                        self.phase = SIZE_BASELINE;
                    }
                    self.unit(&mut budget);
                }
                SIZE_BASELINE => {
                    let Some(baseline) = &board.baseline else {
                        self.phase = SIZE_TAIL;
                        continue;
                    };
                    if self.baseline_steps == 0 {
                        self.bytes.write_all(b"  \"baseline\": ").map_err(|error| error.to_string())?;
                    }
                    let done = self.baseline.step(baseline, &mut self.bytes, true)?;
                    self.baseline_steps = self.baseline_steps.saturating_add(1);
                    self.unit(&mut budget);
                    if done {
                        self.bytes.write_all(b",\n").map_err(|error| error.to_string())?;
                        self.phase = SIZE_TAIL;
                    }
                }
                SIZE_TAIL => {
                    if !board.assembly_profiles.is_empty() {
                        project.assembly_profiles.validate(&board.assembly_profiles)?;
                    }
                    board_metadata_tail(&mut self.bytes, project, &self.checks)?;
                    self.unit(&mut budget);
                    self.phase = SIZE_LISTS;
                }
                SIZE_LISTS => {
                    if AuthoredListSteps::steps(board) == 0 {
                        self.phase = SIZE_ROWS;
                        continue;
                    }
                    let done = self.lists.step(&mut self.bytes, project)?;
                    self.unit(&mut budget);
                    if done {
                        self.phase = SIZE_ROWS;
                    }
                }
                SIZE_ROWS => {
                    let done = self.rows.step(&mut self.bytes, board)?;
                    self.rows_steps = self.rows_steps.saturating_add(1);
                    self.unit(&mut budget);
                    if done {
                        self.phase = SIZE_ASSIGNMENTS;
                    }
                }
                SIZE_ASSIGNMENTS => {
                    let next = match self.last_assignment {
                        Some(last) => board.assignments.range((std::ops::Bound::Excluded(last), std::ops::Bound::Unbounded)).next(),
                        None => board.assignments.iter().next(),
                    };
                    if let Some((&key, assignment)) = next {
                        record(&mut self.bytes, &mut self.first, assignment)?;
                        self.last_assignment = Some(key);
                        self.unit(&mut budget);
                    } else {
                        if !board.assignments.is_empty() {
                            self.bytes.write_all(BOARD_FOOTPRINTS_AFTER_ASSIGNMENTS).map_err(|error| error.to_string())?;
                        }
                        self.first = true;
                        self.phase = SIZE_FOOTPRINTS;
                    }
                }
                SIZE_FOOTPRINTS => {
                    if let Some(footprint) = board.footprints().get(self.cursor) {
                        record(&mut self.bytes, &mut self.first, footprint)?;
                        self.cursor += 1;
                        self.unit(&mut budget);
                    } else {
                        self.bytes.write_all(DOCUMENT_END).map_err(|error| error.to_string())?;
                        self.phase = SIZE_DONE;
                        return Ok(true);
                    }
                }
                _ => return Err("invalid board size check phase".into()),
            }
        }
    }
}

/// Lower bound on [`crate::board::update::BaselineEncoding`] steps for `baseline`, from its
/// component and net counts alone. Validation takes at least one step per component, nine per net
/// (ordering, header, one terminal and its end, the names end, the name release, the membership
/// terminal and its end, and one released membership) and five phase ends; emission takes one step
/// per component, four per net (opening, one terminal, the terminals end and the names end) and
/// three ends.
fn baseline_steps_lower_bound(baseline: &crate::board::update::Baseline) -> usize {
    8usize.saturating_add(baseline.components.len().saturating_mul(2)).saturating_add(baseline.nets.len().saturating_mul(13))
}

/// Check the native board document before adopting an edited board with copper, package maps,
/// test-point marks or board relations. Use the native writer's header, record framing, serialized
/// fields and closing bytes.
pub(crate) fn check_board_document_size(project: &Project) -> Result<(), String> {
    let mut check = BoardSizeCheck::new(true);
    while !check.step(project, usize::MAX)? {}
    Ok(())
}

/// Gather via, placement, and drawing write-format facts for `board` in a single pass.
fn board_format_facts(board: &Board) -> (bool, bool, BoardPlacementFormat, BoardDrawingFormat) {
    let (mut has_stitch_groups, mut has_via_protection) = (false, false);
    for via in &board.vias {
        has_stitch_groups |= via.stitch_group.is_some();
        has_via_protection |= via.protection.is_some();
        if has_stitch_groups {
            break;
        }
    }
    let mut placements = BoardPlacementFormat::default();
    for footprint in board.footprints() {
        placements.observe(footprint);
    }
    let mut drawings = BoardDrawingFormat::default();
    if let Some(data) = &board.drawings {
        for item in &data.items {
            drawings.observe(item);
        }
    }
    (has_stitch_groups, has_via_protection, placements, drawings)
}

impl Project {
    /// The native board header Save writes for this snapshot, if it has a board document.
    /// Shared with the app's persistence adapter, not part of the command API.
    #[doc(hidden)]
    pub fn board_write_format(&self) -> &'static str {
        let (has_stitch_groups, has_via_protection, placements, drawings) = board_format_facts(&self.board);
        board_write_format(&self.board, has_stitch_groups, has_via_protection, || placements, || drawings)
    }
}

/// Emit the selected header for folder saves and packed saves in one call. The board size check
/// steps the same [`BoardHeaderSteps`] one unit at a time, so both count identical bytes.
fn board_metadata_header(bytes: &mut impl Write, project: &Project, format: &str) -> Result<(), String> {
    let mut header = BoardHeaderSteps::default();
    while !header.step(bytes, project, format)? {}
    Ok(())
}

const HEADER_OPEN: u8 = 0;
const HEADER_MATERIALS: u8 = 1;
const HEADER_LAYERS: u8 = 2;
const HEADER_STRATA: u8 = 3;
const HEADER_GROUPS: u8 = 4;
const HEADER_CLOSE: u8 = 5;
const HEADER_DONE: u8 = 6;

/// Resumable board metadata header. Zone, arc, teardrop, pad-stack and write-format checks ran in
/// the preceding metered passes; optional records are omitted when absent. One step writes the
/// format line and setup opener, one setup material, layer, stratum or layer group record (with
/// the list delimiters that follow it), or the stackup thickness fields and setup closer. A board
/// without a setup writes its whole header in the opening step.
#[derive(Default)]
struct BoardHeaderSteps {
    phase: u8,
    index: usize,
}

impl BoardHeaderSteps {
    /// Exact steps for `project`'s header, computed from list lengths.
    fn steps(project: &Project) -> usize {
        project.board.setup.as_ref().map_or(1, |setup| {
            let stackup = setup.stackup();
            2usize
                .saturating_add(setup.materials().len())
                .saturating_add(setup.layers().len())
                .saturating_add(stackup.strata.len())
                .saturating_add(stackup.layer_groups.len())
        })
    }

    /// Write the next record of the current list, unless this step already wrote one.
    fn row<T: Serialize>(&mut self, bytes: &mut impl Write, items: &[T], wrote: &mut bool) -> Result<Option<bool>, String> {
        if self.index >= items.len() {
            return Ok(None);
        }
        if *wrote {
            return Ok(Some(false));
        }
        record(bytes, &mut (self.index == 0), &items[self.index])?;
        self.index += 1;
        *wrote = true;
        Ok(Some(true))
    }

    fn enter(&mut self, phase: u8) {
        self.phase = phase;
        self.index = 0;
    }

    /// Advance by one header unit. Returns true once the header is complete.
    fn step(&mut self, bytes: &mut impl Write, project: &Project, format: &str) -> Result<bool, String> {
        let io = |error: std::io::Error| error.to_string();
        let board = &project.board;
        let mut wrote = false;
        loop {
            if self.phase == HEADER_OPEN {
                write!(bytes, "{{\n  \"format\": \"{format}\",\n").map_err(io)?;
                let Some(setup) = &board.setup else {
                    self.enter(HEADER_DONE);
                    return Ok(true);
                };
                bytes.write_all(b"  \"setup\": {\n").map_err(io)?;
                if setup.materials().is_empty() {
                    bytes.write_all(b"    \"layers\": [\n").map_err(io)?;
                    self.enter(HEADER_LAYERS);
                } else {
                    bytes.write_all(b"    \"materials\": [\n").map_err(io)?;
                    self.enter(HEADER_MATERIALS);
                }
                return Ok(false);
            }
            let setup = board.setup.as_ref().ok_or("board setup changed during the header count")?;
            let stackup = setup.stackup();
            match self.phase {
                HEADER_MATERIALS => match self.row(bytes, setup.materials(), &mut wrote)? {
                    Some(true) => {}
                    Some(false) => return Ok(false),
                    None => {
                        bytes.write_all(b"    ],\n    \"layers\": [\n").map_err(io)?;
                        self.enter(HEADER_LAYERS);
                    }
                },
                HEADER_LAYERS => match self.row(bytes, setup.layers(), &mut wrote)? {
                    Some(true) => {}
                    Some(false) => return Ok(false),
                    None => {
                        write!(bytes, "    ],\n    \"stackup\": {{\n      \"id\": \"{}\",\n      \"strata\": [\n", stackup.id).map_err(io)?;
                        self.enter(HEADER_STRATA);
                    }
                },
                HEADER_STRATA => match self.row(bytes, &stackup.strata, &mut wrote)? {
                    Some(true) => {}
                    Some(false) => return Ok(false),
                    None => {
                        bytes.write_all(b"      ]").map_err(io)?;
                        if stackup.layer_groups.is_empty() {
                            self.enter(HEADER_CLOSE);
                        } else {
                            bytes.write_all(b",\n      \"layer_groups\": [\n").map_err(io)?;
                            self.enter(HEADER_GROUPS);
                        }
                    }
                },
                HEADER_GROUPS => match self.row(bytes, &stackup.layer_groups, &mut wrote)? {
                    Some(true) => {}
                    Some(false) => return Ok(false),
                    None => {
                        bytes.write_all(b"      ]").map_err(io)?;
                        self.enter(HEADER_CLOSE);
                    }
                },
                HEADER_CLOSE => {
                    if wrote {
                        return Ok(false);
                    }
                    for (field, value) in [
                        ("finished_thickness_nm", stackup.finished_thickness_nm),
                        ("finished_thickness_tolerance_nm", stackup.finished_thickness_tolerance_nm),
                        ("declared_minimum_thickness_nm", stackup.declared_minimum_thickness_nm),
                    ] {
                        if let Some(value) = value {
                            write!(bytes, ",\n      \"{field}\": {value}").map_err(io)?;
                        }
                    }
                    for (field, mask) in [("front_solder_mask", &stackup.front_solder_mask), ("back_solder_mask", &stackup.back_solder_mask)] {
                        if let Some(mask) = mask {
                            write!(bytes, ",\n      \"{field}\": {}", serde_json::to_string(mask).map_err(|e| e.to_string())?).map_err(io)?;
                        }
                    }
                    bytes.write_all(b"\n    }\n  },\n").map_err(io)?;
                    self.enter(HEADER_DONE);
                    return Ok(true);
                }
                _ => return Err("invalid board header phase".into()),
            }
        }
    }
}

/// Compatibility marker preserving format-60 pad-override awareness under newer board headers.
const PAD_OVERRIDE_FORMAT_MARKER: &[u8] = b"  \"pad_override_format\": true,\n";

/// Whether [`board_metadata_tail`] emits [`PAD_OVERRIDE_FORMAT_MARKER`] for `board`.
fn writes_pad_override_format_marker(board: &Board, has_stitch_groups: bool, drawings: BoardDrawingFormat, placements: BoardPlacementFormat) -> bool {
    board.pad_override_format
        && (!board.reference_intent.is_empty()
            || drawings.has_curved
            || has_stitch_groups
            || board.relations.as_deref().is_some_and(|relations| !relations.has_driving() || relations.has_slanted())
            || board.rules.as_ref().is_some_and(crate::board::rules::Settings::has_mask_rule)
            || crate::board::matching_groups::has_path_members(&board.matching_groups)
            || board.dimension_follow == crate::board::relations::Follow::KeepLayout
            || drawings.has_code
            || board.rules.as_ref().is_some_and(|rules| !rules.parallel_runs.is_empty())
            || crate::board::matching_groups::has_pair_matching(&board.matching_groups)
            || board.silkscreen.is_some_and(|settings| !settings.text_readability.is_default())
            || board.zones.iter().any(|zone| zone.options.hatch.is_some())
            || board.zones.iter().any(|zone| zone.outline_tie.is_some())
            || !board.waivers.is_empty()
            || board.rules.as_ref().is_some_and(|rules| rules.values.has_hole_limits())
            || board.vias.iter().any(|via| via.span.is_some())
            || board.removal_limit.is_some())
        && !placements.has_pad_overrides
}

/// Emit optional board fields after accepted history and before matching groups.
/// The pad-override marker preserves the format-60 flag when a newer feature (reference intent,
/// a drawing arc, a via stitch group, a reference-only or slanted dimension, a solder mask rule,
/// a matching-group path member, Keep layout, a code, a parallel run limit, a matching-group pair
/// member or pair skew limit, readable text, a hatched zone, a waiver, a drill or slot limit, a
/// blind or buried via, an outline tie, or a non-default removal limit) takes precedence and there
/// are no remaining pad overrides to recover it from.
fn board_metadata_tail(bytes: &mut impl Write, project: &Project, checks: &BoardChecks) -> Result<(), String> {
    let board = &project.board;
    if writes_pad_override_format_marker(board, checks.has_stitch_groups, checks.drawing_format, checks.placement_format) {
        bytes.write_all(PAD_OVERRIDE_FORMAT_MARKER).map_err(|e| e.to_string())?;
    }
    if let Some(rules) = &board.rules {
        rules.validate()?;
        writeln!(bytes, "  \"rules\": {},", serde_json::to_string(rules).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    }
    if let Some(origin) = &board.placement_origin {
        origin.validate()?;
        writeln!(bytes, "  \"placement_origin\": {},", serde_json::to_string(origin).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    }
    if !board.assembly_profiles.is_empty() {
        writeln!(bytes, "  \"assembly_profiles\": {},", json(&board.assembly_profiles)?).map_err(|e| e.to_string())?;
    }
    if let Some(settings) = &board.silkscreen {
        writeln!(bytes, "  \"silkscreen\": {},", serde_json::to_string(settings).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    }
    if let Some(outline) = &board.outline {
        writeln!(bytes, "  \"outline\": {},", serde_json::to_string(outline).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    }
    if let Some(protection) = board.via_protection {
        writeln!(bytes, "  \"via_protection\": \"{}\",", protection.as_str()).map_err(|e| e.to_string())?;
    }
    if board.dimension_follow == crate::board::relations::Follow::KeepLayout {
        bytes.write_all(b"  \"dimension_follow\": \"keep_layout\",\n").map_err(|e| e.to_string())?;
    }
    if let Some(limit) = board.removal_limit {
        writeln!(bytes, "  \"removal_limit\": {limit},").map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Resumable writer for the optional `matching_groups` and `waivers` arrays, shared by Save and
/// [`BoardSizeCheck`] so both produce the same bytes. An empty list writes nothing, so boards
/// without them keep their bytes.
#[derive(Default)]
struct AuthoredListSteps {
    /// Whether the groups are done and the waivers are being written.
    waivers: bool,
    /// Index of the next record of the current list.
    index: usize,
    /// Whether the current array has been opened.
    opened: bool,
    /// Record separator state for [`record`].
    first: bool,
}

impl AuthoredListSteps {
    /// Units a board's lists take: one per record plus the closing framing of each list in use.
    fn steps(board: &crate::board::Board) -> usize {
        let list = |len: usize| if len == 0 { 0 } else { len.saturating_add(1) };
        list(board.matching_groups.len()).saturating_add(list(board.waivers.len()))
    }

    /// Write at most one record and return `Ok(true)` once the last array is closed, or at once
    /// when both lists are empty. The first call of each list validates it and opens its array;
    /// its last call writes the closing framing. Errors leave the writer where it stopped; the
    /// caller abandons the whole document.
    fn step(&mut self, bytes: &mut impl Write, project: &Project) -> Result<bool, String> {
        let board = &project.board;
        if !self.waivers && board.matching_groups.is_empty() {
            self.waivers = true;
        }
        if self.waivers {
            return self.list(bytes, "waivers", &board.waivers, || crate::board::drc::waivers::validate(&board.waivers));
        }
        if self.list(bytes, "matching_groups", &board.matching_groups, || crate::board::matching_groups::validate(project))? {
            *self = Self { waivers: true, ..Self::default() };
            return Ok(board.waivers.is_empty());
        }
        Ok(false)
    }

    /// One step of the current list, `Ok(true)` once it is closed or when it is empty.
    fn list<T: Serialize>(
        &mut self,
        bytes: &mut impl Write,
        name: &str,
        records: &[T],
        validate: impl FnOnce() -> Result<(), String>,
    ) -> Result<bool, String> {
        if records.is_empty() {
            return Ok(true);
        }
        if !self.opened {
            validate()?;
            writeln!(bytes, "  \"{name}\": [").map_err(|error| error.to_string())?;
            self.opened = true;
            self.first = true;
        }
        if let Some(item) = records.get(self.index) {
            record(bytes, &mut self.first, item)?;
            self.index += 1;
            return Ok(false);
        }
        bytes.write_all(b"  ],\n").map_err(|error| error.to_string())?;
        Ok(true)
    }
}

/// The last [`BoardChecks`] phase: one board drawing per step, after the reference-intent rows.
const BOARD_DRAWING_CHECK_PHASE: u8 = 13;

/// Check zone, arc, teardrop, pad-stack and write-format facts before the header without visiting
/// all board records in one encoder step.
#[derive(Default)]
struct BoardChecks {
    phase: u8,
    index: usize,
    /// Copper stackup positions for reference-intent rows, present only when the board
    /// carries intent; the row phases below consume it one row per step.
    intent_positions: Option<BTreeMap<uuid::Uuid, usize>>,
    zones: crate::board::zones::ZoneValidation,
    keepouts: crate::board::zones::PourKeepoutSteps,
    copper_ids: BTreeSet<uuid::Uuid>,
    teardrop_sites: BTreeSet<(uuid::Uuid, uuid::Uuid)>,
    /// The board size check validated every zone in bounded edge batches already.
    skip_zone_rows: bool,
    /// The caller already validated and derived every teardrop intent.
    skip_teardrops: bool,
    copper_order: Option<Vec<uuid::Uuid>>,
    definition_cursor: Option<crate::board::definition::Key>,
    padstack_definitions: BTreeSet<crate::board::definition::Key>,
    has_stitch_groups: bool,
    has_via_protection: bool,
    placement_format: BoardPlacementFormat,
    drawing_format: BoardDrawingFormat,
}

/// Board write features gathered one footprint at a time by the incremental validator.
#[derive(Clone, Copy, Default)]
struct BoardPlacementFormat {
    has_board_only: bool,
    has_pad_overrides: bool,
    /// Whether a board-local pad override carries separate paste openings (board format 67).
    has_windowed_overrides: bool,
}

impl BoardPlacementFormat {
    /// Record the placement fields that require a newer board header.
    fn observe(&mut self, footprint: &Footprint) {
        self.has_board_only |= footprint.board_reference.is_some();
        self.has_pad_overrides |= !footprint.pad_overrides.is_empty();
        self.has_windowed_overrides |= footprint.pad_overrides.values().any(crate::board::definition::RectPad::has_paste_openings);
    }
}

/// Board write features gathered one drawing at a time by the incremental validator.
#[derive(Clone, Copy, Default)]
struct BoardDrawingFormat {
    has_curved: bool,
    has_text: bool,
    has_filled: bool,
    has_code: bool,
}

impl BoardDrawingFormat {
    /// Record the drawing fields that require a newer board header.
    fn observe(&mut self, drawing: &crate::board::drawing::Drawing) {
        self.has_curved |= !drawing.arcs.is_empty();
        self.has_text |= drawing.text.is_some();
        self.has_filled |= drawing.filled;
        self.has_code |= drawing.code.is_some();
    }
}

fn has_jumper_waiver(waivers: &[crate::board::drc::waivers::Waiver]) -> bool {
    waivers.iter().any(|w| w.kind == crate::board::drc::Kind::JumperNets)
}

// A class or request limit can produce a waiver even without saved board limits.
fn has_hole_limit_waiver(waivers: &[crate::board::drc::waivers::Waiver]) -> bool {
    use crate::board::drc::Kind;
    waivers.iter().any(|w| matches!(w.kind, Kind::PlatedDrill | Kind::PlatedSlotWidth | Kind::NonPlatedDrill | Kind::NonPlatedSlotWidth))
}

/// A non-default removal limit takes precedence (format 102), followed by outline ties (101),
/// then jumper waivers (100). Otherwise a blind or buried via needs
/// format 99. Otherwise a non-default drill or slot limit needs format 98, as does a waiver for one. Otherwise waivers need 97 and hatching needs 95.
/// Otherwise readable text needs format 94. Otherwise a matching-group pair
/// member or pair skew limit needs format 93, otherwise a parallel run limit needs format 92, otherwise a code drawing needs format 91, otherwise Keep layout needs format 90, and each carries every lower record optionally. Otherwise
/// a matching-group path member needs format 89, then a solder mask rule needs format 88. A relation witness on a slanted edge
/// needs format 87, which carries every record below optionally, via stitch groups and drawing arcs
/// included. Otherwise a via stitch group needs format 86, which carries every record
/// below optionally, drawing arcs included. Without either, drawing arcs need format 85, which
/// carries all other current records, including reference intent. Without those, exact review
/// lineage uses 84 and reference intent uses 83. Otherwise a nonempty set of reference-only
/// relations uses 96. For boards without relations or with a driving row:
///
/// | Zone minimum width | Island area limit | Driving relation | Multi-layer zone | Matching groups | Solder mask entry | Format |
/// |--------------------|-------------------|------------------|------------------|-----------------|-------------------|--------|
/// | yes                | yes               | any              | any              | any             | any               | 82     |
/// | any                | yes               | yes              | any              | any             | any               | 82     |
/// | no                 | yes               | no               | yes              | any             | any               | 81     |
/// | no                 | yes               | no               | no               | any             | any               | 73     |
/// | any                | no                | yes              | any              | any             | any               | 80     |
/// | yes                | no                | no               | yes              | any             | any               | 75     |
/// | yes                | no                | no               | any              | yes             | any               | 75     |
/// | yes                | no                | no               | any              | any             | yes               | 75     |
/// | no                 | no                | no               | yes              | yes             | any               | 79     |
/// | no                 | no                | no               | yes              | any             | yes               | 79     |
/// | no                 | no                | no               | yes              | no              | no                | 70     |
/// | no                 | no                | no               | no               | any             | yes               | 72     |
/// | no                 | no                | no               | no               | yes             | no                | 71     |
/// | yes                | no                | no               | no               | no              | no                | 69     |
///
/// Below those, via protection needs format 68 and a windowed pad override format 67. Metered
/// writers supply via-feature, placement and drawing facts from their existing validation passes
/// without rescanning.
fn board_write_format(
    board: &Board,
    has_stitch_groups: bool,
    has_via_protection: bool,
    placement_format: impl FnOnce() -> BoardPlacementFormat,
    drawing_format: impl FnOnce() -> BoardDrawingFormat,
) -> &'static str {
    let drawings = drawing_format();
    let placements = placement_format();
    let min_width = board.zones.iter().any(|zone| zone.options.min_width_nm != 0);
    let multi_layer_zone = board.zones.iter().any(|zone| zone.layers.len() > 1);
    let island_area = board.zones.iter().any(|zone| zone.options.min_unconnected_island_area_nm2 > 0);
    let has_solder_mask = board.setup.as_ref().is_some_and(crate::board::setup::BoardSetup::has_solder_mask);
    let has_groups = !board.matching_groups.is_empty();
    let has_driving = board.relations.as_deref().is_some_and(crate::board::relations::Relations::has_driving);
    if board.removal_limit.is_some() {
        REMOVAL_LIMIT_BOARD_FORMAT
    } else if board.zones.iter().any(|zone| zone.outline_tie.is_some()) {
        TIED_PLANE_BOARD_FORMAT
    } else if has_jumper_waiver(&board.waivers) {
        JUMPER_WAIVER_BOARD_FORMAT
    } else if board.vias.iter().any(|via| via.span.is_some()) {
        VIA_SPAN_BOARD_FORMAT
    } else if board.rules.as_ref().is_some_and(|rules| rules.values.has_hole_limits()) || has_hole_limit_waiver(&board.waivers) {
        HOLE_LIMIT_BOARD_FORMAT
    } else if !board.waivers.is_empty() {
        WAIVER_BOARD_FORMAT
    } else if board.zones.iter().any(|zone| zone.options.hatch.is_some()) {
        HATCHED_ZONE_BOARD_FORMAT
    } else if board.silkscreen.is_some_and(|settings| !settings.text_readability.is_default()) {
        READABLE_TEXT_BOARD_FORMAT
    } else if crate::board::matching_groups::has_pair_matching(&board.matching_groups) {
        PAIR_MEMBER_BOARD_FORMAT
    } else if board.rules.as_ref().is_some_and(|rules| !rules.parallel_runs.is_empty()) {
        PARALLEL_RUN_BOARD_FORMAT
    } else if drawings.has_code {
        CODE_DRAWING_BOARD_FORMAT
    } else if board.dimension_follow == crate::board::relations::Follow::KeepLayout {
        DIMENSION_FOLLOW_BOARD_FORMAT
    } else if crate::board::matching_groups::has_path_members(&board.matching_groups) {
        PATH_MEMBER_BOARD_FORMAT
    } else if board.rules.as_ref().is_some_and(crate::board::rules::Settings::has_mask_rule) {
        MASK_RULE_BOARD_FORMAT
    } else if board.relations.as_deref().is_some_and(crate::board::relations::Relations::has_slanted) {
        SLANTED_RELATION_BOARD_FORMAT
    } else if has_stitch_groups {
        STITCH_GROUP_BOARD_FORMAT
    } else if drawings.has_curved {
        CURVED_DRAWING_BOARD_FORMAT
    } else if board.reference_intent.has_exact_lineage() {
        EXACT_REFERENCE_REVIEW_BOARD_FORMAT
    } else if !board.reference_intent.is_empty() {
        REFERENCE_INTENT_BOARD_FORMAT
    } else if board.relations.is_some() && !has_driving {
        RELATIONS_BOARD_FORMAT
    } else if island_area && (min_width || has_driving) {
        COMBINED_ISLAND_AREA_BOARD_FORMAT
    } else if island_area && multi_layer_zone {
        MULTI_LAYER_ISLAND_AREA_BOARD_FORMAT
    } else if island_area {
        UNCONNECTED_ISLAND_AREA_BOARD_FORMAT
    } else if has_driving {
        DRIVING_RELATION_BOARD_FORMAT
    } else if min_width && (multi_layer_zone || has_solder_mask || has_groups) {
        MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT
    } else if multi_layer_zone && (has_solder_mask || has_groups) {
        MATCHING_MULTI_LAYER_BOARD_FORMAT
    } else if has_solder_mask {
        SOLDER_MASK_BOARD_FORMAT
    } else if has_groups {
        MATCHING_GROUP_BOARD_FORMAT
    } else if multi_layer_zone {
        MULTI_LAYER_ZONE_BOARD_FORMAT
    } else if min_width {
        ZONE_MIN_WIDTH_BOARD_FORMAT
    } else if board.via_protection.is_some() || has_via_protection {
        VIA_PROTECTION_BOARD_FORMAT
    } else if placements.has_windowed_overrides {
        WINDOWED_PASTE_BOARD_FORMAT
    } else if !board.local_nets.is_empty() {
        LOCAL_NETS_BOARD_FORMAT
    } else if drawings.has_text {
        BOARD_TEXT_FORMAT
    } else if !board.pour_keepouts.is_empty() {
        POUR_KEEPOUT_BOARD_FORMAT
    } else if board.zones.iter().any(|zone| !zone.holes.is_empty()) {
        ZONE_HOLES_BOARD_FORMAT
    } else if drawings.has_filled {
        FILLED_DRAWING_BOARD_FORMAT
    } else if placements.has_board_only {
        BOARD_ONLY_FORMAT
    } else if board.pad_override_format || placements.has_pad_overrides {
        PAD_OVERRIDE_BOARD_FORMAT
    } else {
        CURRENT_BOARD_FORMAT
    }
}

impl BoardChecks {
    /// Whether the arc or teardrop checks need the board's copper identities.
    fn needs_copper_ids(&self, board: &crate::board::Board) -> bool {
        !board.arcs.is_empty() || (!self.skip_teardrops && !board.teardrops.is_empty())
    }

    /// Lower bound on this pass's steps from list lengths alone. The identity-set release counts
    /// one step here and takes one more per collected identity and teardrop site; when any pinned
    /// definition carries pad stacks, the closing pad-stack set release adds one step per such
    /// definition plus its end step.
    fn steps_lower_bound(&self, project: &Project) -> usize {
        let board = &project.board;
        let zones = if self.skip_zone_rows { 0 } else { board.zones.len() };
        let definitions = board.definitions.len();
        let footprints = board.footprints().len();
        let drawings = usize::from(board.drawings.as_ref().is_some_and(|data| !data.items.is_empty()));
        // The intent's plane defaults, signals and saved reviews each validate one row per
        // step; an absent intent consumes none.
        let intent_rows = if board.reference_intent.is_empty() {
            0
        } else {
            board
                .reference_intent
                .plane_default_count()
                .saturating_add(board.reference_intent.signal_count())
                .saturating_add(board.reference_intent.review_count())
        };
        if !self.needs_copper_ids(board) {
            return 4usize
                .saturating_add(zones)
                .saturating_add(definitions)
                .saturating_add(footprints)
                .saturating_add(drawings)
                .saturating_add(intent_rows);
        }
        let teardrops = if self.skip_teardrops { 0 } else { board.teardrops.len() };
        9usize
            .saturating_add(zones)
            .saturating_add(board.tracks.len())
            .saturating_add(board.vias.len())
            .saturating_add(board.arcs.len())
            .saturating_add(teardrops)
            .saturating_add(definitions)
            .saturating_add(footprints)
            .saturating_add(drawings)
            .saturating_add(intent_rows)
    }

    /// Check one pour-keepout edge batch or topology, check one board row, or release one membership entry.
    fn step(&mut self, project: &Project) -> Result<bool, String> {
        let board = &project.board;
        match self.phase {
            0 => {
                self.zones.check_count(project)?;
                if !self.keepouts.step(project)? {
                    return Ok(false);
                }
                // Only the framing runs here; the intent's own rows validate one row per
                // step in the closing phases so a large catalog stays resumable.
                if !board.reference_intent.is_empty() {
                    self.intent_positions = Some(crate::board::reference_intent::framing_positions(board.setup.as_ref())?);
                }
                self.copper_order = board.setup.as_ref().map(crate::board::padstack::copper_order);
                self.advance();
            }
            1 => {
                if let Some(zone) = board.zones.get(self.index).filter(|_| !self.skip_zone_rows) {
                    self.zones.row(project, zone)?;
                    self.index += 1;
                } else {
                    if board.arcs.len() > crate::board::arc::MAX_ARCS {
                        return Err(format!("a board can hold at most {} circular arcs", crate::board::arc::MAX_ARCS));
                    }
                    self.advance();
                    if !self.needs_copper_ids(board) {
                        // Only arc and teardrop checks use copper identities; skip tracks, and skip
                        // vias too when none are present to carry stitch groups or via protection.
                        self.phase = if board.vias.is_empty() { 7 } else { 3 };
                    }
                }
            }
            2 => {
                if let Some(track) = board.tracks.get(self.index) {
                    if self.needs_copper_ids(board) {
                        self.copper_ids.insert(track.id);
                    }
                    self.index += 1;
                } else {
                    self.advance();
                }
            }
            3 => {
                let needs_copper_ids = self.needs_copper_ids(board);
                if let Some(via) = board.vias.get(self.index) {
                    if needs_copper_ids {
                        self.copper_ids.insert(via.id);
                    }
                    self.has_via_protection |= via.protection.is_some();
                    if via.stitch_group.is_some() {
                        if board.setup.is_none() {
                            return Err("board.json: via stitch groups require a board setup.".into());
                        }
                        self.has_stitch_groups = true;
                        if !needs_copper_ids {
                            // Copper identities are unused and the stitch-group format is decided.
                            self.phase = 7;
                            self.index = 0;
                            return Ok(false);
                        }
                    }
                    self.index += 1;
                } else if !needs_copper_ids {
                    self.phase = 7;
                    self.index = 0;
                } else {
                    self.advance();
                }
            }
            4 => {
                if let Some(arc) = board.arcs.get(self.index) {
                    crate::board::arc::validate_row(project, arc, &mut self.copper_ids)?;
                    self.index += 1;
                } else {
                    self.advance();
                }
            }
            5 => {
                if let Some(intent) = board.teardrops.get(self.index).filter(|_| !self.skip_teardrops) {
                    if self.index == 0 {
                        if board.teardrops.len() > crate::board::teardrop::edit::MAX_INTENTS {
                            return Err("too many or non-unique teardrop identities".into());
                        }
                        if !board.arcs.is_empty() {
                            return Err("teardrop checking does not support boards with circular copper arcs".into());
                        }
                    } else if board.teardrops.get(self.index - 1).is_none_or(|previous| previous.id >= intent.id) {
                        return Err("too many or non-unique teardrop identities".into());
                    }
                    let view = project.board_target().and_then(|target| project.board_view(target)).ok_or("teardrops require a physical board")?;
                    if view.setup().is_none() {
                        return Err("teardrops require a copper board setup".into());
                    }
                    if self.copper_ids.contains(&intent.id) || !self.teardrop_sites.insert((intent.via, intent.track)) {
                        return Err("duplicate teardrop attachment or copper identity".into());
                    }
                    intent
                        .on(view.target)
                        .derive(view)
                        .map_err(|error| format!("invalid teardrop {}: {}", intent.id, crate::board::teardrop::reason_name(error)))?;
                    self.index += 1;
                } else {
                    self.advance();
                }
            }
            6 => {
                if self.copper_ids.pop_first().is_none() && self.teardrop_sites.pop_first().is_none() {
                    self.advance();
                }
            }
            7 => {
                let next = self.definition_cursor.as_ref().map_or_else(
                    || board.definitions.first_key_value(),
                    |key| board.definitions.range((std::ops::Bound::Excluded(key), std::ops::Bound::Unbounded)).next(),
                );
                if let Some((key, definition)) = next {
                    if definition.has_padstacks() {
                        self.padstack_definitions.insert(key.clone());
                    }
                    self.definition_cursor = Some(key.clone());
                } else {
                    self.definition_cursor = None;
                    self.advance();
                }
            }
            8 => {
                if let Some(footprint) = board.footprints().get(self.index) {
                    let has_padstacks =
                        !self.padstack_definitions.is_empty() && footprint.key().is_some_and(|key| self.padstack_definitions.contains(&key));
                    crate::board::padstack::validate_footprint(board, footprint, self.copper_order.as_deref(), has_padstacks)?;
                    crate::board::footprint_rule_area::validate_placement(board, footprint, self.copper_order.as_deref().unwrap_or_default())?;
                    self.placement_format.observe(footprint);
                    self.index += 1;
                } else if !self.padstack_definitions.is_empty() {
                    self.advance();
                } else {
                    return Ok(self.after_definitions(board));
                }
            }
            9 => {
                if self.padstack_definitions.pop_first().is_none() {
                    return Ok(self.after_definitions(board));
                }
            }
            // One plane-default row per step: the layer must be copper and the net readable.
            10 => {
                let intent = &board.reference_intent;
                if let (Some(positions), Some(row)) = (self.intent_positions.as_ref(), intent.plane_default_row(self.index)) {
                    intent.validate_plane_default_row(row, positions, &project.net_registry, None)?;
                    self.index += 1;
                    return Ok(false);
                }
                self.advance();
            }
            // One profile signal row per step: the signal layer and its sides resolve, sit on
            // their side of it, and each side's net is readable.
            11 => {
                let intent = &board.reference_intent;
                if let (Some(positions), Some((profile, signal))) = (self.intent_positions.as_ref(), intent.signal_at(self.index)) {
                    intent.validate_signal_row(profile, signal, positions, &project.net_registry, None)?;
                    self.index += 1;
                    return Ok(false);
                }
                self.advance();
            }
            // One saved review row per step: it still names a binding the intent carries.
            12 => {
                if self.intent_positions.is_some() && self.index < board.reference_intent.review_count() {
                    board.reference_intent.validate_review_row(self.index)?;
                    self.index += 1;
                    return Ok(false);
                }
                return Ok(self.enter_drawings(board));
            }
            // One drawing per step gathers the write-format facts; the first code settles the
            // highest header a drawing needs, so the scan stops there.
            BOARD_DRAWING_CHECK_PHASE => {
                if let Some(item) = board.drawings.as_ref().and_then(|data| data.items.get(self.index)) {
                    self.drawing_format.observe(item);
                    if self.drawing_format.has_code {
                        return Ok(true);
                    }
                    self.index += 1;
                } else {
                    return Ok(true);
                }
            }
            _ => return Err("Unexpected board check phase.".into()),
        }
        Ok(false)
    }

    fn advance(&mut self) {
        self.phase += 1;
        self.index = 0;
    }

    /// After the definitions and their pad-stack set: the reference-intent rows when the board
    /// carries intent, else the drawing scan. Returns whether the pass is complete.
    fn after_definitions(&mut self, board: &Board) -> bool {
        if self.intent_positions.is_some() {
            self.phase = 10;
            self.index = 0;
            false
        } else {
            self.enter_drawings(board)
        }
    }

    /// Start the drawing scan when the board has drawings. Returns whether the pass is complete.
    fn enter_drawings(&mut self, board: &Board) -> bool {
        if board.drawings.as_ref().is_some_and(|data| !data.items.is_empty()) {
            self.phase = BOARD_DRAWING_CHECK_PHASE;
            self.index = 0;
            false
        } else {
            true
        }
    }
}

/// The native drawing and copper arrays are used both by Save and by the board byte meter.
#[derive(Default)]
struct BoardRows {
    phase: u8,
    index: usize,
    test_point_pad: Option<String>,
    wrote_test_point: bool,
}

impl BoardRows {
    /// Lower bound on this pass's steps from list lengths alone: one per graphics layer and item,
    /// zone, pour keepout, arc, teardrop, track, footprint, via and local-net row plus the delimiters,
    /// and the reference-intent framing with its plane-default, profile and reviewed-lineage rows.
    /// Each test-point mark on a footprint pad adds one more step, found only while stepping.
    fn steps_lower_bound(board: &crate::board::Board) -> usize {
        let list = |len: usize| if len == 0 { 1 } else { len.saturating_add(2) };
        let graphics = board.drawings.as_ref().map_or(0, |graphics| graphics.layers.len().saturating_add(graphics.items.len()).saturating_add(2));
        // The intent object frames its three sibling lists; an absent intent consumes no step.
        let intent = if board.reference_intent.is_empty() {
            0
        } else {
            list(board.reference_intent.intent().plane_defaults().len())
                .saturating_add(list(board.reference_intent.intent().profiles().len()))
                .saturating_add(list(board.reference_intent.reviewed_lineage().len()))
                .saturating_add(2)
        };
        1usize
            .saturating_add(graphics)
            .saturating_add(list(board.zones.len()))
            .saturating_add(list(board.pour_keepouts.len()))
            .saturating_add(list(board.arcs.len()))
            .saturating_add(list(board.teardrops.len()))
            .saturating_add(list(board.tracks.len()))
            .saturating_add(list(board.vias.len()))
            .saturating_add(board.footprints().len().saturating_add(1))
            .saturating_add(board.vias.len().saturating_add(1))
            .saturating_add(list(board.local_nets.rows().len()))
            .saturating_add(intent)
            .saturating_add(1)
    }

    /// Advance by a single item or delimiter, maintaining the original field order.
    fn step(&mut self, bytes: &mut impl Write, board: &crate::board::Board) -> Result<bool, String> {
        match self.phase {
            0 => {
                if board.drawings.is_some() {
                    bytes.write_all(b"  \"graphics\": {\n    \"layers\": [\n").map_err(|error| error.to_string())?;
                    self.phase = 1;
                } else {
                    self.phase = 3;
                }
            }
            1 => {
                let graphics = board.drawings.as_ref().ok_or("Missing board graphics during encoding.")?;
                if self.row(bytes, &graphics.layers)? {
                    bytes.write_all(b"    ],\n    \"items\": [\n").map_err(|error| error.to_string())?;
                    self.advance();
                }
            }
            2 => {
                let graphics = board.drawings.as_ref().ok_or("Missing board graphics during encoding.")?;
                if self.row(bytes, &graphics.items)? {
                    bytes.write_all(b"    ]\n  },\n").map_err(|error| error.to_string())?;
                    self.advance();
                }
            }
            3 => self.optional_rows(bytes, b"  \"zones\": [\n", &board.zones)?,
            4 => self.optional_rows(bytes, b"  \"arcs\": [\n", &board.arcs)?,
            5 => self.optional_rows(bytes, b"  \"teardrops\": [\n", &board.teardrops)?,
            6 => self.optional_rows(bytes, TRACKS_OPEN, &board.tracks)?,
            7 => self.optional_rows(bytes, VIAS_OPEN, &board.vias)?,
            8 => {
                use std::ops::Bound::{Excluded, Unbounded};
                if let Some(footprint) = board.footprints().get(self.index) {
                    let after = self.test_point_pad.as_deref().map_or(Unbounded, Excluded);
                    if let Some((pad, &flags)) = footprint.test_points.range::<str, _>((after, Unbounded)).next() {
                        self.test_point(bytes, crate::board::test_points::Record::pad(footprint.id, pad.clone(), flags))?;
                        self.test_point_pad = Some(pad.clone());
                    } else {
                        self.index += 1;
                        self.test_point_pad = None;
                    }
                } else {
                    self.advance();
                }
            }
            9 => {
                if let Some(via) = board.vias.get(self.index) {
                    if !via.test_points.is_empty() {
                        self.test_point(bytes, crate::board::test_points::Record::via(via.id, via.test_points))?;
                    }
                    self.index += 1;
                } else {
                    if self.wrote_test_point {
                        bytes.write_all(b"  ],\n").map_err(|error| error.to_string())?;
                    }
                    self.advance();
                }
            }
            10 => self.optional_rows(bytes, b"  \"pour_keepouts\": [\n", &board.pour_keepouts)?,
            11 => self.optional_rows(bytes, b"  \"local_nets\": [\n", board.local_nets.rows())?,
            12 => {
                if board.reference_intent.is_empty() {
                    // An absent intent writes no field, so it must not consume a step either.
                    self.phase = 17;
                    return self.step(bytes, board);
                }
                bytes.write_all(b"  \"reference_intent\": {\n").map_err(|error| error.to_string())?;
                self.advance();
            }
            13 => self.optional_rows_with_end(
                bytes,
                b"    \"plane_defaults\": [\n",
                if board.reference_intent.intent().profiles().is_empty() && board.reference_intent.reviewed_lineage().is_empty() {
                    b"    ]\n"
                } else {
                    b"    ],\n"
                },
                board.reference_intent.intent().plane_defaults(),
            )?,
            14 => self.optional_rows_with_end(
                bytes,
                b"    \"profiles\": [\n",
                if board.reference_intent.reviewed_lineage().is_empty() { b"    ]\n" } else { b"    ],\n" },
                board.reference_intent.intent().profiles(),
            )?,
            15 => self.optional_rows_with_end(bytes, b"    \"reviewed_lineage\": [\n", b"    ]\n", board.reference_intent.reviewed_lineage())?,
            16 => {
                bytes.write_all(b"  },\n").map_err(|error| error.to_string())?;
                self.advance();
            }
            17 => {
                let open: &[u8] = if board.assignments.is_empty() { b"  \"footprints\": [\n" } else { b"  \"assignments\": [\n" };
                bytes.write_all(open).map_err(|error| error.to_string())?;
                return Ok(true);
            }
            _ => return Err("Unexpected board array phase.".into()),
        }
        Ok(false)
    }

    /// Open the optional array only at the first mark; even unmarked placements are visited one per step.
    fn test_point(&mut self, bytes: &mut impl Write, mark: crate::board::test_points::Record) -> Result<(), String> {
        let mut first = !self.wrote_test_point;
        if first {
            bytes.write_all(b"  \"test_points\": [\n").map_err(|error| error.to_string())?;
        }
        record(bytes, &mut first, &mark)?;
        self.wrote_test_point = true;
        Ok(())
    }

    /// A row in an always-present list; report when its closing delimiter is next.
    fn row<T: Serialize>(&mut self, bytes: &mut impl Write, values: &[T]) -> Result<bool, String> {
        let Some(row) = values.get(self.index) else { return Ok(true) };
        record(bytes, &mut (self.index == 0), row)?;
        self.index += 1;
        Ok(false)
    }

    /// An optional list adds its native opening delimiter before doing any item work.
    fn optional_rows<T: Serialize>(&mut self, bytes: &mut impl Write, prefix: &[u8], values: &[T]) -> Result<(), String> {
        self.optional_rows_with_end(bytes, prefix, LIST_END, values)
    }

    /// Support both top-level and nested lists with the same per-row framing and metering.
    fn optional_rows_with_end<T: Serialize>(&mut self, bytes: &mut impl Write, prefix: &[u8], end: &[u8], values: &[T]) -> Result<(), String> {
        if values.is_empty() {
            self.advance();
        } else if self.index == 0 {
            bytes.write_all(prefix).map_err(|error| error.to_string())?;
            self.index = 1;
        } else if let Some(row) = values.get(self.index - 1) {
            record(bytes, &mut (self.index == 1), row)?;
            self.index += 1;
        } else {
            bytes.write_all(end).map_err(|error| error.to_string())?;
            self.advance();
        }
        Ok(())
    }

    fn advance(&mut self) {
        self.phase += 1;
        self.index = 0;
    }
}

const TRACKS_OPEN: &[u8] = b"  \"tracks\": [\n";
const VIAS_OPEN: &[u8] = b"  \"vias\": [\n";
const LIST_END: &[u8] = b"  ],\n";
const RECORD_INDENT: &[u8] = b"    ";
const RECORD_END: &[u8] = b"\n";
const RECORD_SEPARATOR: &[u8] = b"\n    ,\n";

/// Keep commas on their own lines so adding a record never rewrites the previous record.
fn start_record(bytes: &mut impl Write, first: &mut bool) -> Result<(), String> {
    if !*first {
        bytes.write_all(RECORD_SEPARATOR).map_err(|error| error.to_string())?;
    }
    *first = false;
    bytes.write_all(RECORD_INDENT).map_err(|error| error.to_string())
}

/// Emit one compact native row between the standard indentation and newline without updating
/// test write-step counters.
fn write_record(bytes: &mut impl Write, first: &mut bool, value: &impl Serialize) -> Result<(), String> {
    start_record(bytes, first)?;
    serde_json::to_writer(&mut *bytes, value).map_err(|e| e.to_string())?;
    bytes.write_all(RECORD_END).map_err(|error| error.to_string())
}

/// Write one optional native board array with the exact framing of [`BoardRows::optional_rows_with_end`].
fn write_optional_rows_with_end<T: Serialize>(bytes: &mut impl Write, prefix: &[u8], end: &[u8], values: &[T]) -> Result<(), String> {
    if values.is_empty() {
        return Ok(());
    }
    bytes.write_all(prefix).map_err(|error| error.to_string())?;
    let mut first = true;
    for row in values {
        write_record(bytes, &mut first, row)?;
    }
    bytes.write_all(end).map_err(|error| error.to_string())
}

/// Emit one compact native row between the standard indentation and newline.
fn record(bytes: &mut impl Write, first: &mut bool, value: &impl Serialize) -> Result<(), String> {
    #[cfg(test)]
    BOARD_RECORD_WRITES.with(|count| count.set(count.get().saturating_add(1)));
    write_record(bytes, first, value)
}

/// Serialize a small header field without introducing unstable object ordering.
fn json(value: &impl Serialize) -> Result<String, String> {
    serde_json::to_string(value).map_err(|e| e.to_string())
}

/// Reuse the saved-symbol field order while making each array separator independent of its
/// previous record. Removing the legacy embedding indentation makes this a standalone file.
fn saved_document(bytes: &mut Vec<u8>, definition: &crate::schematic::SymbolDefinition) -> Result<(), String> {
    let mut embedded = Vec::new();
    crate::library::write_saved_copy(&mut embedded, definition)?;
    let text = std::str::from_utf8(&embedded).map_err(|e| e.to_string())?;
    for line in text.lines() {
        let line = line.strip_prefix("      ").unwrap_or(line);
        let record = line.strip_suffix(',').unwrap_or(line);
        bytes.extend_from_slice(record.as_bytes());
        bytes.push(b'\n');
        if line.ends_with(',') {
            let indent = &line[..line.len() - line.trim_start().len()];
            bytes.extend_from_slice(indent.as_bytes());
            bytes.extend_from_slice(b",\n");
        }
    }
    Ok(())
}

/// Write a nonempty parameter list as a top-level field, one parameter per line so a changed
/// value changes one line. An empty list writes nothing.
fn write_parameters(bytes: &mut Vec<u8>, parameters: &crate::parameters::Parameters) -> Result<(), String> {
    if parameters.is_empty() {
        return Ok(());
    }
    bytes.extend_from_slice(b"  \"parameters\": {\n");
    for (index, (name, value)) in parameters.iter().enumerate() {
        let comma = if index + 1 == parameters.len() { "" } else { "," };
        writeln!(bytes, "    {}: {}{comma}", json(name)?, json(value)?).map_err(|e| e.to_string())?;
    }
    bytes.extend_from_slice(b"  },\n");
    Ok(())
}

/// Begin a sheet in the selected format, retaining any authored paper and its parameters.
/// Bus labels use the existing `net_labels` array.
fn sheet_header(bytes: &mut Vec<u8>, sheet: &crate::sheets::SchematicSheet, format: &str) -> Result<(), String> {
    write!(bytes, "{{\n  \"format\": \"{format}\",\n  \"id\": \"{}\",\n", sheet.sheet_id).map_err(|e| e.to_string())?;
    if let Some(page) = sheet.page {
        writeln!(bytes, "  \"page\": {},", json(&page.record())?).map_err(|e| e.to_string())?;
        write_parameters(bytes, &sheet.parameters)?;
    } else if !sheet.parameters.is_empty() {
        return Err("sheet parameters require paper".into());
    }
    bytes.extend_from_slice(b"  \"net_labels\": [\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::DocumentsEncoder;
    use crate::{Session, board::update::INITIALIZE_BASELINE};
    use serde_json::json;

    /// Closing the project and starting its first sheet is one metered transition.
    #[test]
    fn metered_step_counts_both_sides_of_a_document_transfer() {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let mut encoder = DocumentsEncoder::validate_save(session.snapshot().unwrap());
        loop {
            let before = encoder.bytes.len();
            let (finished, delta) = encoder.step_metered().unwrap();
            assert!(!finished);
            if let Some(entry) = encoder.documents.get(super::ENTRY_POINT) {
                assert!(before > 0 && !encoder.bytes.is_empty());
                assert_eq!(delta, entry.len() - before + encoder.bytes.len());
                break;
            }
        }
    }

    #[test]
    fn size_preflight_borrows_retained_assets_and_counts_their_actual_sizes() {
        use std::sync::Arc;

        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let mut snapshot = session.snapshot().unwrap();
        let assets = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).asset_payloads);
        let (ordinary, _) = crate::persistence::assets::store(assets, vec![1, 2, 3]).unwrap();
        let model = |digit: &str| format!("assets/{}.step", digit.repeat(64));
        for digit in ["a", "b", "c"] {
            assets.insert(model(digit), Arc::from([4, 5]));
        }
        let at_assets = |mut encoder: DocumentsEncoder| {
            encoder.phase = super::ASSET_PAYLOADS;
            encoder.footprint_steps.insert(model("a"));
            encoder.embedded_models = Some([(model("b"), 2)].into());
            encoder
        };
        let mut save = at_assets(DocumentsEncoder::new(snapshot.clone()));
        let saved = save.step(32).unwrap().unwrap();
        let mut probe = at_assets(DocumentsEncoder::size_preflight(snapshot.clone()));
        let counted = probe.step(32).unwrap().unwrap();
        assert!(counted.keys().eq(saved.keys()));
        assert_eq!(counted.len(), 3);
        assert!(!counted.contains_key(&model("c")));
        assert!(counted.values().all(Vec::is_empty));
        assert_eq!(probe.folder_bytes, saved[&ordinary].len());
        assert_eq!(probe.folder_bytes, save.folder_bytes);

        let mut validation = at_assets(DocumentsEncoder::validate_save(snapshot.clone()));
        assert!(matches!(validation.registry_check, super::RegistryCheck::Full));
        assert_eq!(validation.step(32).unwrap().unwrap(), counted);
        assert_eq!(validation.folder_bytes, save.folder_bytes);

        for encoder in [DocumentsEncoder::size_preflight(snapshot.clone()), DocumentsEncoder::validate_save(snapshot)] {
            let mut over = at_assets(encoder);
            over.folder_bytes = super::MAX_DOCUMENTS_BYTES - 2;
            assert_eq!(over.step(32).unwrap_err(), "project exceeds the document count or total size limit");
        }
    }

    /// The first embedded write counts against the board limit before phase 34 finishes.
    #[test]
    fn incomplete_baseline_step_checks_board_document_size() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
        let snapshot = session.snapshot().unwrap();
        assert!(snapshot.board.baseline.is_some());

        let at_baseline = || {
            let mut encoder = DocumentsEncoder::new(snapshot.clone());
            for _ in 0..128 {
                assert!(encoder.step(1).unwrap().is_none());
                if encoder.phase == 34 {
                    break;
                }
            }
            assert_eq!(encoder.phase, 34);
            encoder
        };
        let mut reference = at_baseline();
        let mut fits = at_baseline();
        let mut too_large = at_baseline();
        let board_header_len = reference.bytes.len();
        let checked = (0..32).any(|_| {
            assert!(reference.step(1).unwrap().is_none());
            assert_eq!(reference.phase, 34, "the baseline must still be incomplete");
            let written = reference.bytes.len();
            assert!(fits.step_records(1, written).unwrap().is_none());
            assert_eq!(fits.bytes, reference.bytes);
            if written == board_header_len {
                assert!(too_large.step_records(1, written).unwrap().is_none());
                return false;
            }
            assert_eq!(
                too_large.step_records(1, written - 1).unwrap_err(),
                format!("limit document_bytes ({}) exceeded: count {written}", written - 1)
            );
            assert!(too_large.size_limit_exceeded);
            assert_eq!(too_large.phase, 34);
            true
        });
        assert!(checked, "the empty baseline must start emitting within the step bound");
    }

    /// Each board relation consumes one encoder step and counts against the board limit before phase 34.
    #[test]
    fn incomplete_relations_step_checks_board_document_size() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        for x in [0_i64, 10_000_000] {
            session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":session.revision()})).unwrap();
            let id = *session.project().unwrap().components.keys().next_back().unwrap();
            let def = crate::board::definition::basic_components("resistor-0402").unwrap();
            session
                .apply(
                    crate::ASSIGN_FOOTPRINT,
                    &json!({
                        "component": format!("component-{id}"),
                        "library": def.library,
                        "definition": def.id,
                        "definition_revision": def.revision,
                        "mapping": {"1": "1", "2": "2"},
                        "expected_revision": session.revision(),
                    }),
                )
                .unwrap();
            session
                .apply(
                    crate::PLACE_ASSIGNED_FOOTPRINT,
                    &json!({
                        "component": format!("component-{id}"),
                        "x_nm": x + 3_000_000,
                        "y_nm": 2_000_000 + x / 2,
                        "expected_revision": session.revision(),
                    }),
                )
                .unwrap();
        }
        let fp = |session: &mut Session, index: usize| {
            let id = session.project().unwrap().board.footprints()[index].id;
            let features = session.execute(crate::board::relations::commands::FEATURES, &json!({"fp": format!("footprint-{id}")})).unwrap();
            features["features"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|item| (item["reference"]["tag"] == "fp.origin").then(|| item["reference"].clone()))
                .unwrap()
        };
        let first_fp = fp(&mut session, 0);
        let second_fp = fp(&mut session, 1);
        for kind in ["horizontal", "vertical"] {
            session
                .execute(
                    crate::board::relations::commands::ADD,
                    &json!({"expected_revision": session.revision(), "relation": {"kind": kind, "refs": [first_fp, second_fp]}}),
                )
                .unwrap();
        }
        let snapshot = session.snapshot().unwrap();
        assert_eq!(snapshot.board.relations.as_ref().unwrap().relations.len(), 2);

        let at_relations = || {
            let mut encoder = DocumentsEncoder::new(snapshot.clone());
            for _ in 0..128 {
                assert!(encoder.step(1).unwrap().is_none());
                if encoder.phase == super::BOARD_RELATIONS {
                    break;
                }
            }
            assert_eq!(encoder.phase, super::BOARD_RELATIONS);
            encoder
        };
        let mut reference = at_relations();
        let mut fits = at_relations();
        let mut too_large = at_relations();
        assert!(reference.step(1).unwrap().is_none());
        assert_eq!(reference.phase, super::BOARD_RELATIONS, "second relation must still be pending");
        let written = reference.bytes.len();
        assert!(fits.step_records(1, written).unwrap().is_none());
        assert_eq!(fits.bytes, reference.bytes);
        let expected = format!("limit document_bytes ({}) exceeded: count {written}", written - 1);
        assert_eq!(too_large.step_records(1, written - 1).unwrap_err(), expected);
        assert!(too_large.size_limit_exceeded);
        assert_eq!(too_large.phase, super::BOARD_RELATIONS);
        assert!(reference.step(1).unwrap().is_none());
        assert_eq!(reference.phase, super::BOARD_RELATIONS);
        assert!(reference.step(1).unwrap().is_none());
        assert_eq!(reference.phase, 34);

        let documents = encode_documents(snapshot.clone()).unwrap();
        let saved = &documents[&project_board_path(&documents[ENTRY_POINT]).unwrap().unwrap()];
        let mut whole = BoardSizeCheck::new(true);
        assert!(whole.step(&snapshot, usize::MAX).unwrap());
        assert_eq!(whole.byte_count(), saved.len());
        let final_total = whole.progress(&snapshot).1;
        let mut check = BoardSizeCheck::new(true);
        let mut previous_total = 0;
        let mut steps = 0;
        assert_progress(check.progress(&snapshot), 0, &mut previous_total, final_total);
        loop {
            let _ = take_board_record_writes();
            let done = check.step(&snapshot, 1).unwrap();
            assert!(take_board_record_writes() <= 1);
            if done {
                break;
            }
            steps += 1;
            assert_progress(check.progress(&snapshot), steps, &mut previous_total, final_total);
        }
        assert_eq!(check.progress(&snapshot), (final_total, final_total));
        assert_eq!(steps, final_total);
        assert_eq!(check.byte_count(), saved.len());
    }

    use super::{BoardHeaderSteps, BoardSizeCheck, HEADER_GROUPS, SIZE_BASELINE, SIZE_HEADER, baseline_steps_lower_bound, take_board_record_writes};
    use super::{ENTRY_POINT, Point, Project, board_metadata_header, check_board_document_size, encode_documents, project_board_path};
    use crate::board::track::tests::{copper_layers, routed_fixture, view};
    use crate::board::update::{Baseline, FORMAT as BASELINE_FORMAT, NetState, PartInstanceState, SourceCapture, TerminalKey};
    use crate::board::zones::{
        ADD_ZONE, MAX_POINTS, MAX_ZONES, ZONE_VALIDATION_EDGES_PER_UNIT, ZoneValidationSteps, take_zone_edges_stepped, validate as validate_zones,
    };
    use std::{collections::BTreeMap, sync::Arc};
    use uuid::Uuid;

    /// Assert one budget-1 poll: `completed` counts the steps taken, and `total` is a monotonic
    /// lower bound that never exceeds the finished total.
    fn assert_progress(progress: (usize, usize), steps: usize, previous_total: &mut usize, final_total: usize) {
        let (completed, total) = progress;
        assert_eq!(completed, steps);
        assert!(completed <= total, "{completed} > {total}");
        assert!(total >= *previous_total, "total fell from {previous_total} to {total}");
        assert!(total <= final_total, "{total} > {final_total}");
        *previous_total = total;
    }

    /// Polling [`BoardSizeCheck::progress`] across every step of a large baseline, including the
    /// very first poll, starts from a lower bound computed from list lengths alone and refines it
    /// as the baseline is stepped, keeping `(completed, total)` monotonic and exact at completion.
    #[test]
    fn board_size_check_progress_caches_baseline_total_across_polls() {
        const COMPONENT_COUNT: usize = 512;
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board": true})).unwrap();
        let mut project = (*session.snapshot().unwrap()).clone();
        let target = project.boards().next().unwrap().target;

        let mut components = BTreeMap::new();
        for id in 1..=(COMPONENT_COUNT as u64) {
            components.insert(
                id,
                PartInstanceState {
                    library: "starter".into(),
                    definition: "resistor".into(),
                    revision: 1,
                    reference: format!("R{id}"),
                    value: "10k".into(),
                    primary_quantity: None,
                    terminals: vec!["1".into(), "2".into()],
                    package: None,
                },
            );
        }
        let mut nets = Vec::with_capacity(COMPONENT_COUNT + 1);
        nets.push(NetState {
            display_name: None,
            terminals: (1..=(COMPONENT_COUNT as u64)).map(|component| TerminalKey { component, terminal: "1".into() }).collect(),
            names: vec!["WIDE_BUS".into()],
            origin: None,
        });
        for id in 1..=(COMPONENT_COUNT as u64) {
            nets.push(NetState {
                display_name: None,
                terminals: vec![TerminalKey { component: id, terminal: "2".into() }],
                names: vec![format!("NET_{id}")],
                origin: None,
            });
        }
        let baseline = Baseline {
            format: BASELINE_FORMAT.into(),
            project: target.project,
            board: target.board,
            source: SourceCapture { capture_id: Uuid::from_u128(1), content_digest: "0".repeat(64) },
            components,
            nets,
        };
        let baseline_floor = baseline_steps_lower_bound(&baseline);
        assert_eq!(baseline_floor, 8 + 2 * COMPONENT_COUNT + 13 * (COMPONENT_COUNT + 1));
        Arc::make_mut(&mut project.board).baseline = Some(Arc::new(baseline));
        let saved_documents = encode_documents(Arc::new(project.clone())).unwrap();
        let saved_board_len = saved_documents[&project_board_path(&saved_documents[ENTRY_POINT]).unwrap().unwrap()].len();
        check_board_document_size(&project).unwrap();

        let mut whole = BoardSizeCheck::new(true);
        assert!(whole.step(&project, usize::MAX).unwrap());
        let (final_total, _) = whole.progress(&project);
        assert_eq!(whole.progress(&project), (final_total, final_total));
        assert_eq!(whole.byte_count(), saved_board_len);

        let mut check = BoardSizeCheck::new(true);
        let (completed, initial_total) = check.progress(&project);
        assert_eq!(completed, 0);
        assert!(initial_total >= baseline_floor);
        assert!(initial_total <= final_total);

        let mut previous_total = initial_total;
        let mut steps = 0usize;
        let mut baseline_steps = 0usize;
        loop {
            let in_baseline = check.phase == SIZE_BASELINE;
            let done = check.step(&project, 1).unwrap();
            baseline_steps += usize::from(in_baseline);
            if done {
                break;
            }
            steps += 1;
            assert_progress(check.progress(&project), steps, &mut previous_total, final_total);
        }
        assert_eq!(check.progress(&project), (final_total, final_total));
        assert_eq!(steps, final_total);
        assert!(baseline_steps >= baseline_floor);
        assert_eq!(check.byte_count(), saved_board_len);
    }

    /// Both marks count toward the same native byte limit even when checked a unit at a time.
    #[test]
    fn board_size_check_counts_test_points_in_save_order() {
        let mut session = routed_fixture();
        session
            .apply(
                crate::ADD_VIA,
                &json!({"at":{"x_nm":0,"y_nm":20_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,
                    "expected_revision":session.revision()}),
            )
            .unwrap();
        let board = view(&session).target.board;
        let pad = json!({"kind":"pad","footprint":view(&session).footprints().next().unwrap().id,"pad":"1"});
        let via = json!({"kind":"via","via":view(&session).vias()[0].id});
        for target in [pad, via] {
            session
                .apply(
                    crate::board::test_points::SET_TEST_POINT,
                    &json!({"board":board,"target":target,"purpose":"assembly","sides":"top","expected_revision":session.revision()}),
                )
                .unwrap();
        }
        let project = session.snapshot().unwrap();
        let documents = encode_documents(project.clone()).unwrap();
        let saved = &documents[&project_board_path(&documents[ENTRY_POINT]).unwrap().unwrap()];
        assert_eq!(serde_json::from_slice::<serde_json::Value>(saved).unwrap()["test_points"].as_array().unwrap().len(), 2);
        let mut check = BoardSizeCheck::new(true);
        let (_, initial_total) = check.progress(&project);
        loop {
            take_board_record_writes();
            let done = check.step(&project, 1).unwrap();
            assert!(take_board_record_writes() <= 1);
            if done {
                break;
            }
        }
        let (completed, total) = check.progress(&project);
        assert_eq!(completed, total);
        // The pad mark is found only while stepping; the via mark rides on the via's own unit.
        if project.board.baseline.is_none() {
            assert_eq!(total, initial_total + 1);
        } else {
            assert!(total > initial_total);
        }
        assert_eq!(check.byte_count(), saved.len());
    }

    /// Reference-intent validation runs one row per board-check step: the step count grows by
    /// the plane-default, signal and saved-review rows, and the lower bound counts them before
    /// the phases run, so a large catalog stays resumable instead of validating in one step.
    #[test]
    fn reference_intent_rows_validate_one_step_each() {
        use super::BoardChecks;
        use crate::board::reference_intent::StoredReferenceIntent;

        fn steps(project: &Project) -> (usize, usize) {
            let mut checks = BoardChecks::default();
            let mut bound = 0usize;
            let mut count = 0usize;
            loop {
                bound = bound.max(checks.steps_lower_bound(project));
                if checks.step(project).unwrap() {
                    return (count, bound);
                }
                count += 1;
            }
        }

        let session = routed_fixture();
        let layers = copper_layers(&session);
        let net = session.project().unwrap().net_registry.records.iter().map(|record| record.id).next().unwrap();
        let plain = session.snapshot().unwrap();
        let (plain_steps, plain_bound) = steps(&plain);
        let intent: StoredReferenceIntent = serde_json::from_value(json!({
            "plane_defaults":[{"layer":layers[0],"net":net}],
            "profiles":[{"id":uuid::Uuid::from_u128(0x1157),"name":"Return","signals":[
                {"signal_layer":layers[1],"above":{"layer":layers[0],"net":net}}]}],
            "reviewed_lineage":[]
        }))
        .unwrap();
        let rows = intent.plane_default_count() + intent.signal_count() + intent.review_count();
        assert_eq!(rows, 2, "one plane default and one signal row");
        let mut with_intent = (*plain).clone();
        Arc::make_mut(&mut with_intent.board).reference_intent = Arc::new(intent);
        let (intent_steps, intent_bound) = steps(&with_intent);
        assert!(intent_steps >= plain_steps + rows, "each intent row takes one resumable step: {intent_steps} vs {plain_steps}+{rows}");
        assert!(intent_steps <= plain_steps + rows + 4, "the phase transitions add only a bounded overhead: {intent_steps} vs {plain_steps}+{rows}");
        assert_eq!(intent_bound, plain_bound + rows, "the lower bound counts the rows up front");

        // An empty intent stays immediate: no row steps and no bound growth.
        let mut empty = (*plain).clone();
        Arc::make_mut(&mut empty.board).reference_intent =
            Arc::new(serde_json::from_value(json!({"plane_defaults":[],"profiles":[],"reviewed_lineage":[]})).unwrap());
        assert_eq!(steps(&empty), (plain_steps, plain_bound), "the empty-intent path is immediate");
    }

    /// Omitted `reference_intent` byte accounting matches the exact bytes `encode_documents`
    /// writes into `board.json` across every combination of sections and `pad_override_format`
    /// marker states, enforces board and folder limits without charging `project.json` (including
    /// after flat-board folder adoption), and keeps `clipboard::validate_candidate` aligned with
    /// Save at the 48 MiB folder total boundary.
    #[test]
    fn reference_intent_omitted_bytes_match_encoder_and_folder_limit() {
        use super::{
            Documents, MAX_DOCUMENT_BYTES, MAX_DOCUMENTS_BYTES, PAD_OVERRIDE_FORMAT_MARKER, check_omitted_document_bytes, omitted_board_bytes,
            reference_intent_entry_bytes,
        };
        use crate::board::reference_intent::StoredReferenceIntent;

        let session = routed_fixture();
        let layers = copper_layers(&session);
        let net = session.project().unwrap().net_registry.records.iter().map(|record| record.id).next().unwrap();
        let plain = session.snapshot().unwrap();
        let board_path = plain.board_document_path().unwrap();
        let plain_docs = encode_documents(plain.clone()).unwrap();
        let plain_board_len = plain_docs[&board_path].len();
        assert_eq!(reference_intent_entry_bytes(&plain.board.reference_intent).unwrap(), 0);
        assert_eq!(omitted_board_bytes(&plain.board, &plain.board).unwrap(), 0);

        let profile_id = uuid::Uuid::from_u128(0x1157);
        let samples = [
            json!({"plane_defaults":[{"layer":layers[0],"net":net}],"profiles":[],"reviewed_lineage":[]}),
            json!({"plane_defaults":[],"profiles":[{"id":profile_id,"name":"Return","signals":[
                {"signal_layer":layers[1],"above":{"layer":layers[0],"net":net}}]}],"reviewed_lineage":[]}),
            json!({"plane_defaults":[{"layer":layers[0],"net":net}],"profiles":[{"id":profile_id,"name":"Return","signals":[
                {"signal_layer":layers[1],"above":{"layer":layers[0],"net":net}}]}],"reviewed_lineage":[]}),
            json!({"plane_defaults":[{"layer":layers[0],"net":net}],"profiles":[{"id":profile_id,"name":"Return","signals":[
                {"signal_layer":layers[1],"above":{"layer":layers[0],"net":net}}]}],"reviewed_lineage":[
                {"binding":{"kind":"plane_default","layer":layers[0]},"splits_seen":1}]}),
        ];
        let mut last_with_intent = None;
        for sample in samples {
            let intent: StoredReferenceIntent = serde_json::from_value(sample).unwrap();
            let entry_len = reference_intent_entry_bytes(&intent).unwrap();
            let mut with_intent = (*plain).clone();
            Arc::make_mut(&mut with_intent.board).reference_intent = Arc::new(intent);
            let counted = omitted_board_bytes(&with_intent.board, &plain.board).unwrap();
            assert_eq!(counted, entry_len);
            let with_docs = encode_documents(Arc::new(with_intent.clone())).unwrap();
            assert_eq!(with_docs[&board_path].len() - plain_board_len, counted);
            last_with_intent = Some((with_intent, counted));
        }

        // With `pad_override_format` set and no pad overrides, clearing `reference_intent`
        // drops the board back to format 60 and removes `"pad_override_format": true`.
        let (with_intent, entry_bytes) = last_with_intent.unwrap();
        let intent = (*with_intent.board.reference_intent).clone();
        assert!(entry_bytes > 0);
        let mut pad_fmt_without = (*plain).clone();
        Arc::make_mut(&mut pad_fmt_without.board).pad_override_format = true;
        let pad_fmt_without_docs = encode_documents(Arc::new(pad_fmt_without.clone())).unwrap();
        assert_eq!(super::document_format(&pad_fmt_without_docs[&board_path]).as_deref(), Some(super::PAD_OVERRIDE_BOARD_FORMAT));
        let mut pad_fmt_with = pad_fmt_without.clone();
        Arc::make_mut(&mut pad_fmt_with.board).reference_intent = Arc::new(intent.clone());
        let pad_fmt_with_docs = encode_documents(Arc::new(pad_fmt_with.clone())).unwrap();
        assert_eq!(super::document_format(&pad_fmt_with_docs[&board_path]).as_deref(), Some(super::REFERENCE_INTENT_BOARD_FORMAT));
        let pad_fmt_omitted = omitted_board_bytes(&pad_fmt_with.board, &pad_fmt_without.board).unwrap();
        assert_eq!(pad_fmt_omitted, entry_bytes + PAD_OVERRIDE_FORMAT_MARKER.len());
        assert_eq!(pad_fmt_with_docs[&board_path].len() - pad_fmt_without_docs[&board_path].len(), pad_fmt_omitted);
        let validated_pad_fmt = crate::clipboard::validate_candidate(pad_fmt_with.clone()).unwrap();
        assert!(validated_pad_fmt.board.pad_override_format);
        assert_eq!(validated_pad_fmt.board.reference_intent, with_intent.board.reference_intent);

        // When another feature already emits `"pad_override_format": true` on the temporary board,
        // the marker bytes are not double-counted.
        let mut keep_layout_without = pad_fmt_without.clone();
        Arc::make_mut(&mut keep_layout_without.board).dimension_follow = crate::board::relations::Follow::KeepLayout;
        let keep_layout_without_docs = encode_documents(Arc::new(keep_layout_without.clone())).unwrap();
        let mut keep_layout_with = keep_layout_without.clone();
        Arc::make_mut(&mut keep_layout_with.board).reference_intent = Arc::new(intent.clone());
        let keep_layout_with_docs = encode_documents(Arc::new(keep_layout_with.clone())).unwrap();
        let keep_layout_omitted = omitted_board_bytes(&keep_layout_with.board, &keep_layout_without.board).unwrap();
        assert_eq!(keep_layout_omitted, entry_bytes);
        assert_eq!(keep_layout_with_docs[&board_path].len() - keep_layout_without_docs[&board_path].len(), keep_layout_omitted);

        // When an actual pad override remains, Save omits the marker either way.
        let mut override_without = pad_fmt_without;
        {
            let board = Arc::make_mut(&mut override_without.board);
            let fp_key = board.footprints()[0].key().unwrap();
            let mut pad = board.definitions[&fp_key].pads[0].clone();
            pad.width_nm += 50_000;
            board.footprints_mut()[0].pad_overrides.insert(pad.number.clone(), pad);
        }
        let override_without_docs = encode_documents(Arc::new(override_without.clone())).unwrap();
        let mut override_with = override_without.clone();
        Arc::make_mut(&mut override_with.board).reference_intent = Arc::new(intent.clone());
        let override_with_docs = encode_documents(Arc::new(override_with.clone())).unwrap();
        let override_omitted = omitted_board_bytes(&override_with.board, &override_without.board).unwrap();
        assert_eq!(override_omitted, entry_bytes);
        assert_eq!(override_with_docs[&board_path].len() - override_without_docs[&board_path].len(), override_omitted);

        // Omitted instances and board bytes count against their own destination documents and
        // folder total, not against project.json. Keep each fixture within the 48 MiB folder total
        // while project.json sits at MAX_DOCUMENT_BYTES so any charge to project.json would fail.
        let instances_path = plain.instances_document_path().unwrap();
        let mut docs = Documents::new();
        docs.insert(ENTRY_POINT.to_owned(), vec![b' '; MAX_DOCUMENT_BYTES]);
        docs.insert(instances_path.clone(), vec![b' '; MAX_DOCUMENT_BYTES - 8]);
        assert!(check_omitted_document_bytes(&docs, 0, Some((&instances_path, 8)), None).is_ok());
        let instances_err = check_omitted_document_bytes(&docs, 0, Some((&instances_path, 9)), None).unwrap_err();
        assert!(instances_err.contains(&instances_path) && crate::limits::reports_document_overflow(&instances_err), "{instances_err}");

        docs.remove(&instances_path);
        docs.insert(board_path.clone(), vec![b' '; MAX_DOCUMENT_BYTES - 10]);
        assert!(check_omitted_document_bytes(&docs, 0, None, Some((&board_path, 10))).is_ok());
        let board_err = check_omitted_document_bytes(&docs, 0, None, Some((&board_path, 11))).unwrap_err();
        assert!(board_err.contains(&board_path) && crate::limits::reports_document_overflow(&board_err), "{board_err}");

        // When instances are embedded in project.json (schematic-only), omitted instances bytes
        // share project.json's per-document limit with omitted entry bytes.
        docs.insert(ENTRY_POINT.to_owned(), vec![b' '; MAX_DOCUMENT_BYTES - 12]);
        assert!(check_omitted_document_bytes(&docs, 5, Some((ENTRY_POINT, 7)), None).is_ok());
        let entry_err = check_omitted_document_bytes(&docs, 5, Some((ENTRY_POINT, 8)), None).unwrap_err();
        assert!(entry_err.contains(ENTRY_POINT) && crate::limits::reports_document_overflow(&entry_err), "{entry_err}");

        // Folder total counts omitted project.json, instances.json, and board.json bytes.
        docs.insert(ENTRY_POINT.to_owned(), vec![b' '; 10]);
        docs.insert(instances_path.clone(), vec![b' '; 15]);
        docs.insert(board_path.clone(), vec![b' '; 20]);
        let mut rest = MAX_DOCUMENTS_BYTES - 45 - 22;
        while rest > 0 {
            let size = rest.min(MAX_DOCUMENT_BYTES);
            docs.insert(format!("sheets/{rest}.json"), vec![b' '; size]);
            rest -= size;
        }
        assert!(check_omitted_document_bytes(&docs, 5, Some((&instances_path, 7)), Some((&board_path, 10))).is_ok());
        assert!(
            check_omitted_document_bytes(&docs, 5, Some((&instances_path, 8)), Some((&board_path, 10))).unwrap_err().contains("total size limit")
        );
        assert!(
            check_omitted_document_bytes(&docs, 5, Some((&instances_path, 7)), Some((&board_path, 11))).unwrap_err().contains("total size limit")
        );

        // Encoder omitted-document checks enforce exact headroom on both instances and board
        // documents, and validate_candidate retains intent without validating it against the
        // temporary empty net registry.
        let instances_headroom = MAX_DOCUMENT_BYTES - plain_docs[&instances_path].len();
        assert!(super::encode_documents_with_omitted_bytes(plain.clone(), 0, instances_headroom, 0).is_ok());
        assert!(super::encode_documents_with_omitted_bytes(plain.clone(), 0, instances_headroom + 1, 0).unwrap_err().contains(&instances_path));
        let board_headroom = MAX_DOCUMENT_BYTES - plain_board_len;
        assert!(super::encode_documents_with_omitted_bytes(plain.clone(), 0, 0, board_headroom).is_ok());
        assert!(super::encode_documents_with_omitted_bytes(plain.clone(), 0, 0, board_headroom + 1).unwrap_err().contains(&board_path));
        let expected_intent = with_intent.board.reference_intent.clone();
        let validated = crate::clipboard::validate_candidate(with_intent).unwrap();
        assert_eq!(validated.board.reference_intent, expected_intent);

        // Legacy flat-board snapshots adopt board folders during encoding; omitted instances and
        // board bytes must still be checked against their adopted document paths.
        let mut flat = (*plain).clone();
        flat.layout = None;
        let flat = Arc::new(flat);
        assert_eq!(flat.board_document_path().as_deref(), Some("board.json"));
        let flat_docs = encode_documents(flat.clone()).unwrap();
        let adopted_instances_path = super::project_instances_path(&flat_docs[ENTRY_POINT]).unwrap().unwrap();
        let adopted_board_path = project_board_path(&flat_docs[ENTRY_POINT]).unwrap().unwrap();
        assert_ne!(adopted_board_path, "board.json");
        assert_ne!(adopted_instances_path, "instances.json");
        let flat_instances_headroom = MAX_DOCUMENT_BYTES - flat_docs[&adopted_instances_path].len();
        assert!(super::encode_documents_with_omitted_bytes(flat.clone(), 0, flat_instances_headroom, 0).is_ok());
        assert!(
            super::encode_documents_with_omitted_bytes(flat.clone(), 0, flat_instances_headroom + 1, 0)
                .unwrap_err()
                .contains(&adopted_instances_path)
        );
        let flat_headroom = MAX_DOCUMENT_BYTES - flat_docs[&adopted_board_path].len();
        assert!(super::encode_documents_with_omitted_bytes(flat.clone(), 0, 0, flat_headroom).is_ok());
        assert!(super::encode_documents_with_omitted_bytes(flat, 0, 0, flat_headroom + 1).unwrap_err().contains(&adopted_board_path));
    }

    /// Omitted-byte accounting in `clipboard::validate_candidate` matches `encode_documents` to
    /// the byte for `net_registry` (in `instances.json` for board projects and in `project.json`
    /// for schematic-only projects, with or without differential pairs and part-group memberships),
    /// `zones` (including hatched and format-101 outline-tied zones), `pour_keepouts`,
    /// `matching_groups` (on a board and on a schematic-only project), `relations`, and
    /// `reference_intent`, and enforces the 48 MiB folder total at the exact complete-encoding
    /// boundary including for a registry-only or zone-only board that skips `needs_board_size_check`.
    #[test]
    fn omitted_board_and_entry_bytes_cover_zones_keepouts_groups_and_relations() {
        use super::{
            COMMENTS_FLAG_FIELD, MAX_DOCUMENTS_BYTES, PAD_OVERRIDE_FORMAT_MARKER, SIMULATION_SETUP_FLAG_FIELD, omitted_board_bytes,
            omitted_entry_bytes, omitted_instances_bytes,
        };
        use crate::{
            ADD_DRAWING, CommandError, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR,
            board::{
                drc::waivers::Waiver,
                matching_groups::CREATE as CREATE_GROUP,
                plane_zone::{APPLY_PLANE_ZONE, PREVIEW_PLANE_ZONE, PlaneZoneReview},
                reference_intent::StoredReferenceIntent,
                relations::{
                    Relations,
                    commands::{ADD as ADD_RELATION, FEATURES as RELATION_FEATURES},
                },
                setup::LayerPurpose,
                update::SourceCapture,
                zones::{Hatch, Options, PourKeepout},
            },
            net_labels,
            nets::{AnchorKind, CREATE_PAIR, Lineage},
            part_groups::{CREATE as CREATE_PART_GROUP, SET_GROUPS as SET_PART_GROUPS},
            persistence::assets,
            review_comments::ADD as ADD_COMMENT,
            sheet_text::{DEFAULT_HEIGHT_NM, Text as SheetText},
            sheets::CREATE_SHEET,
            simulation_setup::{Configuration as SimConfig, SET_SETUP},
        };
        use std::sync::Arc;
        use uuid::Uuid;

        fn strip_like_clipboard(project: &Project) -> Project {
            let mut stripped = project.clone();
            stripped.design_rules = Arc::default();
            let board = Arc::make_mut(&mut stripped.board);
            board.zones.clear();
            board.pour_keepouts.clear();
            board.matching_groups = Arc::default();
            board.reference_intent = Arc::default();
            board.relations = None;
            stripped
        }

        fn assert_board_delta_exact(full: &Project) -> usize {
            let stripped = strip_like_clipboard(full);
            let board_path = full.board_document_path().unwrap();
            let full_docs = encode_documents(Arc::new(full.clone())).unwrap();
            let stripped_docs = encode_documents(Arc::new(stripped.clone())).unwrap();
            let expected = full_docs[&board_path].len() - stripped_docs[&board_path].len();
            let counted = omitted_board_bytes(&full.board, &stripped.board).unwrap();
            assert_eq!(counted, expected, "board format full={} stripped={}", full.board_write_format(), stripped.board_write_format());
            counted
        }

        fn assert_instances_delta_exact(full: &Project) -> usize {
            let with_registry = strip_like_clipboard(full);
            let mut without_registry = with_registry.clone();
            without_registry.net_registry = Arc::default();
            let with_docs = encode_documents(Arc::new(with_registry.clone())).unwrap();
            let without_docs = encode_documents(Arc::new(without_registry.clone())).unwrap();
            let home = super::project_instances_path(&with_docs[ENTRY_POINT]).unwrap().unwrap_or_else(|| ENTRY_POINT.to_owned());
            let expected = with_docs[&home].len() - without_docs[&home].len();
            let counted = omitted_instances_bytes(full, &without_registry).unwrap();
            assert_eq!(counted, expected, "instances home {home}");
            counted
        }

        fn add_named_net(session: &mut Session, name: &str, x_nm: i64) -> Uuid {
            session
                .apply(net_labels::ADD, &json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()}))
                .unwrap();
            let project = session.project().unwrap();
            let label = project.net_labels().iter().find(|label| label.name == name).unwrap();
            project
                .net_registry
                .records
                .iter()
                .find(|record| record.primary.kind == AnchorKind::Label && record.primary.object == label.id)
                .unwrap()
                .id
        }

        fn geometry_and_omitted_total(project: &Project) -> (usize, usize) {
            let mut geometry = strip_like_clipboard(project);
            geometry.net_registry = Arc::default();
            let geom_docs = encode_documents(Arc::new(geometry.clone())).unwrap();
            let geom_total: usize = geom_docs.values().map(Vec::len).sum();
            let entry = omitted_entry_bytes(project, &geometry).unwrap();
            let instances = omitted_instances_bytes(project, &geometry).unwrap();
            let board = if project.board_target().is_some() { omitted_board_bytes(&project.board, &geometry.board).unwrap() } else { 0 };
            (geom_total, entry + instances + board)
        }

        fn pad_folder_to(session: &Session, project: &Project, target_total: usize) -> Project {
            let mut pad_session = Session::default();
            pad_session.open_snapshot(Arc::new(project.clone()));
            for index in 0..52usize {
                pad_session.apply(CREATE_SHEET, &json!({"name":format!("Pad {index}"),"expected_revision":pad_session.revision()})).unwrap();
            }
            let mut padded = (*pad_session.snapshot().unwrap()).clone();
            let note_text = vec!["a".repeat(127); 16].join("\n");
            let mut next_id = padded.allocation_high_water().saturating_add(1);
            let sheets = Arc::make_mut(&mut padded.sheets);
            for sheet in sheets.iter_mut().skip(session.project().unwrap().sheets.len()) {
                let texts = Arc::make_mut(&mut sheet.texts);
                for row in 0..256usize {
                    let id = next_id;
                    next_id += 1;
                    texts.push(SheetText {
                        id,
                        text: note_text.clone(),
                        at: Point { x_nm: 0, y_nm: i64::try_from(row).unwrap() * 2_000_000 },
                        rotation: 0,
                        height_nm: DEFAULT_HEIGHT_NM,
                        align: crate::schematic::TextAlign::Start,
                    });
                }
            }
            padded.numeric_id_high_water = Some(padded.allocation_high_water().max(next_id));
            let base_docs = encode_documents(Arc::new(padded.clone())).unwrap();
            let base_total: usize = base_docs.values().map(Vec::len).sum();
            assert!(base_total < target_total, "base_total {base_total} >= target_total {target_total}");
            let mut remaining = target_total - base_total;
            let payloads = Arc::make_mut(&mut padded.asset_payloads);
            let mut tag = 1u8;
            while remaining > 0 {
                let count = remaining.min(assets::MAX_ASSET_BYTES);
                assets::store(payloads, vec![tag; count]).unwrap();
                remaining -= count;
                tag += 1;
            }
            padded
        }

        // 1. Zone-only board (no copper, assignments, mapped footprints, test points, intent or
        // relations) with a format-101 outline-tied plane: needs_board_size_check is false, and
        // clearing the tied zone drops both the zone bytes and the 1-byte format-101 header delta
        // (plus the 31-byte pad_override_format marker when set).
        let mut zone_only_session = Session::default();
        zone_only_session.apply("project.new", &json!({"create_board":true})).unwrap();
        zone_only_session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":zone_only_session.revision()})).unwrap();
        let net0 = add_named_net(&mut zone_only_session, "GND", 0);
        let net1 = add_named_net(&mut zone_only_session, "SIG", 2_540_000);
        let outline_layer = view(&zone_only_session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let copper_layer = copper_layers(&zone_only_session)[0];
        let stock = vec![
            Point { x_nm: 0, y_nm: 0 },
            Point { x_nm: 20_000_000, y_nm: 0 },
            Point { x_nm: 20_000_000, y_nm: 20_000_000 },
            Point { x_nm: 0, y_nm: 20_000_000 },
        ];
        zone_only_session
            .apply(ADD_DRAWING, &json!({"layer":outline_layer,"points":stock,"closed":true,"expected_revision":zone_only_session.revision()}))
            .unwrap();
        let preview_args = json!({
            "board": view(&zone_only_session).target.board,
            "layer": copper_layer,
            "net": net0,
            "options": Options::default(),
            "pullback_nm": 500_000,
            "tie_to_outline": true,
            "expected_revision": zone_only_session.revision(),
        });
        let review: PlaneZoneReview = serde_json::from_value(zone_only_session.execute(PREVIEW_PLANE_ZONE, &preview_args).unwrap()).unwrap();
        let mut apply_args = preview_args.clone();
        apply_args["acceptance"] = json!(review.acceptance);
        zone_only_session.execute(APPLY_PLANE_ZONE, &apply_args).unwrap();
        let tied_zone_only = (*zone_only_session.snapshot().unwrap()).clone();
        assert!(!Session::needs_board_size_check(None, &tied_zone_only));
        assert_eq!(tied_zone_only.board_write_format(), super::TIED_PLANE_BOARD_FORMAT);
        let tied_delta = assert_board_delta_exact(&tied_zone_only);
        assert!(tied_delta > 0);

        // Plain untied zone has 1 byte less format delta than the tied format-101 zone.
        let mut untied = tied_zone_only.clone();
        Arc::make_mut(&mut untied.board).zones[0].outline_tie = None;
        assert_board_delta_exact(&untied);

        // Hatched zone and tied zone with pad_override_format add the 31-byte marker delta.
        let mut hatched_marked = untied.clone();
        Arc::make_mut(&mut hatched_marked.board).pad_override_format = true;
        Arc::make_mut(&mut hatched_marked.board).zones[0].options.hatch = Some(Hatch { line_width_nm: 250_000, gap_nm: 500_000, angle_mdeg: 0 });
        let hatched_delta = assert_board_delta_exact(&hatched_marked);
        let mut hatched_unmarked = hatched_marked.clone();
        Arc::make_mut(&mut hatched_unmarked.board).pad_override_format = false;
        assert_eq!(hatched_delta - assert_board_delta_exact(&hatched_unmarked), PAD_OVERRIDE_FORMAT_MARKER.len());

        let mut tied_marked = tied_zone_only.clone();
        Arc::make_mut(&mut tied_marked.board).pad_override_format = true;
        assert_eq!(assert_board_delta_exact(&tied_marked) - tied_delta, PAD_OVERRIDE_FORMAT_MARKER.len());

        // Alongside a jumper waiver (format 100, 18 bytes), format-101 adds 0 format bytes and 0 marker bytes.
        let jumper_waiver: Waiver = serde_json::from_value(json!({
            "id": Uuid::from_u128(0x99),
            "kind": "jumper_nets",
            "items": ["pad-1", "pad-2"],
            "at": {"x_nm": 0, "y_nm": 0},
            "reason": "Reviewed",
        }))
        .unwrap();
        let mut tied_with_waiver = tied_marked.clone();
        Arc::make_mut(&mut Arc::make_mut(&mut tied_with_waiver.board).waivers).push(jumper_waiver);
        assert_eq!(assert_board_delta_exact(&tied_with_waiver), tied_delta - 1);

        // Pour keepouts alone.
        let mut keepout_only = strip_like_clipboard(&tied_zone_only);
        Arc::make_mut(&mut keepout_only.board).pour_keepouts.push(PourKeepout {
            name: "Keepout".into(),
            layers: vec![copper_layer],
            points: vec![
                Point { x_nm: 2_000_000, y_nm: 2_000_000 },
                Point { x_nm: 8_000_000, y_nm: 2_000_000 },
                Point { x_nm: 8_000_000, y_nm: 8_000_000 },
                Point { x_nm: 2_000_000, y_nm: 8_000_000 },
            ],
            holes: Vec::new(),
        });
        assert_board_delta_exact(&keepout_only);

        // Matching groups alone (plain format 71 and pair-skew format 93 with pad_override_format).
        let mut group_session = Session::default();
        group_session.open_snapshot(Arc::new(strip_like_clipboard(&tied_zone_only)));
        group_session
            .execute(
                CREATE_GROUP,
                &json!({
                    "expected_revision": group_session.revision(),
                    "name": "Bus",
                    "members": [{"kind":"net","net":net0},{"kind":"net","net":net1}],
                    "reference": {"kind":"net","net":net0},
                    "tolerance": {"kind":"relative_to_reference","length_nm":1_000_000},
                }),
            )
            .unwrap();
        let plain_group = (*group_session.snapshot().unwrap()).clone();
        assert_board_delta_exact(&plain_group);
        let mut skew_group = plain_group.clone();
        {
            let board = Arc::make_mut(&mut skew_group.board);
            board.pad_override_format = true;
            Arc::make_mut(&mut board.matching_groups)[0].max_pair_skew_nm = Some(150_000);
        }
        assert_board_delta_exact(&skew_group);

        // 2. Relations alone (reference-only with pad_override_format, empty envelope) and all five
        // collections combined on routed_fixture.
        let mut rel_session = routed_fixture();
        let rel_layers = copper_layers(&rel_session);
        let rel_nets: Vec<Uuid> = rel_session
            .project()
            .unwrap()
            .net_registry
            .records
            .iter()
            .filter(|record| matches!(record.state, crate::nets::State::Active {}))
            .map(|record| record.id)
            .take(2)
            .collect();
        let fp_ref = |session: &mut Session, index: usize| {
            let id = session.project().unwrap().board.footprints()[index].id;
            let features = session.execute(RELATION_FEATURES, &json!({"fp": format!("footprint-{id}")})).unwrap();
            features["features"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|item| (item["reference"]["tag"] == "fp.origin").then(|| item["reference"].clone()))
                .unwrap()
        };
        let fp0 = fp_ref(&mut rel_session, 0);
        let fp1 = fp_ref(&mut rel_session, 1);
        rel_session
            .execute(ADD_RELATION, &json!({"expected_revision": rel_session.revision(), "relation": {"kind":"horizontal","refs":[fp0, fp1]}}))
            .unwrap();
        let mut rel_only = (*rel_session.snapshot().unwrap()).clone();
        Arc::make_mut(&mut rel_only.board).pad_override_format = true;
        assert_board_delta_exact(&rel_only);

        let mut empty_rel = strip_like_clipboard(&rel_only);
        Arc::make_mut(&mut empty_rel.board).relations = Some(Arc::new(Relations { relations: Vec::new() }));
        assert_board_delta_exact(&empty_rel);

        // Combine all five cleared collections on one board and check exact byte match.
        let mut combined = rel_only.clone();
        {
            let board = Arc::make_mut(&mut combined.board);
            board.zones = vec![untied.board.zones[0].clone()];
            board.zones[0].layers = vec![rel_layers[0]];
            board.zones[0].net = rel_nets[0];
            board.pour_keepouts = vec![PourKeepout {
                name: "Combined keepout".into(),
                layers: vec![rel_layers[0]],
                points: keepout_only.board.pour_keepouts[0].points.clone(),
                holes: Vec::new(),
            }];
            let mut group_rec = plain_group.board.matching_groups[0].clone();
            group_rec.members = vec![
                crate::board::matching_groups::Member::Net { net: rel_nets[0] },
                crate::board::matching_groups::Member::Net { net: rel_nets[1] },
            ];
            group_rec.members.sort();
            group_rec.reference = Some(crate::board::matching_groups::Member::Net { net: rel_nets[0] });
            board.matching_groups = Arc::new(vec![group_rec]);
            let intent: StoredReferenceIntent =
                serde_json::from_value(json!({"plane_defaults":[{"layer":rel_layers[0],"net":rel_nets[0]}],"profiles":[],"reviewed_lineage":[]}))
                    .unwrap();
            board.reference_intent = Arc::new(intent);
        }
        assert_board_delta_exact(&combined);
        assert!(assert_instances_delta_exact(&tied_zone_only) > 0);
        assert!(assert_instances_delta_exact(&combined) > 0);

        // Board instances document with differential pairs and part-group memberships (expanded
        // and compact), plus a large net record (>8 lineage entries) exercising RecordEncoding's
        // multi-phase path.
        let mut board_inst_session = Session::default();
        board_inst_session.open_snapshot(Arc::new(strip_like_clipboard(&tied_zone_only)));
        board_inst_session
            .execute(
                CREATE_PAIR,
                &json!({
                    "pair": Uuid::from_u128(0x2201),
                    "name": "Diff0",
                    "positive": net0,
                    "negative": net1,
                    "expected_revision": board_inst_session.revision(),
                }),
            )
            .unwrap();
        let board_with_pair = (*board_inst_session.snapshot().unwrap()).clone();
        assert!(board_with_pair.net_registry.has_pairs());
        assert!(assert_instances_delta_exact(&board_with_pair) > assert_instances_delta_exact(&tied_zone_only));

        board_inst_session.apply(PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 2_540_000, "expected_revision": board_inst_session.revision()})).unwrap();
        board_inst_session.execute(CREATE_PART_GROUP, &json!({"name": "Analog", "expected_revision": board_inst_session.revision()})).unwrap();
        let board_group_id = board_inst_session.project().unwrap().part_groups().groups[0].id;
        let board_member = board_inst_session.project().unwrap().part_instance_addresses().next().unwrap();
        board_inst_session
            .execute(
                SET_PART_GROUPS,
                &json!({"part_instance": board_member, "groups": [board_group_id], "expected_revision": board_inst_session.revision()}),
            )
            .unwrap();
        let board_with_memberships = (*board_inst_session.snapshot().unwrap()).clone();
        assert!(!board_with_memberships.part_group_memberships.is_empty());
        assert!(assert_instances_delta_exact(&board_with_memberships) > 0);
        let board_compact_memberships = Project { prefer_compact_part_groups: true, ..board_with_memberships.clone() };
        assert_eq!(assert_instances_delta_exact(&board_compact_memberships), assert_instances_delta_exact(&board_with_memberships));

        // Large net record (>8 lineage entries) in RecordEncoding's multi-phase encoder.
        let mut board_large_lineage = board_with_pair.clone();
        {
            let registry = Arc::make_mut(&mut board_large_lineage.net_registry);
            let anchor = registry.records[0].primary.clone();
            Arc::make_mut(&mut registry.records)[0].lineage = (0..10usize)
                .map(|index| Lineage {
                    snapshot: SourceCapture { capture_id: Uuid::from_u128(0x3300 + index as u128), content_digest: "a".repeat(64) },
                    net: None,
                    anchor: anchor.clone(),
                })
                .collect();
        }
        assert!(assert_instances_delta_exact(&board_large_lineage) > assert_instances_delta_exact(&board_with_pair));

        // 3. End-to-end 48 MiB folder-total boundary in clipboard::validate_candidate for a
        // registry-only board (only net_registry omitted), the zone-only format-101 board, and the
        // combined 5-collection board, padded from the complete saved encoding.
        let registry_only = strip_like_clipboard(&tied_zone_only);
        assert!(!registry_only.net_registry.records.is_empty());
        for (label, base_session, candidate) in [
            ("registry-only", &zone_only_session, &registry_only),
            ("zone-only", &zone_only_session, &tied_zone_only),
            ("combined", &rel_session, &combined),
        ] {
            let fits = pad_folder_to(base_session, candidate, MAX_DOCUMENTS_BYTES);
            let fits_full_docs = encode_documents(Arc::new(fits.clone())).unwrap();
            let fits_full_total: usize = fits_full_docs.values().map(Vec::len).sum();
            assert_eq!(fits_full_total, MAX_DOCUMENTS_BYTES, "{label}: complete encoding must fit at 48 MiB");
            let (fits_geom, fits_omitted) = geometry_and_omitted_total(&fits);
            assert!(fits_omitted > 0 && fits_geom < MAX_DOCUMENTS_BYTES, "{label}");
            assert_eq!(fits_geom + fits_omitted, MAX_DOCUMENTS_BYTES, "{label}");
            let accepted = crate::clipboard::validate_candidate(fits).unwrap();
            assert_eq!(accepted.net_registry, candidate.net_registry, "{label}");
            assert_eq!(accepted.board.zones.len(), candidate.board.zones.len(), "{label}");
            assert_eq!(accepted.board.pour_keepouts.len(), candidate.board.pour_keepouts.len(), "{label}");
            assert_eq!(accepted.board.matching_groups.len(), candidate.board.matching_groups.len(), "{label}");
            assert_eq!(accepted.board.relations.is_some(), candidate.board.relations.is_some(), "{label}");
            assert_eq!(accepted.board.reference_intent, candidate.board.reference_intent, "{label}");

            let over = pad_folder_to(base_session, candidate, MAX_DOCUMENTS_BYTES + 1);
            let (over_geom, over_omitted) = geometry_and_omitted_total(&over);
            assert!(over_geom < MAX_DOCUMENTS_BYTES, "{label}: stripped geometry must sit below 48 MiB");
            assert_eq!(over_geom + over_omitted, MAX_DOCUMENTS_BYTES + 1, "{label}");
            assert!(encode_documents(Arc::new(over.clone())).unwrap_err().contains("total size limit"), "{label}");
            let error = crate::clipboard::validate_candidate(over).unwrap_err();
            assert!(matches!(&error, CommandError::InvalidParams(message) if message.contains("total size limit")), "{label}: {error:?}");
        }

        // 4. Schematic-only project (no board): clearing matching_groups removes them from
        // project.json along with dependent "comments": true and "simulation_setup": true flags,
        // and clearing net_registry removes it from schematic_instances in project.json (both
        // without and with part-group memberships).
        let mut schem = Session::default();
        schem.apply("project.new", &json!({})).unwrap();
        let s_net0 = add_named_net(&mut schem, "S0", 0);
        let s_net1 = add_named_net(&mut schem, "S1", 2_540_000);
        schem
            .execute(
                CREATE_GROUP,
                &json!({
                    "expected_revision": schem.revision(),
                    "name": "SchemBus",
                    "members": [{"kind":"net","net":s_net0},{"kind":"net","net":s_net1}],
                    "reference": {"kind":"net","net":s_net0},
                    "tolerance": {"kind":"relative_to_reference","length_nm":1_000_000},
                }),
            )
            .unwrap();
        let schem_plain = (*schem.snapshot().unwrap()).clone();
        assert!(schem_plain.board_target().is_none());
        assert!(assert_instances_delta_exact(&schem_plain) > 0);
        let mut schem_mem_session = Session::default();
        schem_mem_session.open_snapshot(Arc::new(schem_plain.clone()));
        schem_mem_session.apply(PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 2_540_000, "expected_revision": schem_mem_session.revision()})).unwrap();
        schem_mem_session.execute(CREATE_PART_GROUP, &json!({"name": "SchemGroup", "expected_revision": schem_mem_session.revision()})).unwrap();
        let schem_group_id = schem_mem_session.project().unwrap().part_groups().groups[0].id;
        let schem_member = schem_mem_session.project().unwrap().part_instance_addresses().next().unwrap();
        schem_mem_session
            .execute(
                SET_PART_GROUPS,
                &json!({"part_instance": schem_member, "groups": [schem_group_id], "expected_revision": schem_mem_session.revision()}),
            )
            .unwrap();
        let schem_with_memberships = (*schem_mem_session.snapshot().unwrap()).clone();
        assert!(assert_instances_delta_exact(&schem_with_memberships) > 0);
        let assert_entry_delta_exact = |full: &Project| {
            let stripped = strip_like_clipboard(full);
            let full_docs = encode_documents(Arc::new(full.clone())).unwrap();
            let stripped_docs = encode_documents(Arc::new(stripped.clone())).unwrap();
            let expected = full_docs[ENTRY_POINT].len() - stripped_docs[ENTRY_POINT].len();
            let counted = omitted_entry_bytes(full, &stripped).unwrap();
            assert_eq!(counted, expected);
            counted
        };
        let plain_group_entry_delta = assert_entry_delta_exact(&schem_plain);
        assert!(plain_group_entry_delta > 0);

        // With simulation_setup only, clearing matching_groups drops "simulation_setup": true.
        let schem_sheet = schem_plain.sheets[0].sheet_id.to_string();
        let mut sim_session = Session::default();
        sim_session.open_snapshot(Arc::new(schem_plain.clone()));
        sim_session
            .apply(
                SET_SETUP,
                &json!({
                    "expected_revision": sim_session.revision(),
                    "sheet": schem_sheet,
                    "configuration": SimConfig { playback_speed: 2.0, ..SimConfig::default() },
                }),
            )
            .unwrap();
        let schem_sim = (*sim_session.snapshot().unwrap()).clone();
        assert_eq!(assert_entry_delta_exact(&schem_sim) - plain_group_entry_delta, SIMULATION_SETUP_FLAG_FIELD.len());

        // With review comments, clearing matching_groups drops "comments": true (while comments
        // already triggers "simulation_setup": true).
        let mut comment_session = Session::default();
        comment_session.open_snapshot(Arc::new(schem_plain.clone()));
        comment_session
            .execute(
                ADD_COMMENT,
                &json!({
                    "expected_revision": comment_session.revision(),
                    "sheet": schem_sheet,
                    "at": {"x_nm": 0, "y_nm": 0},
                    "text": "Check bus",
                    "author": "Ada",
                }),
            )
            .unwrap();
        let schem_comments = (*comment_session.snapshot().unwrap()).clone();
        assert_eq!(assert_entry_delta_exact(&schem_comments) - plain_group_entry_delta, COMMENTS_FLAG_FIELD.len());

        let schem_fits = pad_folder_to(&schem, &schem_plain, MAX_DOCUMENTS_BYTES);
        let schem_fits_docs = encode_documents(Arc::new(schem_fits.clone())).unwrap();
        let schem_fits_total: usize = schem_fits_docs.values().map(Vec::len).sum();
        assert_eq!(schem_fits_total, MAX_DOCUMENTS_BYTES);
        let (schem_fits_geom, schem_fits_omitted) = geometry_and_omitted_total(&schem_fits);
        assert!(schem_fits_omitted > 0 && schem_fits_geom < MAX_DOCUMENTS_BYTES);
        assert_eq!(schem_fits_geom + schem_fits_omitted, MAX_DOCUMENTS_BYTES);
        let validated_schem = crate::clipboard::validate_candidate(schem_fits).unwrap();
        assert_eq!(validated_schem.schematic_matching_groups().len(), 1);
        assert_eq!(validated_schem.net_registry, schem_plain.net_registry);
        let schem_over = pad_folder_to(&schem, &schem_plain, MAX_DOCUMENTS_BYTES + 1);
        let (schem_over_geom, schem_over_omitted) = geometry_and_omitted_total(&schem_over);
        assert!(schem_over_geom < MAX_DOCUMENTS_BYTES);
        assert_eq!(schem_over_geom + schem_over_omitted, MAX_DOCUMENTS_BYTES + 1);
        assert!(encode_documents(Arc::new(schem_over.clone())).unwrap_err().contains("total size limit"));
        let schem_err = crate::clipboard::validate_candidate(schem_over).unwrap_err();
        assert!(matches!(&schem_err, CommandError::InvalidParams(message) if message.contains("total size limit")), "{schem_err:?}");
    }

    /// The rows estimate counts the local-net list, so writing it does not grow the progress total:
    /// a board without test-point marks takes exactly the estimated steps, with and without rows.
    #[test]
    fn board_rows_estimate_counts_local_net_rows() {
        use super::BoardRows;
        use crate::board::local_nets::{LocalNets, Row};

        /// Write the rows into a scratch buffer and count every step, the last one included.
        fn steps(board: &crate::board::Board) -> usize {
            let mut rows = BoardRows::default();
            let mut sink = Vec::<u8>::new();
            let mut count = 1usize;
            while !rows.step(&mut sink, board).unwrap() {
                count += 1;
            }
            count
        }

        let plain = routed_fixture().snapshot().unwrap();
        let mut named = (*plain).clone();
        let rows = vec![Row::Net { id: 1, name: "LOCAL_A".into() }, Row::Net { id: 2, name: "LOCAL_B".into() }];
        let nets = LocalNets::from_rows(rows, &named.board).unwrap();
        Arc::make_mut(&mut named.board).local_nets = Arc::new(nets);
        assert_eq!(named.board.local_nets.rows().len(), 2);
        assert_eq!(steps(&plain.board), BoardRows::steps_lower_bound(&plain.board));
        assert_eq!(steps(&named.board), BoardRows::steps_lower_bound(&named.board));
        // An empty list is one step; two rows are an opening, two rows and a closing step.
        assert_eq!(BoardRows::steps_lower_bound(&named.board), BoardRows::steps_lower_bound(&plain.board) + 3);
    }

    /// Build a strictly convex `count`-vertex polygon in nanometres for zone validation tests.
    fn regular_polygon(count: usize, offset_x_nm: i64) -> Vec<Point> {
        const RADIUS_NM: f64 = 5_000_000.0;
        (0..count)
            .map(|index| {
                let angle = 2.0 * std::f64::consts::PI * (index as f64) / (count as f64);
                Point { x_nm: offset_x_nm + (RADIUS_NM * angle.cos()).round() as i64, y_nm: (RADIUS_NM * angle.sin()).round() as i64 }
            })
            .collect()
    }

    /// Step `BoardSizeCheck` one unit at a time until it returns an error, asserting every
    /// intermediate step stays within the per-unit zone-edge budget.
    fn drain_budget_one_error(project: &Project) -> String {
        let mut check = BoardSizeCheck::new(true);
        let limit = check.progress(project).1.saturating_add(4);
        let _ = take_zone_edges_stepped();
        for _ in 0..=limit {
            match check.step(project, 1) {
                Ok(true) => panic!("expected zone validation error, but BoardSizeCheck completed"),
                Ok(false) => {
                    assert!(take_zone_edges_stepped() <= ZONE_VALIDATION_EDGES_PER_UNIT);
                }
                Err(error) => return error,
            }
        }
        panic!("BoardSizeCheck did not terminate");
    }

    /// A board at the maximum total-vertex budget (32 zones x 256 vertices = 8,192 points)
    /// validates zones in bounded edge batches, cancels cleanly mid-validation, matches saved
    /// board bytes, and preserves exact limit, duplicate-ID, option, and outline errors.
    #[test]
    fn board_size_check_validates_zones_in_bounded_cancellable_batches() {
        const ZONES: usize = 32;
        let mut session = routed_fixture();
        let board = view(&session).target.board;
        let copper_layer = copper_layers(&session)[0];
        let nets = session.project().unwrap().inspect_net_registry().unwrap();
        let square = [
            Point { x_nm: 0, y_nm: 0 },
            Point { x_nm: 10_000_000, y_nm: 0 },
            Point { x_nm: 10_000_000, y_nm: 10_000_000 },
            Point { x_nm: 0, y_nm: 10_000_000 },
        ];
        session
            .apply(
                ADD_ZONE,
                &json!({
                    "board": board,
                    "layer": copper_layer,
                    "target": { "kind": "derived", "anchor": nets["nets"][0]["anchor"] },
                    "points": square,
                    "options": crate::board::zones::Options::default(),
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();

        let mut base = session.project().unwrap().clone();
        let template = base.board.zones[0].clone();
        Arc::make_mut(&mut base.board).zones = (0..ZONES)
            .map(|index| {
                let mut zone = template.clone();
                zone.id = Uuid::from_u128(0x70_0000 + index as u128);
                zone.points = regular_polygon(MAX_POINTS, (index as i64) * 12_000_000);
                zone
            })
            .collect();
        let project = Arc::new(base);

        let expected_zone_units = ZONES * MAX_POINTS.div_ceil(ZONE_VALIDATION_EDGES_PER_UNIT);
        assert_eq!(ZoneValidationSteps::total(&project), expected_zone_units);

        let documents = encode_documents(project.clone()).unwrap();
        let saved_board = documents[&project_board_path(&documents[ENTRY_POINT]).unwrap().unwrap()].len();
        let mut whole = BoardSizeCheck::new(true);
        assert!(whole.step(&project, usize::MAX).unwrap());
        assert_eq!(whole.byte_count(), saved_board);
        let (whole_completed, total) = whole.progress(&project);
        assert_eq!(whole_completed, total);

        // Budget-0 does no work; budget-1 validates at most ZONE_VALIDATION_EDGES_PER_UNIT edges
        // per step and counts the exact saved board bytes.
        let mut single = BoardSizeCheck::new(true);
        let _ = take_zone_edges_stepped();
        assert!(!single.step(&project, 0).unwrap());
        assert_eq!(take_zone_edges_stepped(), 0);
        let (completed, initial_total) = single.progress(&project);
        assert_eq!(completed, 0);
        assert!(initial_total <= total);

        let mut steps = 0usize;
        let mut previous_total = initial_total;
        let mut total_zone_edges = 0usize;
        while !single.step(&project, 1).unwrap() {
            let edges = take_zone_edges_stepped();
            assert!(edges <= ZONE_VALIDATION_EDGES_PER_UNIT);
            steps += 1;
            if steps <= expected_zone_units {
                assert!(edges > 0);
            } else {
                assert_eq!(edges, 0);
            }
            total_zone_edges += edges;
            assert_progress(single.progress(&project), steps, &mut previous_total, total);
        }
        assert_eq!(take_zone_edges_stepped(), 0);
        assert_eq!(total_zone_edges, ZONES * MAX_POINTS);
        assert_eq!(single.progress(&project), (total, total));
        assert_eq!(single.byte_count(), saved_board);

        // Dropping mid-validation (mid-first-zone and mid-board) cancels cleanly before any header
        // bytes are written, and resuming from those boundaries still matches the saved board.
        for pause_at in [3usize, expected_zone_units / 2] {
            let mut canceled = BoardSizeCheck::new(true);
            let mut previous_total = 0usize;
            let _ = take_zone_edges_stepped();
            for expected in 1..=pause_at {
                assert!(!canceled.step(&project, 1).unwrap());
                assert!(take_zone_edges_stepped() <= ZONE_VALIDATION_EDGES_PER_UNIT);
                assert_progress(canceled.progress(&project), expected, &mut previous_total, total);
            }
            assert_eq!(canceled.byte_count(), 0);
            drop(canceled);

            let mut resumed = BoardSizeCheck::new(true);
            for _ in 0..pause_at {
                assert!(!resumed.step(&project, 1).unwrap());
            }
            assert_eq!(resumed.byte_count(), 0);
            assert_eq!(resumed.progress(&project).0, pause_at);
            assert!(resumed.step(&project, usize::MAX).unwrap());
            assert_eq!(resumed.progress(&project), (total, total));
            assert_eq!(resumed.byte_count(), saved_board);
        }
        assert_eq!(encode_documents(project.clone()).unwrap(), documents);

        // Board-wide point limit (8,196 > 8,192).
        let mut over_points = (*project).clone();
        let mut extra = template.clone();
        extra.id = Uuid::from_u128(0x70_ffff);
        Arc::make_mut(&mut over_points.board).zones.push(extra);
        let expected = validate_zones(&over_points).unwrap_err();
        assert_eq!(expected, "Zone resource limit exceeded.");
        assert_eq!(drain_budget_one_error(&over_points), expected);

        // Board-wide zone count limit (257 > MAX_ZONES).
        let mut over_zones = (*project).clone();
        Arc::make_mut(&mut over_zones.board).zones = (0..=MAX_ZONES)
            .map(|index| {
                let mut zone = template.clone();
                zone.id = Uuid::from_u128(0x71_0000 + index as u128);
                zone
            })
            .collect();
        let expected = validate_zones(&over_zones).unwrap_err();
        assert_eq!(expected, "Zone resource limit exceeded.");
        assert_eq!(drain_budget_one_error(&over_zones), expected);

        // Duplicate zone ID across separate validation batches.
        let mut dup_id = (*project).clone();
        let first_id = dup_id.board.zones[0].id;
        Arc::make_mut(&mut dup_id.board).zones[ZONES - 1].id = first_id;
        let expected = validate_zones(&dup_id).unwrap_err();
        assert_eq!(expected, "Zone has a duplicate/nil identity or unregistered net.");
        assert_eq!(drain_budget_one_error(&dup_id), expected);

        // Invalid zone options.
        let mut bad_options = (*project).clone();
        Arc::make_mut(&mut bad_options.board).zones[ZONES / 2].options.priority = 1001;
        let expected = validate_zones(&bad_options).unwrap_err();
        assert_eq!(drain_budget_one_error(&bad_options), expected);

        // Self-intersecting outline detected in a later edge batch (edge_cursor >= 32).
        let mut self_intersect = (*project).clone();
        Arc::make_mut(&mut self_intersect.board).zones[20].points.swap(40, 41);
        let expected = validate_zones(&self_intersect).unwrap_err();
        assert_eq!(expected, "Zone outlines cannot intersect or touch themselves.");
        assert_eq!(drain_budget_one_error(&self_intersect), expected);

        // Zero-area collinear outline.
        let mut zero_area = (*project).clone();
        Arc::make_mut(&mut zero_area.board).zones[10].points =
            vec![Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 1_000_000, y_nm: 0 }, Point { x_nm: 2_000_000, y_nm: 0 }];
        let expected = validate_zones(&zero_area).unwrap_err();
        assert_eq!(expected, "A zone must enclose a nonzero area.");
        assert_eq!(drain_budget_one_error(&zero_area), expected);

        // Too-few-vertices outline.
        let mut too_few = (*project).clone();
        Arc::make_mut(&mut too_few.board).zones[5].points.truncate(2);
        let expected = validate_zones(&too_few).unwrap_err();
        assert_eq!(expected, "A zone needs 3–256 distinct bounded vertices; closure is implicit.");
        assert_eq!(drain_budget_one_error(&too_few), expected);

        // Authored zone holes (board format 63): exterior and hole rings step in 32-edge batches,
        // topology runs in its own unit, cancellation before topology writes zero bytes, counted
        // bytes match Save, and every hole-related error matches `validate_zones`.
        let hole_a: Vec<Point> = (0..64)
            .map(|index| {
                let angle = 2.0 * std::f64::consts::PI * (index as f64) / 64.0;
                Point { x_nm: 3_000_000 + (1_000_000.0 * angle.cos()).round() as i64, y_nm: 5_000_000 + (1_000_000.0 * angle.sin()).round() as i64 }
            })
            .collect();
        let hole_b = vec![
            Point { x_nm: 6_000_000, y_nm: 2_000_000 },
            Point { x_nm: 8_000_000, y_nm: 2_000_000 },
            Point { x_nm: 8_000_000, y_nm: 8_000_000 },
            Point { x_nm: 6_000_000, y_nm: 8_000_000 },
        ];
        let mut holed = (*project).clone();
        let mut holed_zone = template.clone();
        holed_zone.id = Uuid::from_u128(0x72_0001);
        holed_zone.points = square.to_vec();
        holed_zone.holes = vec![hole_a.clone(), hole_b.clone()];
        Arc::make_mut(&mut holed.board).zones = vec![holed_zone];
        let holed = Arc::new(holed);
        let holed_zone_units = 1 + 64usize.div_ceil(ZONE_VALIDATION_EDGES_PER_UNIT) + 1 + 1;
        assert_eq!(ZoneValidationSteps::total(&holed), holed_zone_units);

        let holed_docs = encode_documents(holed.clone()).unwrap();
        let holed_board_json = &holed_docs[&project_board_path(&holed_docs[ENTRY_POINT]).unwrap().unwrap()];
        let header: serde_json::Value = serde_json::from_slice(holed_board_json).unwrap();
        assert_eq!(header["format"], super::ZONE_HOLES_BOARD_FORMAT);
        let mut holed_step = BoardSizeCheck::new(true);
        let _ = take_zone_edges_stepped();
        let mut holed_edges = 0usize;
        let mut holed_steps = 0usize;
        let mut holed_prev_total = holed_step.progress(&holed).1;
        while !holed_step.step(&holed, 1).unwrap() {
            let edges = take_zone_edges_stepped();
            assert!(edges <= ZONE_VALIDATION_EDGES_PER_UNIT);
            holed_edges += edges;
            holed_steps += 1;
            let (done, cur_total) = holed_step.progress(&holed);
            assert_eq!(done, holed_steps);
            assert!(cur_total >= holed_prev_total);
            holed_prev_total = cur_total;
        }
        assert_eq!(holed_edges, square.len() + hole_a.len() + hole_b.len());
        assert_eq!(holed_step.byte_count(), holed_board_json.len());

        // A keepout alongside the holed zone promotes the board header and adds a row.
        let mut with_keepout = (*holed).clone();
        Arc::make_mut(&mut with_keepout.board).pour_keepouts.push(crate::board::zones::PourKeepout {
            name: "No pour".into(),
            layers: vec![copper_layer],
            points: square.to_vec(),
            holes: Vec::new(),
        });
        let with_keepout = Arc::new(with_keepout);
        assert_eq!(super::BoardRows::steps_lower_bound(&with_keepout.board), super::BoardRows::steps_lower_bound(&holed.board) + 2);
        let docs = encode_documents(with_keepout.clone()).unwrap();
        let saved = &docs[&project_board_path(&docs[ENTRY_POINT]).unwrap().unwrap()];
        let header: serde_json::Value = serde_json::from_slice(saved).unwrap();
        assert_eq!(header["format"], super::POUR_KEEPOUT_BOARD_FORMAT);
        let mut check = BoardSizeCheck::new(true);
        while !check.step(&with_keepout, 1).unwrap() {}
        assert_eq!(check.byte_count(), saved.len());

        let mut holed_cancel = BoardSizeCheck::new(true);
        for _ in 0..(holed_zone_units - 1) {
            assert!(!holed_cancel.step(&holed, 1).unwrap());
        }
        assert_eq!(holed_cancel.byte_count(), 0);
        drop(holed_cancel);

        // Hole vertices pushing board-wide vertex count past MAX_TOTAL_POINTS (114 * 72 = 8,208 >
        // 8,192 while exterior vertices alone are only 456).
        let mut hole_over_total = (*holed).clone();
        let holed_template = hole_over_total.board.zones[0].clone();
        Arc::make_mut(&mut hole_over_total.board).zones = (0..114)
            .map(|index| {
                let mut zone = holed_template.clone();
                zone.id = Uuid::from_u128(0x73_0000 + index as u128);
                zone
            })
            .collect();
        let expected = validate_zones(&hole_over_total).unwrap_err();
        assert_eq!(expected, "Zone resource limit exceeded.");
        assert_eq!(drain_budget_one_error(&hole_over_total), expected);

        // Exterior + hole vertices exceeding MAX_POINTS (258 > 256).
        let mut hole_over_zone = (*holed).clone();
        Arc::make_mut(&mut hole_over_zone.board).zones[0].points = regular_polygon(254, 0);
        Arc::make_mut(&mut hole_over_zone.board).zones[0].holes = vec![vec![
            Point { x_nm: -1_000_000, y_nm: -1_000_000 },
            Point { x_nm: 1_000_000, y_nm: -1_000_000 },
            Point { x_nm: 1_000_000, y_nm: 1_000_000 },
            Point { x_nm: -1_000_000, y_nm: 1_000_000 },
        ]];
        let expected = validate_zones(&hole_over_zone).unwrap_err();
        assert_eq!(expected, "A zone's exterior and holes may contain up to 256 vertices in total.");
        assert_eq!(drain_budget_one_error(&hole_over_zone), expected);

        // Hole outside exterior.
        let mut hole_outside = (*holed).clone();
        Arc::make_mut(&mut hole_outside.board).zones[0].holes = vec![vec![
            Point { x_nm: 12_000_000, y_nm: 2_000_000 },
            Point { x_nm: 14_000_000, y_nm: 2_000_000 },
            Point { x_nm: 14_000_000, y_nm: 4_000_000 },
            Point { x_nm: 12_000_000, y_nm: 4_000_000 },
        ]];
        let expected = validate_zones(&hole_outside).unwrap_err();
        assert_eq!(expected, "Zone holes must be strictly inside the exterior.");
        assert_eq!(drain_budget_one_error(&hole_outside), expected);

        // Nested holes.
        let mut hole_nested = (*holed).clone();
        Arc::make_mut(&mut hole_nested.board).zones[0].holes = vec![
            hole_b.clone(),
            vec![
                Point { x_nm: 6_500_000, y_nm: 3_000_000 },
                Point { x_nm: 7_500_000, y_nm: 3_000_000 },
                Point { x_nm: 7_500_000, y_nm: 7_000_000 },
                Point { x_nm: 6_500_000, y_nm: 7_000_000 },
            ],
        ];
        let expected = validate_zones(&hole_nested).unwrap_err();
        assert_eq!(expected, "Zone holes must be separate and cannot enclose one another.");
        assert_eq!(drain_budget_one_error(&hole_nested), expected);

        // Self-intersecting hole detected in a later edge batch (edge_cursor >= 32).
        let mut hole_self_intersect = (*holed).clone();
        Arc::make_mut(&mut hole_self_intersect.board).zones[0].holes[0].swap(40, 41);
        let expected = validate_zones(&hole_self_intersect).unwrap_err();
        assert_eq!(expected, "Zone outlines cannot intersect or touch themselves.");
        assert_eq!(drain_budget_one_error(&hole_self_intersect), expected);
    }

    /// Several named layer groups are size-checked one group record per unit: `step(1)` yields
    /// between groups, progress counts each of them, the stepped header and the whole size check
    /// match Save byte-for-byte, and a byte cap inside the group list is refused exactly as Save
    /// refuses it. The copper job's cancellation inside the groups is
    /// `board::teardrop::tests::regeneration::board_size_check_layer_groups_cancel_without_publishing`.
    #[test]
    fn board_size_check_steps_layer_groups_one_record_per_unit() {
        const GROUPS: usize = 5;
        let mut session = routed_fixture();
        let setup = session.project().unwrap().board_setup().unwrap().clone();
        let copper: Vec<_> = setup.copper_stack().map(|facts| facts.layer).collect();
        let mut grouped = json!(setup);
        grouped["stackup"]["layer_groups"] = serde_json::Value::Array(
            (0..GROUPS).map(|index| json!({"id":crate::fresh_id().unwrap(),"name":format!("Probe group {index}"),"layers":copper})).collect(),
        );
        session.apply(crate::SET_BOARD_SETUP, &json!({"setup":grouped,"expected_revision":session.revision()})).unwrap();
        let project = session.snapshot().unwrap();
        let stackup = project.board.setup.as_ref().unwrap().stackup();
        assert_eq!(stackup.layer_groups.len(), GROUPS);
        let group_ids: Vec<String> = stackup.layer_groups.iter().map(|group| serde_json::to_value(group).unwrap()["id"].to_string()).collect();

        // The stepped header writes one record per step and pauses between consecutive groups.
        let mut whole_header = Vec::new();
        board_metadata_header(&mut whole_header, &project, super::CURRENT_BOARD_FORMAT).unwrap();
        let mut header = BoardHeaderSteps::default();
        let mut stepped = Vec::new();
        let mut header_steps = 0usize;
        let mut group_steps = 0usize;
        loop {
            let _ = take_board_record_writes();
            let done = header.step(&mut stepped, &project, super::CURRENT_BOARD_FORMAT).unwrap();
            let record_writes = take_board_record_writes();
            assert!(record_writes <= 1);
            header_steps += 1;
            // Entering the group phase need not emit a group, and the last group can exit it.
            let written = std::str::from_utf8(&stepped).unwrap();
            let present = group_ids.iter().filter(|id| written.contains(id.as_str())).count();
            if present != group_steps {
                group_steps += 1;
                assert_eq!(present, group_steps, "each group step adds exactly one group record");
                assert_eq!(record_writes, 1, "a group record counts toward the step budget");
            }
            if done {
                break;
            }
        }
        assert_eq!(group_steps, GROUPS);
        assert_eq!(header_steps, BoardHeaderSteps::steps(&project));
        assert_eq!(stepped, whole_header);

        // The size check spends one budget unit per group and counts them in its progress.
        let documents = encode_documents(project.clone()).unwrap();
        let saved = &documents[&project_board_path(&documents[ENTRY_POINT]).unwrap().unwrap()];
        let mut whole = BoardSizeCheck::new(true);
        assert!(whole.step(&project, usize::MAX).unwrap());
        let (total, _) = whole.progress(&project);
        assert_eq!(whole.byte_count(), saved.len());

        let mut check = BoardSizeCheck::new(true);
        let mut steps = 0usize;
        let mut previous_total = 0usize;
        let mut size_header_steps = 0usize;
        loop {
            let in_header = check.phase == SIZE_HEADER;
            let _ = take_board_record_writes();
            let done = check.step(&project, 1).unwrap();
            assert!(take_board_record_writes() <= 1);
            if done {
                break;
            }
            steps += 1;
            size_header_steps += usize::from(in_header);
            assert_progress(check.progress(&project), steps, &mut previous_total, total);
        }
        assert_eq!(size_header_steps, BoardHeaderSteps::steps(&project));
        assert_eq!(check.progress(&project), (total, total));
        assert_eq!(check.byte_count(), saved.len());

        // A byte cap that falls inside the group list is refused at the same byte as Save.
        let text = std::str::from_utf8(&whole_header).unwrap();
        let mut group_offsets: Vec<usize> = group_ids.iter().map(|id| text.find(id.as_str()).unwrap()).collect();
        group_offsets.sort_unstable();
        // Allow every byte before the second group's identity.
        let allowed = group_offsets[1];
        let mut capped = super::BoardByteCounter(super::MAX_DOCUMENT_BYTES - allowed);
        let mut header = BoardHeaderSteps::default();
        let error = loop {
            match header.step(&mut capped, &project, super::CURRENT_BOARD_FORMAT) {
                Ok(true) => panic!("the capped header must not finish"),
                Ok(false) => {}
                Err(error) => break error,
            }
        };
        assert_eq!(header.phase, HEADER_GROUPS, "the cap falls inside the group list");
        assert_eq!(header.index, 1, "exactly the first group record fit");
        let mut capped_whole = super::BoardByteCounter(super::MAX_DOCUMENT_BYTES - allowed);
        assert_eq!(board_metadata_header(&mut capped_whole, &project, super::CURRENT_BOARD_FORMAT).unwrap_err(), error);
        assert!(crate::limits::reports_document_overflow(&error), "{error}");
    }

    /// In the copper job's size check (not only the Save codec), a saved baseline with many net
    /// names and many distinct terminals is validated, released and encoded one item per budget
    /// unit: no unit writes more than one baseline item, the name and seen-terminal releases each
    /// take at least one unit per entry, and bytes match Save. The copper job's cancellation
    /// inside this baseline is
    /// `board::teardrop::tests::regeneration::board_size_check_baseline_names_cancel_without_publishing`.
    #[test]
    fn board_size_check_releases_baseline_names_and_seen_terminals_one_per_unit() {
        const PARTS: u64 = 256;
        const NAMES: usize = 512;
        let session = routed_fixture();
        let mut project = (*session.snapshot().unwrap()).clone();
        let target = project.boards().next().unwrap().target;
        let part = PartInstanceState {
            library: "starter".into(),
            definition: "resistor".into(),
            revision: 1,
            reference: "R1".into(),
            value: "10k".into(),
            primary_quantity: None,
            terminals: vec!["1".into()],
            package: None,
        };
        let baseline = Baseline {
            format: BASELINE_FORMAT.into(),
            project: target.project,
            board: target.board,
            source: SourceCapture { capture_id: Uuid::from_u128(9), content_digest: "a".repeat(64) },
            components: (1..=PARTS).map(|id| (id, PartInstanceState { reference: format!("R{id}"), ..part.clone() })).collect(),
            nets: vec![NetState {
                display_name: None,
                terminals: (1..=PARTS).map(|component| TerminalKey { component, terminal: "1".into() }).collect(),
                names: (0..NAMES).map(|index| format!("SIG_{index:04}")).collect(),
                origin: None,
            }],
        };
        Arc::make_mut(&mut project.board).baseline = Some(Arc::new(baseline));
        let project = Arc::new(project);
        let documents = encode_documents(project.clone()).unwrap();
        let saved = &documents[&project_board_path(&documents[ENTRY_POINT]).unwrap().unwrap()];

        // Budget-1 stepping inside the baseline: silent validation and release units write no
        // bytes; an emission unit writes one component, net opening, name or terminal, far less
        // than the whole name list or terminal list.
        const UNIT_BYTES: usize = 512;
        assert!(NAMES * br#","SIG_0000""#.len() > 8 * UNIT_BYTES);
        assert!(PARTS as usize * br#",{"component":1,"terminal":"1"}"#.len() > 8 * UNIT_BYTES);
        let mut check = BoardSizeCheck::new(true);
        let mut silent_units = 0usize;
        let mut baseline_units = 0usize;
        loop {
            let in_baseline = check.phase == SIZE_BASELINE && check.baseline_steps > 0;
            let before = check.byte_count();
            let _ = take_board_record_writes();
            let done = check.step(&project, 1).unwrap();
            assert!(take_board_record_writes() <= 1);
            if in_baseline && check.phase == SIZE_BASELINE {
                baseline_units += 1;
                let written = check.byte_count() - before;
                silent_units += usize::from(written == 0);
                assert!(written <= UNIT_BYTES, "one baseline unit wrote {written} bytes");
            }
            if done {
                break;
            }
        }
        assert_eq!(check.byte_count(), saved.len());
        // Name validation, name release, terminal validation, seen insert and seen release are
        // silent, so at least two units per name and three per terminal write nothing.
        assert!(silent_units >= 2 * NAMES + 3 * PARTS as usize, "{silent_units} silent units");
        assert!(baseline_units >= 3 * NAMES + 4 * PARTS as usize);
    }
}

#[cfg(test)]
mod byte_limit_tests {
    use super::*;

    /// Exactly the cap fits; a failed one-byte write reports the attempted count and accepts nothing.
    #[test]
    fn board_byte_counter_reports_the_first_excess_byte() {
        let maximum = MAX_DOCUMENT_BYTES;
        let mut counter = BoardByteCounter(maximum - 1);
        assert_eq!(counter.write(b" ").unwrap(), 1);
        assert_eq!(counter.0, maximum);
        let error = counter.write(b" ").unwrap_err();
        assert_eq!(error.to_string(), format!("limit document_bytes ({maximum}) exceeded: count {}", maximum + 1));
        assert_eq!(counter.0, maximum);
    }

    /// The buffered writer counts closing bytes before retaining the finished document.
    #[test]
    fn document_encoder_reports_the_first_excess_byte() {
        let mut session = crate::Session::default();
        session.apply("project.new", &serde_json::json!({})).unwrap();
        let mut encoder = DocumentsEncoder::new(session.snapshot().unwrap());
        let maximum = MAX_DOCUMENT_BYTES;
        let body = maximum - DOCUMENT_END.len();
        encoder.bytes.resize(body, b' ');
        encoder.finish_document(ENTRY_POINT.into()).unwrap();
        assert_eq!(encoder.documents[ENTRY_POINT].len(), maximum);
        assert!(!encoder.size_limit_exceeded);
        encoder.bytes = encoder.documents.remove(ENTRY_POINT).unwrap();
        encoder.bytes.truncate(body + 1);
        let error = encoder.finish_document(ENTRY_POINT.into()).unwrap_err();
        assert_eq!(error, format!("{ENTRY_POINT}: limit document_bytes ({maximum}) exceeded: count {}", maximum + 1));
        assert!(encoder.size_limit_exceeded);
        assert!(!encoder.documents.contains_key(ENTRY_POINT));
    }
}
